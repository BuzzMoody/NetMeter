//! App state, event queue and the message loop / frame clock.
//!
//! Window procedures never touch app state: they only push `Ev`s onto a queue that
//! the main loop drains. That makes re-entrancy (menus, SetWindowPos, …) a non-issue
//! and guarantees we never block inside a message the taskbar is waiting on — our
//! meter window is a child of explorer's taskbar, so the two threads share an input
//! queue and a stalled UI thread here would stall the taskbar too.
//!
//! The loop sleeps in `MsgWaitForMultipleObjectsEx`. When idle it wakes once a second
//! to sample; while something animates it is paced by a high-resolution waitable timer,
//! as fast as the animation needs and never faster than the display.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::clock;
use crate::disk;
use crate::flyout::{self, FlyAction, FlyData, Flyout, Row, SelStats, N_RANGES, N_ROWS};
use crate::gfx::Gfx;
use crate::history::{History, Totals, View};
use crate::installed;
use crate::menu::{self, Cmd};
use crate::meter::{self, Meter};
use crate::net::Sampler;
use crate::popup;
use crate::settings::{self, Settings};
use crate::shortcut;
use crate::theme::{self, Theme};
use crate::update::{self, Updater};

const CTRL_CLASS: PCWSTR = w!("NetMeter.Controller");
const WM_APP_OPEN: u32 = WM_APP + 1;
const SAVE_EVERY: Duration = Duration::from_secs(300);

pub enum Ev {
    MeterMove,
    MeterLeave,
    MeterDown,
    MeterUp,
    /// Pressed with Ctrl+Shift: about to be moved.
    MeterGrab,
    MeterDrop,
    MeterContext,
    FlyMove(i32, i32),
    FlyLeave,
    FlyDown(i32, i32),
    FlyUp(i32, i32),
    FlyContext,
    /// Carries the hwnd: a flyout window being replaced must not close its successor.
    FlyDeactivate(isize),
    FlyEsc,
    FlyPaint,
    Theme,
    Layout,
    TaskbarCreated,
    Open,
    Quit,
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Ev>> = const { RefCell::new(VecDeque::new()) };
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn push(e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}
fn pop() -> Option<Ev> {
    EVENTS.with(|q| q.borrow_mut().pop_front())
}

pub fn log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(settings::data_dir().join("netmeter.log")) {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

/// Ends NetMeter with an error, which also tells `update::restart` that it doesn't work.
fn fail(msg: &str) -> ! {
    log(msg);
    std::process::exit(1)
}

fn now_minute() -> (u32, u32) {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    ((s / 60) as u32, (s % 60) as u32)
}

/// Everything the flyout shows that comes from history, refreshed once a second.
#[derive(Default)]
struct Stats {
    rows: [Row; N_ROWS],
    peaks: [(f32, f32); N_RANGES],
    views: [View; N_RANGES],
    month_label: String,
}

/// A context menu to open once no app state is borrowed (see `run_menu`).
struct MenuReq {
    owner: HWND,
    x: i32,
    y: i32,
    above: bool,
    right: bool,
}

/// The frame clock: what `App::tick` needs to know about the previous frame.
#[derive(Clone, Copy)]
struct Pace {
    next_sample: Instant,
    last_frame: Instant,
    /// Time wanted between frames; `None` = nothing to draw.
    gap: Option<Duration>,
    /// One display refresh.
    display: Duration,
}

struct App {
    g: Gfx,
    hinst: HINSTANCE,
    ctrl: HWND,
    meter: Option<Meter>,
    fly: Flyout,
    sampler: Sampler,
    hist: History,
    hist_path: PathBuf,
    cfg: Settings,
    th: Theme,
    rates: (f64, f64),
    title: String,
    sub: String,
    stats: Stats,
    /// Selection stats, cached by (range, ta, tb, newest sample time).
    sel_cache: Option<((usize, f64, f64, f64), SelStats)>,
    pace: Pace,
    menu: Option<MenuReq>,
    last_sample: Instant,
    last_save: Instant,
    fly_deact: Option<Instant>,
    hook: HWINEVENTHOOK,
    hook_thread: u32,
    layout_dirty: bool,
    /// `None` when this exe isn't the installed one.
    updater: Option<Updater>,
    /// The version to start once this one has quit.
    restart: Option<String>,
    quit: bool,
}

unsafe extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED | WM_SYSCOLORCHANGE => {
            push(Ev::Theme);
            push(Ev::Layout);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            push(Ev::Layout);
            LRESULT(0)
        }
        WM_APP_OPEN => {
            push(Ev::Open);
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Ev::Quit);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                // We may be killed right after this returns: save synchronously.
                APP.with(|a| {
                    if let Ok(mut a) = a.try_borrow_mut() {
                        if let Some(app) = a.as_mut() {
                            app.save();
                            disk::finish();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            push(Ev::TaskbarCreated);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn win_event(_h: HWINEVENTHOOK, _ev: u32, hwnd: HWND, id_obj: i32, _child: i32, _thread: u32, _t: u32) {
    // Explorer moved/resized the notification area: follow it.
    if id_obj == OBJID_WINDOW.0 && hwnd.0 as isize == TRAY_HWND.load(Ordering::Relaxed) {
        push(Ev::Layout);
    }
}

unsafe fn register(hinst: HINSTANCE, name: PCWSTR, proc: WNDPROC) {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: proc,
        hInstance: hinst,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: name,
        ..Default::default()
    };
    RegisterClassExW(&wc);
}

/// Opens the panel of the running instance.
fn open_running() {
    unsafe {
        if let Ok(h) = FindWindowW(CTRL_CLASS, None) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let _ = PostMessageW(h, WM_APP_OPEN, WPARAM(0), LPARAM(0));
        }
    }
}

/// Asks a running instance to save and exit, and waits for it. False if it doesn't.
fn close_running() -> bool {
    unsafe {
        let Ok(h) = FindWindowW(CTRL_CLASS, None) else { return true };
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return false };
        let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
        let done = WaitForSingleObject(process, 5000) == WAIT_OBJECT_0;
        let _ = CloseHandle(process);
        done
    }
}

pub fn run() {
    unsafe {
        if std::env::args().any(|a| a == "--uninstall") {
            installed::uninstall(std::env::args().any(|a| a == "--quiet"), close_running);
            return;
        }
        if std::env::args().any(|a| a == "--update") {
            update::run(std::env::args().any(|a| a == "--ask"));
            return;
        }
        let exit_only = std::env::args().any(|a| a == "--exit");
        if !exit_only && installed::install(close_running) {
            // The installed copy takes over. Show the panel, so it's clear where to look.
            for _ in 0..100 {
                if FindWindowW(CTRL_CLASS, None).is_ok() {
                    break;
                }
                Sleep(100);
            }
            open_running();
            return;
        }
        let mutex = CreateMutexW(None, true, w!("Local\\NetMeter.SingleInstance"));
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        if already || exit_only {
            // Second launch: open the existing instance's flyout (or ask it to exit).
            if !exit_only {
                open_running();
            } else if let Ok(h) = FindWindowW(CTRL_CLASS, None) {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        register(hinst, CTRL_CLASS, Some(ctrl_proc));
        register(hinst, meter::CLASS, Some(meter::wndproc));
        register(hinst, flyout::CLASS, Some(flyout::wndproc));
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);

        // Hidden top-level window: receives broadcasts (theme changes, TaskbarCreated,
        // end-session) that child and message-only windows never see.
        let Ok(ctrl) = CreateWindowExW(WS_EX_TOOLWINDOW, CTRL_CLASS, w!("NetMeter"), WS_POPUP, 0, 0, 0, 0, None, None, hinst, None) else {
            fail("failed to create controller window");
        };

        let g = match Gfx::new() {
            Ok(g) => g,
            Err(e) => fail(&format!("graphics init failed: {e}")),
        };
        let mut cfg = Settings::load();
        let th = theme::load();
        let Ok(fly) = Flyout::new(hinst, cfg.range, cfg.fps, cfg.blur && th.transparency, th.dark) else {
            fail("failed to create flyout");
        };
        settings::refresh_autostart_path();
        installed::refresh();
        match shortcut::refresh(!cfg.start_menu) {
            Ok(()) if !cfg.start_menu => {
                cfg.start_menu = true;
                cfg.save();
            }
            Ok(()) => {}
            Err(e) => log(&format!("Start menu shortcut failed: {e}")),
        }

        let hist_path = settings::data_dir().join("history.bin");
        let (now_min, _) = now_minute();
        let mut app = App {
            g,
            hinst,
            ctrl,
            meter: None,
            fly,
            sampler: Sampler::default(),
            hist: History::load(&hist_path, now_min),
            hist_path,
            cfg,
            th,
            rates: (0.0, 0.0),
            title: String::new(),
            sub: String::new(),
            stats: Stats::default(),
            sel_cache: None,
            pace: Pace {
                next_sample: Instant::now() + Duration::from_secs(1),
                last_frame: Instant::now(),
                gap: None,
                display: refresh_period(),
            },
            menu: None,
            last_sample: Instant::now(),
            last_save: Instant::now(),
            fly_deact: None,
            hook: HWINEVENTHOOK::default(),
            hook_thread: 0,
            layout_dirty: false,
            updater: installed::at_home().then(Updater::new),
            restart: None,
            quit: false,
        };
        app.hist.session = update::session();
        if app.hist.unread {
            log("history.bin exists but can't be read yet; will keep trying");
        }
        app.sample(); // establishes the counter baseline
        app.ensure_meter();
        APP.with(|a| *a.borrow_mut() = Some(app));

        message_loop();

        let Some(mut app) = APP.with(|a| a.borrow_mut().take()) else { return };
        app.save();
        disk::finish();
        if !app.hook.is_invalid() {
            let _ = UnhookWinEvent(app.hook);
        }
        if let Some(version) = app.restart.take() {
            // Out of the way first: the new one needs the taskbar and the instance mutex.
            let session = app.hist.session;
            drop(app);
            let _ = DestroyWindow(ctrl);
            if let Ok(mutex) = mutex {
                let _ = CloseHandle(mutex);
            }
            update::restart(&version, session);
        }
    }
}

fn refresh_period() -> Duration {
    let mut ti = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    let hz = unsafe {
        if DwmGetCompositionTimingInfo(None, &mut ti).is_ok() && ti.rateRefresh.uiDenominator != 0 {
            ti.rateRefresh.uiNumerator as f64 / ti.rateRefresh.uiDenominator as f64
        } else {
            60.0
        }
    };
    Duration::from_secs_f64(1.0 / hz.clamp(30.0, 240.0))
}

fn message_loop() {
    unsafe {
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerW(None, false, None))
            .unwrap_or_default();
        let mut msg = MSG::default();

        loop {
            let (next_sample, next_frame) = APP.with(|a| a.borrow_mut().as_mut().unwrap().tick());

            // Sleep until: a message arrives, the next frame is due, or the next sample.
            let until_sample = next_sample.saturating_duration_since(Instant::now());
            let timeout = until_sample.as_millis().min(1000) as u32;
            let until_frame = next_frame.map(|t| t.saturating_duration_since(Instant::now()));
            if let (Some(wait), false) = (until_frame, timer.is_invalid()) {
                let due = -((wait.as_nanos() / 100) as i64).max(1);
                let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
                MsgWaitForMultipleObjectsEx(Some(&[timer]), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else if let Some(wait) = until_frame {
                MsgWaitForMultipleObjectsEx(None, wait.as_millis().max(1) as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else {
                MsgWaitForMultipleObjectsEx(None, timeout.max(1), QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }

            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let (quit, menu) = APP.with(|a| {
                let mut a = a.borrow_mut();
                let app = a.as_mut().unwrap();
                // Events behind a menu request wait until the menu has closed.
                while app.menu.is_none() {
                    let Some(e) = pop() else { break };
                    app.handle(e);
                }
                if app.layout_dirty {
                    app.layout_dirty = false;
                    app.relayout();
                }
                (app.quit, app.menu.take())
            });
            if quit {
                return;
            }
            if let Some(m) = menu {
                run_menu(m);
            }
        }
    }
}

/// Shows a context menu and carries out the choice. Windows runs its own message loop
/// until the menu closes, so app state must not be borrowed here; a timer keeps sampling
/// and drawing meanwhile.
fn run_menu(m: MenuReq) {
    const TIMER: usize = 1;
    let state = APP.with(|a| a.borrow().as_ref().map(|app| (app.cfg.clone(), app.th, app.pace.display, menu::github_icon(&app.g, &app.th, m.owner), menu::Hint::new(&app.g, &app.th, m.owner), app.updater.as_ref().map(|u| u.ready.clone()))));
    let Some((cfg, th, refresh, icon, hint, update)) = state else { return };
    let hz = (1.0 / refresh.as_secs_f64()).round() as u32;
    let cmd = unsafe {
        SetTimer(m.owner, TIMER, 15, Some(menu_tick));
        let cmd = menu::show(m.owner, m.x, m.y, m.above, m.right, &cfg, th.dark, th.transparency, hz, icon, hint, update.as_ref().map(|v| v.as_deref()));
        let _ = KillTimer(m.owner, TIMER);
        cmd
    };
    if let Some(cmd) = cmd {
        APP.with(|a| a.borrow_mut().as_mut().unwrap().command(cmd));
    }
}

unsafe extern "system" fn menu_tick(_hwnd: HWND, _msg: u32, _id: usize, _t: u32) {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            if let Some(app) = a.as_mut() {
                app.tick();
            }
        }
    });
    menu::tick();
}

impl App {
    /// Samples if a second has passed and draws a frame if one is due. Returns when the
    /// next sample and the next frame (if any) are.
    fn tick(&mut self) -> (Instant, Option<Instant>) {
        let now = Instant::now();
        if now >= self.pace.next_sample {
            self.sample();
            self.pace.next_sample += Duration::from_secs(1);
            if self.pace.next_sample <= now {
                self.pace.next_sample = now + Duration::from_secs(1);
            }
        }
        // Any message wakes the loop (every mouse move, say), so check a frame is due.
        const EARLY: Duration = Duration::from_micros(200);
        if let Some(gap) = self.frame_gap() {
            let since = now - self.pace.last_frame;
            if since + EARLY >= gap {
                // What just started moving gets one frame's worth of time, not the time
                // spent idling (or at a slower rate) before it.
                let steady = self.pace.gap.is_some_and(|was| was <= gap);
                let dt = if steady { since.min(Duration::from_millis(100)) } else { gap };
                self.pace.last_frame = now;
                self.frame(dt.as_secs_f32());
            }
        }
        let gap = self.frame_gap();
        if gap.is_some() && self.pace.gap.is_none() {
            self.pace.display = refresh_period();
        }
        self.pace.gap = gap;
        (self.pace.next_sample, gap.map(|g| self.pace.last_frame + g))
    }

    /// Time wanted between frames for whatever is moving right now.
    fn frame_gap(&self) -> Option<Duration> {
        let meter = self.meter.as_ref().is_some_and(|m| m.animating());
        let fps = self.fly.fps().max(if meter { flyout::FPS_DATA } else { 0.0 });
        (fps > 0.0).then(|| Duration::from_secs_f32(1.0 / fps).max(self.pace.display))
    }

    fn sample(&mut self) {
        let s = self.sampler.sample(self.cfg.iface);
        let (now_min, _) = now_minute();
        if self.hist.unread {
            self.hist.merge_file(&self.hist_path);
        }
        self.hist.add(clock::now(), now_min, &s);
        self.rates = (s.dn_rate, s.up_rate);
        self.title = s.title;
        self.sub = s.sub;
        self.last_sample = Instant::now();

        self.ensure_meter();
        if let Some(m) = &mut self.meter {
            m.set_rates(s.dn_rate, s.up_rate);
            m.layout(&self.g, self.cfg.units, self.cfg.offset); // cheap; catches tray/taskbar changes the hook missed
            if !self.fly.visible() && !m.in_view() {
                // Up to date for when it's seen again, but with no frames in between.
                m.settle();
                m.render(&self.g, &self.th);
            }
        }
        if self.fly.visible() {
            self.refresh_stats();
            self.fly.invalidate();
        }
        if self.last_save.elapsed() >= SAVE_EVERY {
            self.save();
        }
        let busy = self.fly.visible();
        if self.updater.as_mut().is_some_and(|u| u.poll(self.cfg.auto_update, busy)) {
            self.restart();
        }
    }

    /// Quits, to come back as the version that is ready.
    fn restart(&mut self) {
        self.restart = self.updater.as_ref().and_then(|u| u.ready.clone());
        self.quit = self.restart.is_some();
    }

    fn refresh_stats(&mut self) {
        let now = clock::now();
        let (now_min, _) = now_minute();
        let end = now_min + 1;
        let day_min = (clock::day_start(now as u64) / 60) as u32;
        let month_min = (clock::month_start(now as u64) / 60) as u32;
        let h = &self.hist;

        let today = h.totals(day_min, end);
        let day = h.totals(now_min.saturating_sub(1439), end);
        let week = h.totals(now_min.saturating_sub(7 * 1440 - 1), end);
        let month = h.totals(month_min, end);
        // Averages are taken over the time actually measured, not the whole period.
        let row = |label, t: Totals| Row { label, dn: t.dn, up: t.up, secs: t.secs };
        self.stats.rows = [
            row("This session", h.session),
            row("Today", today),
            row("Last 24 hours", day),
            row("Last 7 days", week),
            row("This month", month),
            row("Last month", h.days(clock::last_month(now as u64))),
        ];
        let minute = h.secs.iter().fold((0f32, 0f32), |(a, b), &(d, u)| (a.max(d), b.max(u)));
        let hour = h.totals(now_min.saturating_sub(59), end);
        self.stats.peaks = [minute, (hour.peak_dn, hour.peak_up), (day.peak_dn, day.peak_up), (week.peak_dn, week.peak_up), (month.peak_dn, month.peak_up)];
        for r in 0..N_RANGES {
            self.stats.views[r] = h.view(r, now_min, day_min, month_min);
        }
        self.stats.month_label = clock::date_str(month_min as u64 * 60);
    }

    /// Totals for the flyout's chart selection, recomputed only when it or the data changes.
    fn selection_stats(&mut self) -> Option<SelStats> {
        let (r, ta, tb) = self.fly.selection()?;
        let key = (r, ta, tb, self.hist.secs_t);
        if let Some((k, s)) = self.sel_cache {
            // Once a live-chart selection starts to scroll out of memory, keep its totals.
            let gone = r == 0 && (k.0, k.1, k.2) == (r, ta, tb) && !self.hist.holds_secs(ta);
            if k == key || gone {
                return Some(s);
            }
        }
        let s = if r == 0 {
            // A 1-second sample stamped T covers (T-1, T].
            SelStats { ta: ta - 1.0, tb, t: self.hist.secs_totals(ta, tb) }
        } else {
            let dt = self.stats.views[r].dt;
            let tb_end = (tb + dt).min(clock::now());
            SelStats { ta, tb: tb_end, t: self.hist.totals((ta / 60.0) as u32, (tb_end / 60.0).ceil() as u32) }
        };
        self.sel_cache = Some((key, s));
        Some(s)
    }

    fn save(&mut self) {
        self.hist.save(&self.hist_path);
        self.last_save = Instant::now();
    }

    fn ensure_meter(&mut self) {
        let alive = self.meter.as_ref().map(|m| m.alive()).unwrap_or(false);
        if alive {
            return;
        }
        self.meter = None;
        if let Some(mut m) = Meter::create(self.hinst) {
            m.layout(&self.g, self.cfg.units, self.cfg.offset);
            m.set_rates(self.rates.0, self.rates.1);
            m.render(&self.g, &self.th);
            self.install_hook(m.taskbar);
            self.meter = Some(m);
        }
    }

    fn install_hook(&mut self, taskbar: HWND) {
        unsafe {
            let tray = meter::find_taskbar().map(|t| t.1).unwrap_or_default();
            TRAY_HWND.store(tray.0 as isize, Ordering::Relaxed);
            // Only the thread that owns it: the rest of Explorer moves a lot of windows.
            let mut pid = 0u32;
            let thread = GetWindowThreadProcessId(if tray.is_invalid() { taskbar } else { tray }, Some(&mut pid));
            if thread == self.hook_thread && !self.hook.is_invalid() {
                return;
            }
            if !self.hook.is_invalid() {
                let _ = UnhookWinEvent(self.hook);
            }
            self.hook = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(win_event),
                pid,
                thread,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            self.hook_thread = thread;
        }
    }

    fn relayout(&mut self) {
        self.ensure_meter();
        if let Some(m) = &mut self.meter {
            m.layout(&self.g, self.cfg.units, self.cfg.offset);
            m.invalidate();
        }
    }

    fn frame(&mut self, dt: f32) {
        let fly_open = self.fly.is_open();
        if let Some(m) = &mut self.meter {
            m.active_t = if fly_open { 1.0 } else { 0.0 };
            // Straight to the end when Windows' animations are off.
            m.frame(if self.th.motion { dt } else { f32::MAX });
            m.render(&self.g, &self.th);
        }
        if self.fly.visible() {
            let (dn, up) = self.meter.as_ref().map(|m| m.shown_rates()).unwrap_or(self.rates);
            let sel = self.selection_stats();
            let data = FlyData {
                title: &self.title,
                sub: &self.sub,
                dn,
                up,
                rows: &self.stats.rows,
                peaks: &self.stats.peaks,
                views: &self.stats.views,
                month_label: &self.stats.month_label,
                sel,
                phase: (self.last_sample.elapsed().as_secs_f32()).clamp(0.0, 1.0),
                units: self.cfg.units,
            };
            self.fly.frame(dt, &self.g, &self.th, &data);
        }
    }

    fn open_flyout(&mut self) {
        if self.meter.is_none() {
            return;
        }
        self.refresh_stats();
        let Some(m) = &self.meter else { return };
        let (tb, mon) = popup::surroundings(m.taskbar);
        self.fly.open(&self.g, m.screen_rect(), tb, mon, m.scale);
    }

    /// Blurred vs solid is a window-creation-time choice: swap in a new flyout window
    /// when it changes, reopening it if it was open so the change is visible at once.
    fn sync_flyout_style(&mut self) {
        let want = self.cfg.blur && self.th.transparency;
        if want == self.fly.blur {
            self.fly.set_dark(self.th.dark);
            return;
        }
        let Ok(fly) = Flyout::new(self.hinst, self.cfg.range, self.cfg.fps, want, self.th.dark) else { return };
        let was_open = self.fly.is_open();
        self.fly = fly; // old window is destroyed on drop
        if was_open {
            self.open_flyout();
        }
    }

    fn toggle_flyout(&mut self) {
        if self.fly.is_open() {
            self.fly.close();
        } else if self.fly_deact.map(|t| t.elapsed() < Duration::from_millis(350)).unwrap_or(false) {
            // The click that deactivated (and closed) the flyout was on the meter itself.
        } else {
            self.open_flyout();
        }
    }

    fn show_menu(&mut self, owner: HWND, x: i32, y: i32, above: bool, right: bool) {
        self.menu = Some(MenuReq { owner, x, y, above, right });
    }

    fn command(&mut self, cmd: Cmd) {
        self.fly.invalidate();
        match cmd {
            Cmd::Iface(i) => {
                self.cfg.iface = i;
                self.cfg.save();
            }
            Cmd::Units(u) => {
                self.cfg.units = u;
                self.cfg.save();
                self.relayout();
            }
            Cmd::Blur => {
                self.cfg.blur = !self.cfg.blur;
                self.cfg.save();
                self.sync_flyout_style();
            }
            Cmd::Fps(f) => {
                self.cfg.fps = f;
                self.cfg.save();
                self.fly.set_chart_fps(f);
            }
            Cmd::Autostart => settings::set_autostart(!settings::autostart_enabled()),
            Cmd::AutoUpdate => {
                self.cfg.auto_update = !self.cfg.auto_update;
                self.cfg.save();
            }
            Cmd::Update => match &mut self.updater {
                Some(u) if u.ready.is_none() => u.ask(),
                _ => self.restart(),
            },
            Cmd::NetSettings => unsafe {
                ShellExecuteW(None, w!("open"), w!("ms-settings:network-status"), None, None, SW_SHOWNORMAL);
            },
            Cmd::Repo => unsafe {
                ShellExecuteW(None, w!("open"), &HSTRING::from(installed::REPO), None, None, SW_SHOWNORMAL);
            },
            Cmd::Exit => self.quit = true,
        }
    }

    fn handle(&mut self, e: Ev) {
        match e {
            Ev::MeterMove => {
                if let Some(m) = &mut self.meter {
                    m.hover_t = 1.0;
                    if let Some(offset) = m.drag() {
                        self.cfg.offset = offset;
                    }
                }
            }
            Ev::MeterGrab => {
                self.fly.close();
                let Some(m) = &mut self.meter else { return };
                if !m.grab() {
                    // Double-clicked: back to its usual place.
                    self.cfg.offset = 0.0;
                    self.cfg.save();
                    m.go_home();
                    self.layout_dirty = true;
                }
            }
            Ev::MeterDrop => {
                if self.meter.as_mut().is_some_and(|m| m.release()) {
                    self.cfg.save();
                }
            }
            Ev::MeterLeave => {
                if let Some(m) = self.meter.as_mut().filter(|m| !m.held()) {
                    m.hover_t = 0.0;
                    m.press_t = 0.0;
                }
            }
            Ev::MeterDown => {
                if let Some(m) = &mut self.meter {
                    m.press_t = 1.0;
                }
            }
            Ev::MeterUp => {
                let was_pressed = self.meter.as_mut().map(|m| std::mem::replace(&mut m.press_t, 0.0) > 0.5).unwrap_or(false);
                if was_pressed {
                    self.toggle_flyout();
                }
            }
            Ev::MeterContext => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                if self.fly.is_open() {
                    self.fly.close();
                }
                self.show_menu(self.ctrl, p.x, p.y, true, false);
            }
            Ev::FlyMove(x, y) => self.fly.mouse_move(x, y),
            Ev::FlyLeave => self.fly.mouse_leave(),
            Ev::FlyDown(x, y) => self.fly.mouse_down(x, y),
            Ev::FlyUp(x, y) => match self.fly.mouse_up(x, y) {
                Some(FlyAction::Range(r)) => {
                    self.fly.set_range(r);
                    self.cfg.range = r;
                    self.cfg.save();
                }
                Some(FlyAction::Menu(x, y)) => self.show_menu(self.fly.hwnd, x, y, false, true),
                None => {}
            },
            Ev::FlyContext => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                self.show_menu(self.fly.hwnd, p.x, p.y, false, false);
            }
            Ev::FlyDeactivate(h) => {
                if h == self.fly.hwnd.0 as isize && self.fly.is_open() {
                    self.fly.close();
                    self.fly_deact = Some(Instant::now());
                }
            }
            Ev::FlyEsc => {
                if !self.fly.escape() {
                    self.fly.close();
                }
            }
            Ev::FlyPaint => self.fly.invalidate(),
            Ev::Theme => {
                self.th = theme::load();
                self.sync_flyout_style();
                self.fly.invalidate();
                if let Some(m) = &mut self.meter {
                    m.invalidate();
                    m.render(&self.g, &self.th);
                }
            }
            Ev::Layout => self.layout_dirty = true,
            Ev::TaskbarCreated => {
                // Explorer restarted: our old window died with the old taskbar.
                self.meter = None;
                self.ensure_meter();
            }
            Ev::Open => {
                if !self.fly.is_open() {
                    self.open_flyout();
                }
            }
            Ev::Quit => self.quit = true,
        }
    }
}

