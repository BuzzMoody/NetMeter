//! The readout that lives inside the taskbar.
//!
//! It is a *child window of `Shell_TrayWnd`*, not a topmost popup hovering above it:
//!  * it is clipped, hidden and z-ordered together with the taskbar — full-screen apps
//!    cover it exactly like they cover the clock, and it can never steal their clicks;
//!  * it moves with auto-hide and survives taskbar animations for free.
//! The window is WS_EX_LAYERED so we can draw anti-aliased text with per-pixel alpha
//! directly over the taskbar's Mica/acrylic background.

use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetDoubleClickTime, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_NOT_PRESENT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::Graphics::Gdi::MapWindowPoints;

use crate::anim::{approach, approach_eps};
use crate::app::{push, Ev};
use crate::fmt::{self, Units};
use crate::gfx::{font, Align, Gfx, Surface, REGULAR};
use crate::theme::{Color, Theme};
use crate::tray;

pub const CLASS: PCWSTR = w!("NetMeter.Meter");
pub const WM_MOUSELEAVE: u32 = 0x02A3;

const FONT_SIZE: f32 = 12.0;
const PAD_L: f32 = 9.0;
const ARROW_W: f32 = 8.0;
const GAP: f32 = 6.0;
const UNIT_GAP: f32 = 3.5;
const PAD_R: f32 = 9.0;
const LINE_H: f32 = 16.0;

// The same with the unit under its number, for a taskbar at the side of the screen.
const UNIT_SIZE: f32 = 10.0;
const STACK_ARROW_W: f32 = 6.5;
const STACK_GAP: f32 = 4.5;
const NUM_H: f32 = 15.0;
const UNIT_H: f32 = 12.0;
const STACK_SPACE: f32 = 4.0;
/// Above and below the stack, up to the edge of the hover plate.
const STACK_PAD: f32 = 6.0;

/// The notification area isn't where Windows said.
const WM_APP_TRAY: u32 = WM_APP + 1;

/// Holding these while dragging moves the meter: MK_CONTROL and MK_SHIFT.
const MOVE_KEYS: usize = 0x0008 | 0x0004;

/// Between the hover plate and the ends of the window.
const PLATE_GAP: f32 = 2.0;

/// How the readout fits the taskbar. Sizes are in DIPs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fit {
    /// The taskbar is at the left or right edge of the screen.
    side: bool,
    /// Each unit goes under its number: the taskbar is too narrow for them to share a line.
    stacked: bool,
    w: f32,
    h: f32,
    /// Size of the text and arrows. Below 1 only where there's no room for the usual size.
    k: f32,
    /// Distance between the two lines when not stacked.
    line: f32,
    /// Between the hover plate and the long edges of the taskbar.
    inset: f32,
}

impl Fit {
    /// `bar`: size of the taskbar. `num`, `unit`: width of the widest number and unit.
    fn new(bar: (f32, f32), num: f32, unit: f32) -> Fit {
        let side = bar.1 > bar.0;
        let thick = bar.0.min(bar.1);
        let slim = thick < 40.0;
        let w = PAD_L + ARROW_W + GAP + num + UNIT_GAP + unit + PAD_R;
        if side && thick < w {
            let inset = if slim { 2.0 } else { 3.0 };
            let widest = (STACK_ARROW_W + STACK_GAP + num).max(unit * UNIT_SIZE / FONT_SIZE);
            let k = ((thick - 2.0 * inset - 2.0) / widest).min(1.0);
            let h = (2.0 * (NUM_H + UNIT_H) + STACK_SPACE) * k + 2.0 * (STACK_PAD + PLATE_GAP);
            return Fit { side, stacked: true, w: thick, h, k, line: 0.0, inset };
        }
        if side {
            // Wide enough for the usual two lines, with the plate they have at the bottom.
            let h = 2.0 * (LINE_H + 4.0 + PLATE_GAP);
            return Fit { side, stacked: false, w, h, k: 1.0, line: LINE_H, inset: PLATE_GAP };
        }
        let line = ((thick - 4.0) / 2.0).min(LINE_H);
        let k = (line / 13.0).min(1.0);
        let w = PAD_L + PAD_R + (w - PAD_L - PAD_R) * k;
        Fit { side, stacked: false, w, h: thick, k, line, inset: if slim { 2.0 } else { 4.0 } }
    }
}

pub struct Meter {
    pub hwnd: HWND,
    pub taskbar: HWND,
    surf: Option<Surface>,
    pub scale: f32,
    w: i32,
    h: i32,
    fit: Fit,
    /// Position along the taskbar, and where it is gliding to.
    at: f32,
    to: f32,
    /// Position across it.
    across: i32,
    /// Position along it next to the notification area.
    home: f32,
    placed: bool,
    /// When the taskbar last changed its size or edge.
    changed: Option<Instant>,
    /// Glide the whole way, however far that is.
    far: bool,
    /// While being dragged: where along the meter the mouse holds it, and whether it moved.
    held: Option<(f32, bool)>,
    /// When it was last let go without having moved: maybe half of a double-click.
    tapped: Option<Instant>,
    num_w: f32,
    unit_w: f32,
    units: Units,
    // animation state
    hover: f32,
    pub hover_t: f32,
    press: f32,
    pub press_t: f32,
    active: f32,
    pub active_t: f32,
    /// Displayed rates live in log space (ln(1+B/s)) so big jumps glide evenly.
    dn: f32,
    up: f32,
    dn_t: f32,
    up_t: f32,
    key: String,
}

pub unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
            push(Ev::MeterMove);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            push(Ev::MeterLeave);
            LRESULT(0)
        }
        WM_LBUTTONDOWN if wp.0 & MOVE_KEYS == MOVE_KEYS => {
            SetCapture(hwnd);
            push(Ev::MeterGrab);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            push(Ev::MeterDown);
            LRESULT(0)
        }
        WM_LBUTTONUP if GetCapture() == hwnd => {
            let _ = ReleaseCapture(); // sends WM_CAPTURECHANGED
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            push(Ev::MeterUp);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            push(Ev::Layout);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            push(Ev::MeterDrop);
            LRESULT(0)
        }
        // Handle (and swallow) the context menu ourselves — DefWindowProc would
        // forward it to the taskbar, which would pop its own menu.
        WM_CONTEXTMENU => LRESULT(0),
        WM_RBUTTONUP => {
            push(Ev::MeterContext);
            LRESULT(0)
        }
        // Don't activate the taskbar when clicked; lets the flyout toggle cleanly.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn find_taskbar() -> Option<(HWND, HWND)> {
    unsafe {
        let tb = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let tray = FindWindowExW(tb, None, w!("TrayNotifyWnd"), None).unwrap_or_default();
        Some((tb, tray))
    }
}

impl Meter {
    pub fn create(hinst: HINSTANCE) -> Option<Meter> {
        let (tb, _) = find_taskbar()?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY | WS_EX_TOOLWINDOW,
                CLASS,
                w!("NetMeter"),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                tb,
                None,
                hinst,
                None,
            )
        };
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                crate::app::log(&format!("CreateWindowEx(meter) failed: {e}"));
                return None;
            }
        };
        Some(Self::new(hwnd, tb))
    }

    fn new(hwnd: HWND, taskbar: HWND) -> Meter {
        Meter {
            hwnd,
            taskbar,
            surf: None,
            scale: 1.0,
            w: 0,
            h: 0,
            fit: Fit::default(),
            at: 0.0,
            to: 0.0,
            across: 0,
            home: 0.0,
            placed: false,
            changed: None,
            far: false,
            held: None,
            tapped: None,
            num_w: 0.0,
            unit_w: 0.0,
            units: Units::Bytes,
            hover: 0.0,
            hover_t: 0.0,
            press: 0.0,
            press_t: 0.0,
            active: 0.0,
            active_t: 0.0,
            dn: 0.0,
            up: 0.0,
            dn_t: 0.0,
            up_t: 0.0,
            key: String::new(),
        }
    }

    pub fn alive(&self) -> bool {
        unsafe {
            IsWindow(self.hwnd).as_bool()
                && IsWindow(self.taskbar).as_bool()
                && GetParent(self.hwnd).map(|p| p == self.taskbar).unwrap_or(false)
                && find_taskbar().map(|(tb, _)| tb == self.taskbar).unwrap_or(false)
        }
    }

    /// Measure, size and (re)position next to the notification area.
    pub fn layout(&mut self, g: &Gfx, units: Units, offset: f32) {
        unsafe {
            let dpi = GetDpiForWindow(self.taskbar);
            let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
            let mut tb = RECT::default();
            let _ = GetWindowRect(self.taskbar, &mut tb);
            let tray = find_taskbar().map(|(_, tray)| {
                let mut r = RECT::default();
                let _ = GetWindowRect(tray, &mut r);
                r
            });

            let was = self.fit.side;
            let resized = self.resize(g, units, scale, (tb.right - tb.left, tb.bottom - tb.top));
            let side = self.fit.side;
            let end = tray_edge(tb, tray.unwrap_or_default(), side, scale) - (PLATE_GAP * scale).round() as i32;
            // Centred across the taskbar, which it usually fills.
            let mut p = [if side {
                POINT { x: (tb.left + tb.right - self.w) / 2, y: end - self.h }
            } else {
                POINT { x: end - self.w, y: (tb.top + tb.bottom - self.h) / 2 }
            }];
            MapWindowPoints(None, self.taskbar, &mut p);
            let (home, across) = if side { (p[0].y, p[0].x) } else { (p[0].x, p[0].y) };
            self.home = home as f32;
            // Moved along by the user, but never off the end of the taskbar.
            self.to = (self.home - (offset * scale).round()).max(self.home.min(0.0));
            let moved = across != self.across;
            self.across = across;

            if resized || moved {
                self.changed = Some(Instant::now());
            }
            self.arrive_if_changed();
            if self.placed && side != was {
                tray::check(self.taskbar, side, self.hwnd, WM_APP_TRAY);
            }
            if !self.placed || side != was {
                self.at = self.to;
                let show = if self.placed { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_SHOWWINDOW };
                self.placed = true;
                self.put(HWND_TOP, show);
            } else if resized || moved {
                self.put(HWND_TOP, SWP_NOACTIVATE);
            } else if GetWindow(self.taskbar, GW_CHILD).map(|c| c != self.hwnd).unwrap_or(false) {
                // Explorer reshuffled its children: get back above the XAML island.
                let _ = SetWindowPos(self.hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    /// The mouse takes hold of it, to move it. False for the second half of a double-click.
    pub fn grab(&mut self) -> bool {
        let double = unsafe { GetDoubleClickTime() } as u128;
        if self.tapped.take().is_some_and(|t| t.elapsed().as_millis() < double) {
            return false;
        }
        self.held = Some((self.pointer() - self.at, false));
        self.press_t = 1.0;
        unsafe {
            // For as long as the mouse is captured.
            let _ = LoadCursorW(None, if self.fit.side { IDC_SIZENS } else { IDC_SIZEWE }).map(|c| SetCursor(c));
        }
        true
    }

    /// Follows the mouse. Returns the new distance to the notification area, in DIPs, if
    /// it's being dragged.
    pub fn drag(&mut self) -> Option<f32> {
        self.held?;
        Some(self.drag_to(self.pointer()))
    }

    fn drag_to(&mut self, pointer: f32) -> f32 {
        if let Some((grip, moved)) = &mut self.held {
            let at = (pointer - *grip).clamp(self.home.min(0.0), self.home).round();
            *moved |= at != self.at.round();
            if *moved {
                let old = self.at.round();
                (self.at, self.to) = (at, at);
                if at != old {
                    self.put(HWND::default(), SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }
        (self.home - self.to) / self.scale
    }

    /// Lets go. True if it had been moved.
    pub fn release(&mut self) -> bool {
        let Some((_, moved)) = self.held.take() else { return false };
        self.tapped = (!moved).then(Instant::now);
        self.press_t = 0.0;
        let (r, p) = (self.screen_rect(), cursor());
        self.hover_t = if p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom { 1.0 } else { 0.0 };
        moved
    }

    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Glides back to the notification area, once `layout` says so.
    pub fn go_home(&mut self) {
        self.far = true;
    }

    /// Mouse position along the taskbar.
    fn pointer(&self) -> f32 {
        let mut p = [cursor()];
        unsafe {
            MapWindowPoints(None, self.taskbar, &mut p);
        }
        (if self.fit.side { p[0].y } else { p[0].x }) as f32
    }

    /// Explorer moves the tray a moment after it has changed the taskbar. Gliding there would
    /// take the readout across the tray's icons, so it jumps.
    fn arrive_if_changed(&mut self) {
        if self.changed.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            self.at = self.to;
            self.put(HWND::default(), SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Fits the readout to a taskbar of `bar` pixels. True if that changed its size or shape.
    fn resize(&mut self, g: &Gfx, units: Units, scale: f32, bar: (i32, i32)) -> bool {
        if self.num_w == 0.0 || units != self.units {
            let f = font(FONT_SIZE, REGULAR);
            self.num_w = ["888", "88.8"].iter().map(|s| g.measure(s, f)).fold(0.0, f32::max);
            self.unit_w = fmt::unit_names(units).iter().map(|s| g.measure(s, f)).fold(0.0, f32::max);
        }
        let fit = Fit::new((bar.0 as f32 / scale, bar.1 as f32 / scale), self.num_w, self.unit_w);
        if self.surf.is_some() && units == self.units && scale == self.scale && fit == self.fit {
            return false;
        }
        (self.units, self.scale, self.fit) = (units, scale, fit);
        // Whole pixels, and as thick as the taskbar where it fills that.
        self.w = if fit.stacked { bar.0 } else { (fit.w * scale).ceil() as i32 };
        self.h = if fit.side { (fit.h * scale).ceil() as i32 } else { bar.1 };
        self.surf = Surface::new(g, self.w, self.h, scale).ok();
        self.key.clear();
        true
    }

    /// Moves the window to where the readout is now.
    fn put(&self, above: HWND, flags: SET_WINDOW_POS_FLAGS) {
        let at = self.at.round() as i32;
        let (x, y) = if self.fit.side { (self.across, at) } else { (at, self.across) };
        unsafe {
            let _ = SetWindowPos(self.hwnd, above, x, y, self.w, self.h, flags);
        }
    }

    pub fn set_rates(&mut self, dn: f64, up: f64) {
        self.dn_t = (dn.max(0.0) + 1.0).ln() as f32;
        self.up_t = (up.max(0.0) + 1.0).ln() as f32;
    }

    pub fn shown_rates(&self) -> (f64, f64) {
        ((self.dn.exp() - 1.0).max(0.0) as f64, (self.up.exp() - 1.0).max(0.0) as f64)
    }

    pub fn animating(&self) -> bool {
        self.dn != self.dn_t
            || self.up != self.up_t
            || self.hover != self.hover_t
            || self.press != self.press_t
            || self.active != self.active_t
            || (self.at - self.to).abs() > 0.01
    }

    /// Whether anyone can see it. Nobody can on a locked PC, behind a full-screen app or
    /// while the taskbar is hidden.
    pub fn in_view(&self) -> bool {
        let r = self.screen_rect();
        let middle = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        unsafe { WindowFromPoint(middle) == self.hwnd && SHQueryUserNotificationState() != Ok(QUNS_NOT_PRESENT) }
    }

    /// Goes straight to where everything is heading.
    pub fn settle(&mut self) {
        self.frame(10.0);
    }

    pub fn frame(&mut self, dt: f32) {
        // 1 % in log space is below the 3-significant-digit display resolution.
        approach_eps(&mut self.dn, self.dn_t, dt, 0.075, 0.01);
        approach_eps(&mut self.up, self.up_t, dt, 0.075, 0.01);
        approach(&mut self.hover, self.hover_t, dt, 0.05);
        approach(&mut self.press, self.press_t, dt, 0.03);
        approach(&mut self.active, self.active_t, dt, 0.06);
        let old = self.at.round();
        // Glide alongside the tray when its icons change.
        let jump = !self.far && (self.at - self.to).abs() > 40.0 * self.scale;
        if jump || !approach(&mut self.at, self.to, dt, 0.06) {
            (self.at, self.far) = (self.to, false);
        }
        if self.at.round() != old {
            self.put(HWND::default(), SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub fn screen_rect(&self) -> RECT {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        r
    }

    pub fn invalidate(&mut self) {
        self.key.clear();
    }

    pub fn render(&mut self, g: &Gfx, th: &Theme) {
        let Some(surf) = &self.surf else { return };
        let (dn, up) = self.shown_rates();
        let (dn_n, dn_u) = fmt::rate(dn, self.units);
        let (up_n, up_u) = fmt::rate(up, self.units);
        // Arrow brightness follows activity: dim when idle, full when busy.
        let act = |r: f64| (((r + 1.0).log10() - 2.5) / 3.0).clamp(0.0, 1.0) as f32;
        let q = |v: f32| (v * 40.0).round() / 40.0;
        let (a_dn, a_up) = (q(0.4 + 0.6 * act(dn)), q(0.4 + 0.6 * act(up)));
        let bg = q(self.hover.max(self.active));
        let pr = q(self.press);

        // Only touch pixels when something visible changed.
        let key = format!("{dn_n}{dn_u}|{up_n}{up_u}|{a_dn}|{a_up}|{bg}|{pr}|{}|{}", th.dark, self.w);
        if key == self.key {
            return;
        }
        self.key = key;

        let (w, h) = (self.w as f32 / self.scale, self.h as f32 / self.scale);
        let fit = self.fit;
        let k = fit.k;
        let (num_w, unit_w) = (self.num_w * k, self.unit_w * k);
        surf.draw(g, |c| {
            // Alpha 1/255 everywhere: invisible, but makes the whole box clickable
            // (fully transparent pixels of layered windows are click-through).
            c.fill_rect(0.0, 0.0, w, h, Color::rgba(0.0, 0.0, 0.0, 1.0 / 255.0));

            // Hover / pressed plate, same geometry as native taskbar buttons.
            let plate = th.tb_hover.lerp(th.tb_press, pr);
            let (px, py) = if fit.side { (fit.inset, PLATE_GAP) } else { (PLATE_GAP, fit.inset) };
            c.fill_rr(px, py, w - 2.0 * px, h - 2.0 * py, 4.0, plate.a(bg.max(pr)));

            let f = font(FONT_SIZE * k, REGULAR);
            let rows = [(&dn_n, dn_u, th.dn, a_dn, true), (&up_n, up_u, th.up, a_up, false)];
            if fit.stacked {
                let small = font(UNIT_SIZE * k, REGULAR);
                let (num_h, unit_h) = (NUM_H * k, UNIT_H * k);
                let left = (w - (STACK_ARROW_W + STACK_GAP) * k - num_w) / 2.0;
                let mut y = (h - 2.0 * (num_h + unit_h) - STACK_SPACE * k) / 2.0;
                for (n, u, col, a, down) in rows {
                    c.arrow(left + STACK_ARROW_W * k / 2.0, y + num_h / 2.0, 8.5 * k, down, col.a(a), 1.35);
                    c.text(n, f, left + (STACK_ARROW_W + STACK_GAP) * k, y, num_w, num_h, Align::Right, th.text);
                    c.text(u, small, 0.0, y + num_h, w, unit_h, Align::Center, th.text2);
                    y += num_h + unit_h + STACK_SPACE * k;
                }
                return;
            }
            // Text sits low in its line. That shows where the lines are closer together.
            let up = if fit.line < LINE_H { 1.0 } else { 0.0 };
            let top = ((h - fit.line * 2.0) / 2.0).round() - up;
            let num_x = PAD_L + (ARROW_W + GAP) * k;
            let unit_x = num_x + num_w + UNIT_GAP * k;
            for (i, (n, u, col, a, down)) in rows.into_iter().enumerate() {
                let y = top + i as f32 * fit.line;
                c.arrow(PAD_L + ARROW_W * k / 2.0, y + fit.line / 2.0, 8.5 * k, down, col.a(a), 1.35);
                c.text(n, f, num_x, y, num_w, fit.line, Align::Right, th.text);
                c.text(u, f, unit_x, y, unit_w + 2.0, fit.line, Align::Left, th.text2);
            }
        });
        surf.present(self.hwnd, None, 255);
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// Where the notification area starts (its ^ chevron), in screen pixels: its left edge, or
/// its top on a taskbar at the side.
fn tray_edge(tb: RECT, tray: RECT, side: bool, scale: f32) -> i32 {
    if tray.right <= tray.left || tray.bottom <= tray.top {
        // Not there yet: about where it will be.
        return if side { tb.bottom - (200.0 * scale) as i32 } else { tb.right - (300.0 * scale) as i32 };
    }
    tray::edge(tray, side)
}

impl Drop for Meter {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settling_leaves_nothing_to_animate() {
        let mut m = Meter::new(HWND::default(), HWND::default());
        m.set_rates(50e6, 300.0);
        (m.to, m.hover_t) = (500.0, 1.0);
        m.frame(0.016);
        assert!(m.animating() && m.shown_rates().0 < 1e6);
        m.settle();
        assert!(!m.animating());
        let (dn, up) = m.shown_rates();
        assert!((dn / 50e6 - 1.0).abs() < 1e-3 && (up / 300.0 - 1.0).abs() < 1e-3);
    }

    #[test]
    fn dragging_stays_on_the_taskbar() {
        let mut m = Meter::new(HWND::default(), HWND::default());
        (m.scale, m.home, m.at, m.to) = (1.5, 1500.0, 1500.0, 1500.0);
        m.held = Some((20.0, false));
        assert_eq!(m.drag_to(1520.0), 0.0);
        assert!(!m.release(), "a click isn't a move");
        m.held = Some((20.0, false));
        assert_eq!(m.drag_to(1220.0), 200.0);
        assert_eq!(m.drag_to(1900.0), 0.0);
        assert_eq!(m.drag_to(-300.0), 1000.0);
        assert!(!m.animating() && m.at == 0.0);
        assert!(m.release());
        assert!(m.drag().is_none());
        // Back home, all the way at a glide.
        m.go_home();
        m.to = m.home;
        m.frame(0.016);
        assert!(m.at > 0.0 && m.at < 1500.0);
        for _ in 0..200 {
            m.frame(0.016);
        }
        assert!(m.at == 1500.0 && !m.far);
    }

    #[test]
    fn follows_a_changing_taskbar_at_once() {
        let mut m = Meter::new(HWND::default(), HWND::default());
        (m.at, m.to, m.changed) = (100.0, 80.0, Instant::now().checked_sub(Duration::from_secs(2)));
        m.arrive_if_changed();
        assert_eq!(m.at, 100.0, "glides when only an icon came or went");
        m.changed = Some(Instant::now());
        m.arrive_if_changed();
        assert_eq!(m.at, 80.0);
    }

    // Taskbars, in DIPs.
    const DEFAULT: (f32, f32) = (1920.0, 48.0);
    const SMALL: (f32, f32) = (1920.0, 32.0);
    const SIDE: (f32, f32) = (48.0, 1080.0);
    const WIDE_SIDE: (f32, f32) = (160.0, 1080.0);

    #[test]
    fn every_taskbar_gets_a_readout_that_fits() {
        let (num, unit) = (23.0, 29.0);
        let line = PAD_L + ARROW_W + GAP + num + UNIT_GAP + unit + PAD_R;
        let usual = Fit { side: false, stacked: false, w: line, h: 48.0, k: 1.0, line: 16.0, inset: 4.0 };
        assert_eq!(Fit::new(DEFAULT, num, unit), usual);
        // Same text on the small one, closer together.
        assert_eq!(Fit::new(SMALL, num, unit), Fit { h: 32.0, line: 14.0, inset: 2.0, ..usual });
        assert_eq!(Fit::new(SIDE, num, unit), Fit { side: true, stacked: true, w: 48.0, h: 74.0, k: 1.0, line: 0.0, inset: 3.0 });
        // Showing the names of apps makes the taskbar wide enough for whole lines.
        assert_eq!(Fit::new(WIDE_SIDE, num, unit), Fit { side: true, h: 44.0, inset: 2.0, ..usual });
        for thick in 20..200 {
            let thick = thick as f32;
            let f = Fit::new((1920.0, thick), num, unit);
            assert!(2.0 * f.line <= thick - 4.0 && f.line >= 13.0 * f.k && f.k > 0.6, "{f:?}");
            let f = Fit::new((thick, 1080.0), num, unit);
            assert!(f.w <= thick, "{f:?}");
            assert!(!f.stacked || (STACK_ARROW_W + STACK_GAP + num) * f.k <= thick - 2.0 * f.inset, "{f:?}");
        }
    }

    #[test]
    fn ends_where_the_notification_area_starts() {
        let bottom = RECT { left: 0, top: 1032, right: 1920, bottom: 1080 };
        assert_eq!(tray_edge(bottom, RECT { left: 1700, ..bottom }, false, 1.0), 1700);
        assert_eq!(tray_edge(bottom, RECT::default(), false, 1.5), 1470);
        let side = RECT { left: 0, top: 0, right: 48, bottom: 1080 };
        assert_eq!(tray_edge(side, RECT { top: 900, ..side }, true, 1.0), 900);
        assert_eq!(tray_edge(side, RECT::default(), true, 1.0), 880);
    }

    /// Nothing may reach past the hover plate, and the two directions may not touch.
    #[test]
    fn nothing_is_cut_off() {
        let g = Gfx::new().unwrap();
        let th = crate::theme::load();
        for bar in [DEFAULT, SMALL, SIDE, WIDE_SIDE, (32.0, 1080.0)] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                for units in [Units::Bytes, Units::Bits] {
                    let mut m = Meter::new(HWND::default(), HWND::default());
                    let px = |dip: f32| (dip * scale).round() as i32;
                    assert!(m.resize(&g, units, scale, (px(bar.0), px(bar.1))));
                    assert!(!m.resize(&g, units, scale, (px(bar.0), px(bar.1))));
                    m.set_rates(88.8 * 1048576.0, 88.8 * 1048576.0);
                    m.settle();
                    m.render(&g, &th);
                    assert!(m.num_w > 0.0);
                    let (w, h) = (m.w as usize, m.h as usize);
                    let pixels = m.surf.as_ref().unwrap().pixels();
                    let ink = |x: usize, y: usize| pixels[y * w + x] >> 24 > 16;
                    let rows: Vec<bool> = (0..h).map(|y| (0..w).any(|x| ink(x, y))).collect();
                    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| ink(x, y))).collect();
                    let (px, py) = if m.fit.side { (m.fit.inset, PLATE_GAP) } else { (PLATE_GAP, m.fit.inset) };
                    let edges = |lit: &[bool], gap: f32| {
                        let gap = (gap * scale) as usize;
                        lit[..gap].iter().chain(&lit[lit.len() - gap..]).all(|&l| !l) && lit.iter().any(|&l| l)
                    };
                    let what = format!("{bar:?} at {scale} in {units:?}: {:?}", m.fit);
                    assert!(edges(&cols, px) && edges(&rows, py), "{what}");
                    // (The tail of the p in "Mbps" may reach down beside the numbers below it.)
                    let numbers = if m.fit.stacked { w } else { ((PAD_L + (ARROW_W + GAP + m.num_w) * m.fit.k) * scale) as usize };
                    assert!((h / 2 - 1..h / 2 + 2).any(|y| (0..numbers).all(|x| !ink(x, y))), "{what}");
                }
            }
        }
    }
}
