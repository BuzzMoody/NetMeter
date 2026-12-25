//! The flyout: opens from the meter like the Windows 11 Quick Settings / calendar
//! flyouts. Live speeds; a chart (1 min / 1 hour / 24 hours / 7 days / month) that
//! scrolls or glides to new data (`curve`), with hover inspection and drag-to-select; and a totals table whose
//! values show their average speed on hover.
//!
//! Two window flavours, fixed when the window is created:
//! * **Blurred** (default): a DWM popup with the system "transient window" backdrop —
//!   the same acrylic Windows 11 uses for its own flyouts. DWM draws the blur, the
//!   rounded corners, the border and the shadow; we only blit our content over it.
//! * **Solid**: a per-pixel-alpha layered window (`UpdateLayeredWindow`) that draws its
//!   own panel and soft shadow. Used when the toggle is off or Windows transparency
//!   effects are disabled.
//!
//! Either way the open/close animation is a slide plus a whole-window fade.
//!
//! Drawing is done on the CPU, so frames are only drawn when something changes, as often
//! as that kind of change needs (`fps`), and only the strip that changed is redrawn.

use std::sync::mpsc;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::ID2D1GeometrySink;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{approach, approach_eps, ease_in_quad, ease_out_cubic, lerp};
use crate::app::{push, Ev};
use crate::clock;
use crate::curve::{Curve, Step};
use crate::fmt::{self, Units};
use crate::gfx::{display, font, pt, screen_lightness, Align, Canvas, Gfx, Surface, REGULAR, SEMIBOLD};
use crate::history::{Totals, View};
use crate::meter::WM_MOUSELEAVE;
use crate::popup;
use crate::theme::{Color, Theme};

pub const CLASS: PCWSTR = w!("NetMeter.Flyout");

// Layout, in DIPs, relative to the panel's top-left.
const W: f32 = 360.0;
const M: f32 = 28.0; // transparent margin for our own drop shadow (solid mode only)
const P: f32 = 18.0;
const R: f32 = 8.0;
const CW: f32 = W - 2.0 * P; // content width
const Y_HEAD: f32 = 16.0;
const Y_RATES: f32 = 66.0;
const Y_SEG: f32 = 136.0;
const SEG_H: f32 = 30.0;
const Y_CHART: f32 = 182.0;
const CHART_H: f32 = 110.0;
const Y_AXIS: f32 = 296.0;
const Y_SEP: f32 = 324.0;
const Y_THEAD: f32 = 336.0;
const Y_ROWS: f32 = 354.0;
const ROW_H: f32 = 24.0;
pub const N_ROWS: usize = 6; // + the peak row
const H: f32 = Y_ROWS + ROW_H * (N_ROWS as f32 + 1.0) + 12.0;
const COL_W: f32 = 104.0;
const DN_X: f32 = P + CW - COL_W * 2.0;
const UP_X: f32 = P + CW - COL_W;
const MORE: (f32, f32, f32) = (W - P - 32.0 + 6.0, Y_HEAD + 2.0, 32.0); // x, y, size

pub const N_RANGES: usize = 5;
const RANGES: [&str; N_RANGES] = ["1 min", "1 hour", "24 hours", "7 days", "Month"];
const AXIS_LEFT: [&str; N_RANGES - 1] = ["60 seconds ago", "1 hour ago", "24 hours ago", "7 days ago"];
const PEAK_LABEL: [&str; N_RANGES] = ["Peak (1 min)", "Peak (1 hour)", "Peak (24 h)", "Peak (7 days)", "Peak (month)"];
/// Hover delay before a table tooltip appears (seconds).
const TIP_DELAY: f32 = 0.4;
/// A press that moves less than this (DIPs) is a click, not a drag.
const DRAG_MIN: f32 = 3.0;

// Strips that can be redrawn on their own: (top, bottom) in panel DIPs. Each must cover
// everything its part draws, and stop short of its neighbours. Tops are multiples of 4:
// whole pixels at every 25 % step of display scaling, without which text (whose baseline
// snaps to pixels) could land a pixel higher or lower than in a full redraw.
const RATES_STRIP: (f32, f32) = (Y_RATES - 2.0, Y_SEG - 2.0);
const CHART_STRIP: (f32, f32) = (Y_CHART - 6.0, Y_AXIS);

/// Frames per second for animations that answer the user (capped at the display rate)…
const FPS_UI: f32 = 144.0;
/// …for speeds gliding to new values…
pub const FPS_DATA: f32 = 60.0;
/// …and for noticing things that don't announce themselves. The chart's is a setting.
const FPS_WAIT: f32 = 30.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Seg(usize),
    More,
    Chart,
    /// A byte total in the table: (row, 0 = download / 1 = upload).
    Cell(usize, usize),
}

pub enum FlyAction {
    Range(usize),
    Menu(i32, i32),
}

/// One line of the totals table. `secs` is the time the total was measured over.
#[derive(Clone, Copy, Default)]
pub struct Row {
    pub label: &'static str,
    pub dn: u64,
    pub up: u64,
    pub secs: f64,
}

/// Totals for a chart selection covering `[ta, tb)` (Unix seconds).
#[derive(Clone, Copy, Debug)]
pub struct SelStats {
    pub ta: f64,
    pub tb: f64,
    pub t: Totals,
}

pub struct FlyData<'a> {
    pub title: &'a str,
    pub sub: &'a str,
    pub dn: f64,
    pub up: f64,
    pub rows: &'a [Row; N_ROWS],
    /// Peak (download, upload) for each range, for the table's last row.
    pub peaks: &'a [(f32, f32); N_RANGES],
    pub views: &'a [View; N_RANGES],
    /// Left axis label of the month view ("Mon 1 Dec").
    pub month_label: &'a str,
    pub sel: Option<SelStats>,
    /// 0..1 progress towards the next 1-second sample (drives smooth scrolling).
    pub phase: f32,
    pub units: Units,
}

pub struct Flyout {
    pub hwnd: HWND,
    /// DWM acrylic window (true) or self-drawn layered window (false).
    pub blur: bool,
    /// Margin around the panel inside the window, in DIPs.
    m: f32,
    /// Strength (0..1) of our own tint over the acrylic, from the backdrop's lightness.
    tint: f32,
    tint_target: f32,
    tint_rx: Option<mpsc::Receiver<f32>>,
    shown_pos: Option<(i32, i32)>,
    shown_alpha: Option<u8>,
    surf: Option<Surface>,
    scale: f32,
    pos: (i32, i32),
    /// Direction of the taskbar, which it slides out from.
    toward: (i32, i32),
    /// Whether Windows' animations are on.
    motion: bool,
    // open/close
    vis: f32,
    from: f32,
    to: f32,
    start: Instant,
    dur: f32,
    // content state
    pub range: usize,
    pill: f32,
    grow_start: Instant,
    curve: Curve,
    chart_fps: f32,
    ymax: f32,
    ymax_t: f32,
    ymax_label: String,
    mouse: Option<(f32, f32)>,
    press: Hit,
    hov: [f32; N_RANGES + 2], // segments…, more, chart
    // chart selection
    drag: Option<(f32, f32)>, // panel x at press, panel x now
    dragging: bool,
    sel: Option<(usize, f64, f64)>, // range, first point time, last point time
    live_sel: Option<(usize, f64, f64)>, // `sel`, or the drag in progress
    sel_t: f32,                     // header crossfade live ↔ selection
    shown_sel: Option<SelStats>,    // kept while the crossfade runs out
    /// Animated widths of the live download / upload readouts (for centring).
    rate_w: [f32; 2],
    // what needs drawing
    dirty: bool, // everything, on the next frame
    moved: bool, // the mouse, since the last frame
    /// Which parts are mid-animation, and whether at the fastest rate.
    ui_moving: bool,
    chart_moving: bool,
    rates_moving: bool,
    fast: bool,
    /// Waiting for something that will not announce itself (tooltip delay, tint).
    waiting: bool,
    shown_rates: [(String, &'static str); 2],
    chart_drawn: Instant,
    /// The chart changed after `chart_drawn`, but its next frame wasn't due yet.
    chart_stale: bool,
    // table tooltip
    tip_cell: Option<(usize, usize)>,
    tip_since: Instant,
    tip_shown: Option<(usize, usize)>,
    tip_a: f32,
}

pub unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    match msg {
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
            push(Ev::FlyMove(x, y));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            push(Ev::FlyLeave);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            push(Ev::FlyDown(x, y));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            push(Ev::FlyUp(x, y));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            push(Ev::FlyContext);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                push(Ev::FlyDeactivate(hwnd.0 as isize));
            }
            LRESULT(0)
        }
        // We draw from `frame`, not here: just have everything drawn again soon.
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            push(Ev::FlyPaint);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // DWM swaps acrylic for a flat fill on inactive windows. Always paint as active,
        // so the panel stays blurred while it fades out after losing focus.
        WM_NCACTIVATE => DefWindowProcW(hwnd, msg, WPARAM(1), lp),
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
            push(Ev::FlyEsc);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl Flyout {
    pub fn new(hinst: HINSTANCE, range: usize, chart_fps: u32, blur: bool, dark: bool) -> Result<Self> {
        // Both flavours are layered: solid uses per-pixel UpdateLayeredWindow; blurred uses
        // SetLayeredWindowAttributes for its whole-window fade (DWM still draws the backdrop).
        let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = unsafe { CreateWindowExW(ex, CLASS, w!("Network activity"), WS_POPUP, 0, 0, 1, 1, None, None, hinst, None)? };
        if blur {
            unsafe {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            }
            popup::frame(hwnd, true);
        }
        let now = Instant::now();
        let range = range.min(N_RANGES - 1);
        let mut f = Self {
            hwnd,
            blur,
            m: if blur { 0.0 } else { M },
            tint: 0.0,
            tint_target: 0.0,
            tint_rx: None,
            shown_pos: None,
            shown_alpha: None,
            surf: None,
            scale: 1.0,
            pos: (0, 0),
            toward: (0, 1),
            motion: true,
            vis: 0.0,
            from: 0.0,
            to: 0.0,
            start: now,
            dur: 0.2,
            range,
            pill: range as f32,
            grow_start: now,
            curve: Curve::default(),
            chart_fps: 0.0,
            ymax: 0.0,
            ymax_t: 0.0,
            ymax_label: String::new(),
            mouse: None,
            press: Hit::None,
            hov: [0.0; N_RANGES + 2],
            drag: None,
            dragging: false,
            sel: None,
            live_sel: None,
            sel_t: 0.0,
            shown_sel: None,
            rate_w: [0.0; 2],
            dirty: true,
            moved: false,
            ui_moving: false,
            chart_moving: false,
            rates_moving: false,
            fast: false,
            waiting: false,
            shown_rates: Default::default(),
            chart_drawn: now,
            chart_stale: false,
            tip_cell: None,
            tip_since: now,
            tip_shown: None,
            tip_a: 0.0,
        };
        f.set_dark(dark);
        f.set_chart_fps(chart_fps);
        Ok(f)
    }

    /// 0 = as fast as the display (the caller never asks for more than that anyway).
    pub fn set_chart_fps(&mut self, fps: u32) {
        self.chart_fps = if fps == 0 { f32::INFINITY } else { fps as f32 };
    }

    /// Tint of the acrylic (and the border/shadow) follows light/dark mode.
    pub fn set_dark(&self, dark: bool) {
        if self.blur {
            popup::set_dark(self.hwnd, dark);
        }
    }

    pub fn is_open(&self) -> bool {
        self.to == 1.0
    }

    pub fn visible(&self) -> bool {
        self.to == 1.0 || self.vis > 0.0
    }

    /// Something outside changed (data, theme, units): redraw everything once.
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// How often `frame` needs calling right now; 0 = not until something happens.
    pub fn fps(&self) -> f32 {
        if !self.visible() {
            return 0.0;
        }
        let chart = (self.range == 0 && self.motion) || self.chart_moving || self.chart_stale;
        [
            (self.dirty || self.moved || self.fast, FPS_UI),
            (chart, self.chart_fps),
            (self.rates_moving, FPS_DATA),
            (self.waiting, FPS_WAIT),
        ]
        .iter()
        .fold(0.0, |max, &(on, fps)| if on { fps.max(max) } else { max })
    }

    /// The chart selection (or drag in progress): (range, first point time, last point time).
    pub fn selection(&self) -> Option<(usize, f64, f64)> {
        self.live_sel
    }

    /// `anchor` = meter rect, `tb` = taskbar rect, `mon` = monitor rect (all screen px).
    pub fn open(&mut self, g: &Gfx, anchor: RECT, tb: RECT, mon: RECT, scale: f32) {
        if self.is_open() {
            return;
        }
        let first = !self.visible();
        let m = self.m;
        if first || scale != self.scale || self.surf.is_none() {
            self.scale = scale;
            let ww = ((W + 2.0 * m) * scale).ceil() as i32;
            let wh = ((H + 2.0 * m) * scale).ceil() as i32;
            self.surf = Surface::new(g, ww, wh, scale).ok();
            if self.blur {
                unsafe {
                    let _ = SetWindowPos(self.hwnd, HWND::default(), 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }
        let s = scale;
        let (pw, ph) = ((W * s) as i32, (H * s) as i32);
        let ((px, py), toward) = popup::place(anchor, tb, mon, (popup::GAP * s) as i32, (pw, ph));
        self.toward = toward;
        self.pos = (px - (m * s) as i32, py - (m * s) as i32);

        let now = Instant::now();
        self.from = self.vis;
        self.to = 1.0;
        self.start = now;
        self.dur = 0.24;
        self.dirty = true;
        if first {
            if self.blur {
                // Look at what the acrylic is about to blur, while we are still hidden.
                // Reading the screen back takes ~15 ms, so do it off the UI thread; the
                // tint eases in during the fade (starting from last time's value).
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    if let Some(l) = screen_lightness(px, py, pw, ph) {
                        let _ = tx.send(popup::tint_strength(l));
                    }
                });
                self.tint_rx = Some(rx);
            }
            self.grow_start = now;
            self.curve.clear();
            self.ymax = 0.0;
            self.pill = self.range as f32;
            self.mouse = None;
            self.hov = [0.0; N_RANGES + 2];
            self.clear_selection();
            self.sel_t = 0.0;
            self.rate_w = [0.0; 2]; // snap (not glide) to the first widths
            self.tip_cell = None;
            self.tip_shown = None;
            self.tip_a = 0.0;
            self.present(0, &[self.all_rows()]);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn close(&mut self) {
        if self.to == 0.0 {
            return;
        }
        self.from = self.vis;
        self.to = 0.0;
        self.start = Instant::now();
        self.dur = 0.14;
        self.dirty = true;
        self.press = Hit::None;
        self.end_drag();
    }

    pub fn set_range(&mut self, r: usize) {
        if r != self.range {
            self.range = r;
            self.dirty = true;
            self.grow_start = Instant::now();
            self.curve.clear();
            self.clear_selection();
        }
    }

    /// Esc: clears a selection if there is one (returns true), otherwise the caller closes.
    pub fn escape(&mut self) -> bool {
        if self.sel.is_some() || self.drag.is_some() {
            self.clear_selection();
            true
        } else {
            false
        }
    }

    fn clear_selection(&mut self) {
        self.end_drag();
        self.sel = None;
        self.live_sel = None;
        self.dirty = true;
    }

    fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.dragging = false;
    }

    fn window_pos(&self) -> POINT {
        let slide = ((1.0 - self.vis) * 10.0 * self.scale).round() as i32;
        POINT { x: self.pos.0 + self.toward.0 * slide, y: self.pos.1 + self.toward.1 * slide }
    }

    fn all_rows(&self) -> (i32, i32) {
        (0, self.surf.as_ref().map_or(0, |s| s.h))
    }

    /// The pixel rows of a strip given in panel DIPs.
    fn rows(&self, strip: (f32, f32)) -> (i32, i32) {
        let px = |y: f32| (y + self.m) * self.scale;
        (px(strip.0).floor() as i32, (px(strip.1).ceil() as i32).min(self.all_rows().1))
    }

    /// Put the freshly drawn `rows` on screen, at the animated position and opacity.
    fn present(&mut self, alpha: u8, rows: &[(i32, i32)]) {
        let p = self.window_pos();
        if !self.blur {
            if !rows.is_empty() || self.shown_pos != Some((p.x, p.y)) || self.shown_alpha != Some(alpha) {
                if let Some(surf) = &self.surf {
                    surf.present(self.hwnd, Some(p), alpha);
                }
                self.shown_pos = Some((p.x, p.y));
                self.shown_alpha = Some(alpha);
            }
            return;
        }
        unsafe {
            if self.shown_pos != Some((p.x, p.y)) {
                let _ = SetWindowPos(self.hwnd, HWND::default(), p.x, p.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                self.shown_pos = Some((p.x, p.y));
            }
            if self.shown_alpha != Some(alpha) {
                let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
                self.shown_alpha = Some(alpha);
            }
        }
        if let Some(surf) = &self.surf {
            for &r in rows {
                surf.blit(self.hwnd, r);
            }
        }
    }

    // ---- chart geometry (panel coordinates) -----------------------------------------

    /// x of (fractional) point index `fi`.
    fn x_at(&self, fi: f32) -> f32 {
        P + (fi - self.curve.left) * self.step()
    }

    fn step(&self) -> f32 {
        CW / self.curve.span.max(1.0)
    }

    /// Nearest on-chart point index to panel x.
    fn index_at(&self, x: f32) -> Option<usize> {
        (0..self.curve.pts.len())
            .map(|i| (i, self.x_at(i as f32)))
            .filter(|&(_, xi)| xi >= P - 0.5 && xi <= P + CW + 0.5)
            .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
            .map(|(i, _)| i)
    }

    fn to_panel(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.scale - self.m, y as f32 / self.scale - self.m)
    }

    fn hit(&self) -> Hit {
        let Some((x, y)) = self.mouse else { return Hit::None };
        let inside = |rx: f32, ry: f32, rw: f32, rh: f32| x >= rx && x < rx + rw && y >= ry && y < ry + rh;
        let segw = CW / N_RANGES as f32;
        for i in 0..N_RANGES {
            if inside(P + i as f32 * segw, Y_SEG, segw, SEG_H) {
                return Hit::Seg(i);
            }
        }
        if inside(MORE.0, MORE.1, MORE.2, MORE.2) {
            return Hit::More;
        }
        if inside(P, Y_CHART, CW, CHART_H) {
            return Hit::Chart;
        }
        for row in 0..N_ROWS {
            let ry = Y_ROWS + row as f32 * ROW_H;
            for (col, cx) in [DN_X, UP_X].into_iter().enumerate() {
                if inside(cx, ry, COL_W, ROW_H) {
                    return Hit::Cell(row, col);
                }
            }
        }
        Hit::None
    }

    pub fn mouse_move(&mut self, x: i32, y: i32) {
        let p = self.to_panel(x, y);
        self.mouse = Some(p);
        self.moved = true;
        if let Some((x0, _)) = self.drag {
            self.dirty = true;
            let cx = p.0.clamp(P, P + CW);
            self.drag = Some((x0, cx));
            if (cx - x0).abs() >= DRAG_MIN {
                self.dragging = true;
            }
        }
    }
    pub fn mouse_leave(&mut self) {
        if self.drag.is_none() {
            self.dirty = true;
            self.mouse = None;
            self.press = Hit::None;
        }
    }
    pub fn mouse_down(&mut self, x: i32, y: i32) {
        self.mouse_move(x, y);
        self.dirty = true;
        self.press = self.hit();
        if self.press == Hit::Chart {
            let (px, _) = self.mouse.unwrap_or_default();
            self.drag = Some((px, px));
            self.dragging = false;
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }
    pub fn mouse_up(&mut self, x: i32, y: i32) -> Option<FlyAction> {
        self.mouse_move(x, y);
        self.dirty = true;
        if self.drag.is_some() {
            if self.dragging {
                self.sel = self.live_sel; // commit the selection made while dragging
            } else {
                self.sel = None; // a plain click on the chart clears it
                self.live_sel = None;
            }
            self.end_drag();
            self.press = Hit::None;
            return None;
        }
        let h = self.hit();
        let p = std::mem::replace(&mut self.press, Hit::None);
        if h != p {
            return None;
        }
        match h {
            Hit::Seg(i) => Some(FlyAction::Range(i)),
            Hit::More => {
                let (s, m) = (self.scale, self.m);
                let wp = self.window_pos();
                Some(FlyAction::Menu(wp.x + ((m + MORE.0 + MORE.2) * s) as i32, wp.y + ((m + MORE.1 + MORE.2 + 2.0) * s) as i32))
            }
            _ => None,
        }
    }

    // ---- per frame -----------------------------------------------------------------

    pub fn frame(&mut self, dt: f32, g: &Gfx, th: &Theme, d: &FlyData) {
        if !self.visible() {
            return;
        }
        let now = Instant::now();
        let (mut dt, mut p) = (dt, ((now - self.start).as_secs_f32() / self.dur).clamp(0.0, 1.0));
        self.motion = th.motion;
        if !self.motion {
            (dt, p) = (f32::MAX, 1.0);
        }
        let e = if self.to > self.from { ease_out_cubic(p) } else { ease_in_quad(p) };
        self.vis = lerp(self.from, self.to, e);

        // What to draw: `all`, or just the chart and/or the live speeds. Something that
        // was still moving last frame is drawn once more, to show where it came to rest.
        let mut all = std::mem::take(&mut self.dirty) || self.ui_moving;
        let mut chart = self.chart_moving || self.chart_stale;
        let mut rates = self.rates_moving;
        let mut ui_moving = false;

        let hot = if self.drag.is_some() { Hit::Chart } else { self.hit() };
        let items = (0..N_RANGES).map(Hit::Seg).chain([Hit::More, Hit::Chart]);
        for (i, item) in items.enumerate() {
            ui_moving |= approach(&mut self.hov[i], if hot == item { 1.0 } else { 0.0 }, dt, 0.05);
        }
        ui_moving |= approach(&mut self.pill, self.range as f32, dt, 0.07);
        match self.tint_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(t)) => {
                self.tint_target = t;
                self.tint_rx = None;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => self.tint_rx = None,
            _ => {}
        }
        ui_moving |= approach(&mut self.tint, self.tint_target, dt, 0.05);

        // The chart: always on the move (1 min), or gliding when there is new data.
        let v = &d.views[self.range];
        if self.range == 0 {
            self.curve.scroll(v, if self.motion { d.phase } else { 1.0 });
            chart |= self.motion;
        } else {
            let step = self.curve.follow(v, dt);
            chart |= step != Step::Still;
            if step == Step::Cut {
                self.grow_start = now;
            }
        }

        // Selection: snap the drag to whole points, expressed as times so it stays put
        // while the chart scrolls.
        let old_sel = self.live_sel;
        if let (Some((a, b)), true) = (self.drag, self.dragging) {
            if let (Some(ia), Some(ib)) = (self.index_at(a.min(b)), self.index_at(a.max(b))) {
                let time = |i: usize| self.curve.t0 + i as f64 * self.curve.dt;
                self.live_sel = Some((self.range, time(ia), time(ib)));
            }
        } else if self.drag.is_none() {
            self.live_sel = self.sel;
        }
        if self.live_sel != old_sel {
            self.dirty = true; // its totals (`d.sel`) follow on the next frame
        }
        if let Some(s) = d.sel {
            self.shown_sel = Some(s);
        }
        ui_moving |= approach(&mut self.sel_t, if d.sel.is_some() { 1.0 } else { 0.0 }, dt, 0.06);

        self.rates_moving = false;
        for (i, rate) in [d.dn, d.up].into_iter().enumerate() {
            let shown = fmt::rate(rate, d.units);
            let target = number_width(g, &shown.0, shown.1);
            if self.rate_w[i] <= 0.0 {
                self.rate_w[i] = target;
            }
            self.rates_moving |= approach_eps(&mut self.rate_w[i], target, dt, 0.09, 0.1);
            if shown != self.shown_rates[i] {
                self.shown_rates[i] = shown;
                rates = true;
            }
        }
        rates |= self.rates_moving;

        // Table tooltip: appears after a short hover; moves instantly between cells.
        let cell = match hot {
            Hit::Cell(r, c) if d.rows[r].secs > 0.0 => Some((r, c)),
            _ => None,
        };
        if cell != self.tip_cell {
            self.tip_cell = cell;
            self.tip_since = now;
        }
        let want = cell.is_some() && (self.tip_a > 0.5 || (now - self.tip_since).as_secs_f32() >= TIP_DELAY);
        if want && self.tip_shown != cell {
            self.tip_shown = cell;
            all = true;
        }
        ui_moving |= approach(&mut self.tip_a, if want { 1.0 } else { 0.0 }, dt, 0.04);
        self.waiting = self.tint_rx.is_some() || (cell.is_some() && !want);

        // Axis maximum: snap to a nice round number, glide towards it.
        let peak = v.pts[v.lead..].iter().map(|&(a, b)| a.max(b)).fold(0.0f32, f32::max) as f64;
        let (nice, label) = fmt::nice_ceil(peak, d.units);
        self.ymax_t = nice as f32;
        self.ymax_label = label;
        if self.ymax <= 0.0 {
            self.ymax = self.ymax_t;
        }
        // (Its step and "arrived" are relative: the axis can span anything from KB to GB.)
        self.chart_moving = approach_eps(&mut self.ymax, self.ymax_t, dt, 0.12, self.ymax_t * 0.002);
        self.chart_moving |= self.curve.gliding() || (self.motion && (now - self.grow_start).as_secs_f32() < 0.5);
        chart |= self.chart_moving;
        all |= ui_moving;
        self.ui_moving = ui_moving;
        self.fast = ui_moving || p < 1.0;
        // The chart keeps to its own frame rate, except to follow the mouse.
        let inspecting = std::mem::take(&mut self.moved) && hot == Hit::Chart;
        let due = (now - self.chart_drawn).as_secs_f32() > 0.9 / self.chart_fps;
        self.chart_stale = chart && !(all || inspecting || due);
        chart = inspecting || (chart && due);

        if self.vis > 0.0 || self.to == 1.0 {
            let mut rows = Vec::with_capacity(2);
            if all {
                rows.push(self.all_rows());
            } else {
                if rates {
                    rows.push(self.rows(RATES_STRIP));
                }
                if chart {
                    rows.push(self.rows(CHART_STRIP));
                }
            }
            if all || chart {
                self.chart_drawn = now;
            }
            for &r in &rows {
                self.render(g, th, d, hot, r);
            }
            self.present((self.vis * 255.0).round() as u8, &rows);
        }

        if self.to == 0.0 && p >= 1.0 {
            self.vis = 0.0;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.surf = None; // free the bitmap while hidden
            self.shown_pos = None;
            self.shown_alpha = None;
        }
    }

    fn render(&self, g: &Gfx, th: &Theme, d: &FlyData, hot: Hit, rows: (i32, i32)) {
        let Some(surf) = &self.surf else { return };
        let s = self.scale;
        let px1 = 1.0 / s; // one physical pixel, in DIPs
        let m = self.m;
        surf.draw_rows(g, rows, |c| {
            if !self.blur {
                // Soft, slightly offset drop shadow built from stacked translucent plates.
                let n = 16;
                for i in (1..=n).rev() {
                    let k = i as f32;
                    let t = 1.0 - k / (n as f32 + 1.0);
                    c.fill_rr(m - k * 0.9, m - k * 0.9 + 4.0, W + k * 1.8, H + k * 1.8, R + k, Color::rgba(0.0, 0.0, 0.0, th.shadow * 0.12 * t * t));
                }
                c.fill_rr(m, m, W, H, R, th.panel);
                c.stroke_rr(m + px1 / 2.0, m + px1 / 2.0, W - px1, H - px1, R, th.border, px1);
            }
            if self.blur && self.tint > 0.0 {
                c.fill_rect(0.0, 0.0, W, H, popup::tint(th).a(self.tint));
            }

            let x0 = m + P;
            let live_a = 1.0 - self.sel_t;
            let sel_a = self.sel_t;

            // Header: adapter, or the selected time span.
            if c.sees(m, Y_RATES - 2.0) {
                c.text_trim(d.title, font(14.0, SEMIBOLD), x0, m + Y_HEAD, CW - 40.0, 20.0, th.text);
                c.text_trim(d.sub, font(12.0, REGULAR), x0, m + Y_HEAD + 20.0, CW - 40.0, 16.0, th.text2.a(live_a));
                if let Some(sel) = &self.shown_sel {
                    c.text_trim(&span_label(sel), font(12.0, REGULAR), x0, m + Y_HEAD + 20.0, CW - 40.0, 16.0, th.dn.a(sel_a));
                }
                let (bx, by, bs) = (m + MORE.0, m + MORE.1, MORE.2);
                let more_fill = if self.press == Hit::More && hot == Hit::More { th.fill } else { th.fill_hover };
                c.fill_rr(bx, by, bs, bs, 4.0, more_fill.a(self.hov[N_RANGES]));
                for k in -1..=1 {
                    c.circle(bx + bs / 2.0 + k as f32 * 5.0, by + bs / 2.0, 1.35, th.text2);
                }
            }

            // Live speeds, crossfading to the selection's totals and peaks; each block is
            // centred in its half of the panel.
            if c.sees(m + RATES_STRIP.0, RATES_STRIP.1 - RATES_STRIP.0) {
                for (i, (label, down)) in [("Download", true), ("Upload", false)].into_iter().enumerate() {
                    let colx = x0 + i as f32 * (CW / 2.0);
                    let mid = colx + CW / 4.0;
                    let ry = m + Y_RATES;
                    let col = if down { th.dn } else { th.up };
                    let lx = mid - (15.0 + g.measure(label, font(12.0, REGULAR))) / 2.0;
                    c.arrow(lx + 4.0, ry + 8.0, 9.5, down, col, 1.6);
                    c.text(label, font(12.0, REGULAR), lx + 15.0, ry, 140.0, 16.0, Align::Left, th.text2);
                    if live_a > 0.01 {
                        let (num, unit) = fmt::rate(if down { d.dn } else { d.up }, d.units);
                        // Centred on a width that glides, so the number doesn't hop sideways
                        // when it gains or loses a digit.
                        big_number(c, g, &num, unit, mid - self.rate_w[i] / 2.0, ry + 16.0, th, live_a);
                    }
                    if let (Some(sel), true) = (&self.shown_sel, sel_a > 0.01) {
                        let (bytes, peak) = if down { (sel.t.dn, sel.t.peak_dn) } else { (sel.t.up, sel.t.peak_up) };
                        let (num, unit) = fmt::size_parts(bytes);
                        big_number(c, g, &num, &unit, mid - number_width(g, &num, &unit) / 2.0, ry + 16.0, th, sel_a);
                        let peak_txt = format!("Peak {}", fmt::rate_str(peak as f64, d.units));
                        c.text(&peak_txt, font(11.0, REGULAR), colx, ry + 50.0, CW / 2.0, 14.0, Align::Center, th.text2.a(sel_a));
                    }
                }
            }

            // Range selector with a sliding pill
            if c.sees(m + Y_SEG - 1.0, SEG_H + 2.0) {
                let sy = m + Y_SEG;
                let segw = CW / N_RANGES as f32;
                c.fill_rr(x0, sy, CW, SEG_H, 6.0, th.fill);
                for i in 0..N_RANGES {
                    let near = (1.0 - (self.pill - i as f32).abs()).clamp(0.0, 1.0);
                    c.fill_rr(x0 + i as f32 * segw + 2.0, sy + 2.0, segw - 4.0, SEG_H - 4.0, 4.0, th.fill_hover.a(self.hov[i] * (1.0 - near)));
                }
                let pxl = x0 + self.pill * segw + 2.0;
                c.fill_rr(pxl, sy + 2.0, segw - 4.0, SEG_H - 4.0, 4.0, th.pill);
                c.stroke_rr(pxl + px1 / 2.0, sy + 2.0 + px1 / 2.0, segw - 4.0 - px1, SEG_H - 4.0 - px1, 4.0, th.pill_border, px1);
                c.fill_rr(pxl + (segw - 4.0) / 2.0 - 7.0, sy + SEG_H - 6.0, 14.0, 2.5, 1.25, th.dn);
                for (i, label) in RANGES.iter().enumerate() {
                    let near = (1.0 - (self.pill - i as f32).abs()).clamp(0.0, 1.0);
                    let col = th.text2.lerp(th.text, near);
                    let f = font(12.0, if i == self.range { SEMIBOLD } else { REGULAR });
                    c.text(label, f, x0 + i as f32 * segw, sy - 1.0, segw, SEG_H, Align::Center, col);
                }
            }

            // Chart
            if c.sees(m + CHART_STRIP.0, CHART_STRIP.1 - CHART_STRIP.0) {
                self.chart(c, th, d, hot == Hit::Chart);
            }
            if !c.sees(m + Y_AXIS, H - Y_AXIS) {
                return;
            }
            let left = if self.range < N_RANGES - 1 { AXIS_LEFT[self.range] } else { d.month_label };
            c.text(left, font(11.0, REGULAR), x0, m + Y_AXIS, CW, 14.0, Align::Left, th.text3);
            c.text("Now", font(11.0, REGULAR), x0, m + Y_AXIS, CW, 14.0, Align::Right, th.text3);

            // Totals
            c.fill_rect(x0, m + Y_SEP, CW, px1, th.grid.a(1.4));
            c.text("Download", font(11.0, SEMIBOLD), m + DN_X, m + Y_THEAD, COL_W, 16.0, Align::Right, th.dn);
            c.text("Upload", font(11.0, SEMIBOLD), m + UP_X, m + Y_THEAD, COL_W, 16.0, Align::Right, th.up);
            let row = |i: usize, label: &str, a: &str, b: &str| {
                let y = m + Y_ROWS + i as f32 * ROW_H;
                c.text(label, font(12.5, REGULAR), x0, y, 140.0, ROW_H, Align::Left, th.text2);
                for (col, (txt, cx)) in [(a, DN_X), (b, UP_X)].into_iter().enumerate() {
                    let lit = self.tip_shown == Some((i, col)) && i < N_ROWS;
                    let tc = if lit { th.text.lerp(if col == 0 { th.dn } else { th.up }, self.tip_a * 0.6) } else { th.text };
                    c.text(txt, font(12.5, REGULAR), m + cx, y, COL_W, ROW_H, Align::Right, tc);
                }
            };
            for (i, r) in d.rows.iter().enumerate() {
                // Nothing measured isn't the same as nothing used.
                let size = |bytes| if r.secs > 0.0 { fmt::size(bytes) } else { "–".into() };
                row(i, r.label, &size(r.dn), &size(r.up));
            }
            let (pd, pu) = d.peaks[self.range];
            row(N_ROWS, PEAK_LABEL[self.range], &fmt::rate_str(pd as f64, d.units), &fmt::rate_str(pu as f64, d.units));

            self.tooltip(c, g, th, d);
        });
    }

    fn chart(&self, c: &Canvas, th: &Theme, d: &FlyData, hovering: bool) {
        let px1 = 1.0 / self.scale;
        let m = self.m;
        let (x0, y0, w, h) = (m + P, m + Y_CHART, CW, CHART_H);
        let bottom = y0 + h;
        c.fill_rect(x0, y0, w, px1, th.grid);
        c.fill_rect(x0, y0 + h / 2.0, w, px1, th.grid);
        c.fill_rect(x0, bottom - px1, w, px1, th.grid.a(1.6));

        let v = &self.curve;
        let series = &v.pts;
        let n = series.len();
        let show_readout = hovering && !self.dragging;
        c.text(&self.ymax_label, font(11.0, REGULAR), x0, y0 + 1.0, w, 14.0, Align::Right, th.text3.a(1.0 - self.hov[N_RANGES + 1]));
        if n < 2 {
            return;
        }

        // Selection band (behind the curves).
        if let Some((r, ta, tb)) = self.live_sel {
            if r == self.range {
                let half = self.step() / 2.0;
                let fa = ((ta - v.t0) / v.dt) as f32;
                let fb = ((tb - v.t0) / v.dt) as f32;
                let xa = (self.x_at(fa) - half).max(P) + m;
                let xb = (self.x_at(fb) + half).min(P + CW) + m;
                if xb > xa {
                    c.fill_rect(xa, y0, xb - xa, h, th.dn.a(0.13));
                    c.fill_rect(xa, y0, px1 * 1.5, h, th.dn.a(0.55));
                    c.fill_rect(xb - px1 * 1.5, y0, px1 * 1.5, h, th.dn.a(0.55));
                }
            }
        }

        let grow = if self.motion { ease_out_cubic(self.grow_start.elapsed().as_secs_f32() / 0.5) } else { 1.0 };
        let ymax = self.ymax.max(1.0);
        let yv = |x: f32, val: f32| {
            // Points on show stay inside the chart; one still arriving steers the curve's
            // last visible bit from wherever it is (see `Curve`).
            let v = if x > x0 + w + 0.5 { val / ymax } else { (val / ymax).clamp(0.0, 1.04) };
            bottom - v * (h - 2.0) * grow
        };
        let xs: Vec<f32> = (0..n).map(|i| self.x_at(i as f32) + m).collect();
        let pts = |up: bool| -> Vec<(f32, f32)> { xs.iter().zip(series.iter()).map(|(&x, &(a, b))| (x, yv(x, if up { b } else { a }))).collect() };
        let dn_pts = pts(false);
        let up_pts = pts(true);

        c.clip(x0, y0 - 2.0, w, h + 2.0);
        for (p, col, fill_a) in [(&up_pts, th.up, 0.20), (&dn_pts, th.dn, 0.30)] {
            if let Ok(area) = c.path(|s| smooth(s, p, Some(bottom))) {
                c.fill_geo_vgrad(&area, y0, bottom, col.a(fill_a), col.a(0.0));
            }
        }
        for (p, col, sw) in [(&up_pts, th.up, 1.4), (&dn_pts, th.dn, 1.7)] {
            if let Ok(line) = c.path(|s| smooth(s, p, None)) {
                c.stroke_geo(&line, col, sw);
            }
        }
        c.unclip();

        // Hover: crosshair, markers and a compact readout.
        let a = self.hov[N_RANGES + 1];
        if a < 0.02 || !show_readout {
            return;
        }
        let Some((mx, _)) = self.mouse else { return };
        let Some(i) = self.index_at(mx) else { return };
        let x = xs[i];
        c.line(x, y0, x, bottom, th.text3.a(0.6 * a), px1 * 1.5);
        for (yy, col) in [(up_pts[i].1, th.up), (dn_pts[i].1, th.dn)] {
            c.circle(x, yy, 4.0, th.panel.a(a));
            c.circle(x, yy, 2.75, col.a(a));
        }

        let (vd, vu) = series[i];
        let t_dn = fmt::rate_str(vd.max(0.0) as f64, d.units);
        let t_up = fmt::rate_str(vu.max(0.0) as f64, d.units);
        let when = point_label(self.range, v, i);
        let f = font(11.5, REGULAR);
        let (w1, w2, w3) = (c.g.measure(&t_dn, f), c.g.measure(&t_up, f), c.g.measure(&when, f));
        let bw = (10.0 + 6.0 + 5.0 + w1 + 12.0 + 6.0 + 5.0 + w2 + 12.0 + w3 + 10.0).min(w);
        let bh = 24.0;
        let bx = (x - bw / 2.0).clamp(x0, x0 + w - bw);
        let by = y0 + 4.0;
        c.fill_rr(bx, by, bw, bh, 5.0, th.panel.a(0.97 * a));
        c.stroke_rr(bx + px1 / 2.0, by + px1 / 2.0, bw - px1, bh - px1, 5.0, th.border.a(a * 1.5), px1);
        let mut cx = bx + 10.0;
        for (t, tw, col) in [(&t_dn, w1, th.dn), (&t_up, w2, th.up)] {
            c.circle(cx + 3.0, by + bh / 2.0, 3.0, col.a(a));
            cx += 11.0;
            c.text(t, f, cx, by, tw + 2.0, bh, Align::Left, th.text.a(a));
            cx += tw + 12.0;
        }
        c.text(&when, f, cx, by, w3 + 2.0, bh, Align::Left, th.text3.a(a));
    }

    /// Themed tooltip over a table value: its average speed over the row's period.
    fn tooltip(&self, c: &Canvas, g: &Gfx, th: &Theme, d: &FlyData) {
        let a = self.tip_a;
        let Some((row, col)) = self.tip_shown else { return };
        if a < 0.01 || row >= N_ROWS {
            return;
        }
        let r = &d.rows[row];
        let bytes = if col == 0 { r.dn } else { r.up };
        let secs = r.secs.max(1.0);
        let avg = fmt::rate_str(bytes as f64 / secs, d.units);
        let line2 = format!("over {}", fmt::duration(secs));
        let (fa, fb, f2) = (font(12.5, SEMIBOLD), font(12.5, REGULAR), font(11.5, REGULAR));
        let (wa, wb, w2) = (g.measure(&avg, fa), g.measure(" average", fb), g.measure(&line2, f2));
        let (pad_x, bh) = (10.0, 46.0);
        let bw = (wa + wb).max(w2) + pad_x * 2.0;
        let m = self.m;
        let cell_right = m + if col == 0 { DN_X } else { UP_X } + COL_W;
        let bx = (cell_right - bw + 6.0).min(m + W - 6.0 - bw);
        let cell_y = m + Y_ROWS + row as f32 * ROW_H;
        // Rise into place as it fades in.
        let by = cell_y - bh - 2.0 + (1.0 - a) * 4.0;
        let px1 = 1.0 / self.scale;
        for k in 1..=3 {
            let k = k as f32;
            c.fill_rr(bx - k, by - k + 2.0, bw + 2.0 * k, bh + 2.0 * k, 6.0 + k, Color::rgba(0.0, 0.0, 0.0, th.shadow * 0.10 * a / k));
        }
        c.fill_rr(bx, by, bw, bh, 6.0, th.panel.a(a));
        c.stroke_rr(bx + px1 / 2.0, by + px1 / 2.0, bw - px1, bh - px1, 6.0, th.border.a(1.5 * a), px1);
        let accent = if col == 0 { th.dn } else { th.up };
        c.text(&avg, fa, bx + pad_x, by + 6.0, wa + 2.0, 18.0, Align::Left, accent.a(a));
        c.text(" average", fb, bx + pad_x + wa, by + 6.0, wb + 2.0, 18.0, Align::Left, th.text.a(a));
        c.text(&line2, f2, bx + pad_x, by + 24.0, w2 + 2.0, 16.0, Align::Left, th.text2.a(a));
    }
}

/// Width of a `big_number` block.
fn number_width(g: &Gfx, num: &str, unit: &str) -> f32 {
    g.measure(num, display(28.0, SEMIBOLD)) + 5.0 + g.measure(unit, font(13.0, REGULAR))
}

/// A big number with a smaller unit, sharing a baseline.
#[allow(clippy::too_many_arguments)]
fn big_number(c: &Canvas, g: &Gfx, num: &str, unit: &str, x: f32, y: f32, th: &Theme, a: f32) {
    let nl = g.layout(num, display(28.0, SEMIBOLD), 200.0, 40.0, Align::Left, false);
    let nw = g.measure(num, display(28.0, SEMIBOLD));
    let ul = g.layout(unit, font(13.0, REGULAR), 80.0, 40.0, Align::Left, false);
    let dy = Gfx::baseline(&nl) - Gfx::baseline(&ul);
    c.draw_layout(&nl, x, y, th.text.a(a));
    c.draw_layout(&ul, x + nw + 5.0, y + dy, th.text2.a(a));
}

/// "2:02 pm – 2:31 pm · 29 min", or dates and times when the span crosses days (the
/// dates already say how long it is, and the line must fit beside the ⋯ button).
fn span_label(s: &SelStats) -> String {
    let (ta, tb) = (s.ta.max(0.0) as u64, s.tb.max(0.0) as u64);
    let dur = fmt::duration(s.tb - s.ta);
    if s.tb - s.ta < 120.0 {
        format!("{dur} up to {}", clock::time_str(tb))
    } else if clock::day_start(ta) == clock::day_start(tb.saturating_sub(1)) {
        format!("{} – {}  ·  {dur}", clock::time_str(ta), clock::time_str(tb))
    } else {
        format!("{} {} – {} {}", clock::date_str(ta), clock::time_str(ta), clock::date_str(tb), clock::time_str(tb))
    }
}

/// When a chart point is, for the hover readout.
fn point_label(range: usize, v: &Curve, i: usize) -> String {
    let t = (v.t0 + i as f64 * v.dt) as u64;
    // Whole minutes since the point's time began.
    let mins = (clock::now() as u64 / 60).saturating_sub(t / 60);
    match range {
        0 => {
            // the last point is still sliding in; the one before is "now"
            let s = (v.pts.len() - 1 - i).saturating_sub(1);
            if s == 0 {
                "now".into()
            } else {
                format!("{s} s ago")
            }
        }
        2 if mins * 60 < v.dt as u64 => "now".into(),
        1 | 2 if mins < 60 => format!("{mins} min ago"),
        1 | 2 => format!("{}h {:02}m ago", mins / 60, mins % 60),
        _ => format!("{} {}", clock::date_str(t), clock::time_str(t)),
    }
}

impl Drop for Flyout {
    fn drop(&mut self) {
        self.surf = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Monotone cubic (Fritsch–Carlson) curve through the points: smooth, but never
/// overshoots below zero or above a peak the way a Catmull-Rom spline would.
fn smooth(s: &ID2D1GeometrySink, p: &[(f32, f32)], area_base: Option<f32>) {
    let n = p.len();
    if n < 2 {
        return;
    }
    let mut d = vec![0f32; n - 1];
    for i in 0..n - 1 {
        let dx = p[i + 1].0 - p[i].0;
        d[i] = if dx.abs() < 1e-6 { 0.0 } else { (p[i + 1].1 - p[i].1) / dx };
    }
    let mut m = vec![0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
    }
    for i in 0..n - 1 {
        if d[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let h = a * a + b * b;
            if h > 9.0 {
                let t = 3.0 / h.sqrt();
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    unsafe {
        match area_base {
            Some(base) => {
                s.BeginFigure(pt(p[0].0, base), D2D1_FIGURE_BEGIN_FILLED);
                s.AddLine(pt(p[0].0, p[0].1));
            }
            None => s.BeginFigure(pt(p[0].0, p[0].1), D2D1_FIGURE_BEGIN_HOLLOW),
        }
        for i in 0..n - 1 {
            let dx = p[i + 1].0 - p[i].0;
            s.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(p[i].0 + dx / 3.0, p[i].1 + m[i] * dx / 3.0),
                point2: pt(p[i + 1].0 - dx / 3.0, p[i + 1].1 - m[i + 1] * dx / 3.0),
                point3: pt(p[i + 1].0, p[i + 1].1),
            });
        }
        match area_base {
            Some(base) => {
                s.AddLine(pt(p[n - 1].0, base));
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            None => s.EndFigure(D2D1_FIGURE_END_OPEN),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    /// An open panel at `scale` whose window stays hidden.
    fn panel(g: &Gfx, scale: f32, blur: bool) -> Flyout {
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(proc), lpszClassName: CLASS, ..Default::default() };
        unsafe { RegisterClassExW(&wc) };
        let mut f = Flyout::new(HINSTANCE::default(), 0, 60, blur, true).unwrap();
        let px = |v: f32| ((v + 2.0 * f.m) * scale).ceil() as i32;
        f.surf = Some(Surface::new(g, px(W), px(H), scale).unwrap());
        (f.scale, f.vis, f.to, f.tint, f.ymax) = (scale, 1.0, 1.0, 1.0, 5e6);
        f.grow_start = Instant::now() - Duration::from_secs(5);
        f
    }

    fn views(k: usize) -> [View; N_RANGES] {
        let pts: Vec<(f32, f32)> = (0..62).map(|i| (((i + k) * 7919 % 50) as f32 * 1e5, ((i + k) * 104729 % 50) as f32 * 1e5)).collect();
        std::array::from_fn(|_| View { pts: pts.clone(), t0: 1.78e9, dt: 1.0, lead: 0 })
    }

    fn data<'a>(rows: &'a [Row; N_ROWS], peaks: &'a [(f32, f32); N_RANGES], views: &'a [View; N_RANGES], dn: f64, phase: f32) -> FlyData<'a> {
        FlyData { title: "Wi-Fi", sub: "Adapter", dn, up: dn / 7.0, rows, peaks, views, month_label: "Tue 1 Dec", sel: None, phase, units: Units::Bytes }
    }

    /// Redrawing the strips must give the picture a full redraw gives.
    #[test]
    fn strips_match_a_full_redraw() {
        let g = Gfx::new().unwrap();
        let th = Theme { motion: true, ..crate::theme::load() };
        let rows = [Row { label: "Today", dn: 9_000_000_000, up: 440_000_000, secs: 9000.0 }; N_ROWS];
        let peaks = [(4e6, 1e6); N_RANGES];
        let (va, vb) = (views(0), views(3));
        for blur in [true, false] {
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0, 3.5] {
                let mut f = panel(&g, scale, blur);
                f.mouse = Some((150.0, 230.0)); // over the chart: crosshair and readout
                f.hov[N_RANGES + 1] = 1.0;
                let (old, new) = (data(&rows, &peaks, &va, 5.5e3, 0.2), data(&rows, &peaks, &vb, 123.4e6, 0.7));
                let pixels = |f: &Flyout| f.surf.as_ref().unwrap().pixels();

                f.rate_w = [120.0; 2];
                f.curve.scroll(&vb[0], new.phase);
                f.render(&g, &th, &new, Hit::Chart, f.all_rows());
                let want = pixels(&f);

                f.rate_w = [90.0; 2];
                f.curve.scroll(&va[0], old.phase);
                f.render(&g, &th, &old, Hit::Chart, f.all_rows());
                assert!(pixels(&f) != want);
                f.rate_w = [120.0; 2];
                f.curve.scroll(&vb[0], new.phase);
                f.render(&g, &th, &new, Hit::Chart, f.rows(RATES_STRIP));
                f.render(&g, &th, &new, Hit::Chart, f.rows(CHART_STRIP));
                // Curves are rasterised relative to the strip, so their edge pixels round a
                // little differently: by a shade of 255, a handful by a few more. Text that
                // moved, or anything missed or left over, is hundreds of clear differences.
                let worst = |a: u32, b: u32| (0..4).map(|k| (a >> (k * 8) & 255).abs_diff(b >> (k * 8) & 255)).max().unwrap();
                let diffs: Vec<u32> = pixels(&f).iter().zip(&want).map(|(&a, &b)| worst(a, b)).filter(|&d| d > 0).collect();
                let clear = diffs.iter().filter(|&&d| d > 2).count();
                assert!(clear <= 10 && diffs.iter().all(|&d| d <= 24), "scale {scale}, blur {blur}: {clear} pixels clearly differ");
            }
        }
    }

    /// Adding a point reshapes the curve next to it, which must happen out of sight.
    #[test]
    fn glides_start_and_end_without_a_jump() {
        let g = Gfx::new().unwrap();
        let th = Theme { motion: true, ..crate::theme::load() };
        let (rows, peaks, v) = ([Row::default(); N_ROWS], [(0.0, 0.0); N_RANGES], views(0));
        let d = data(&rows, &peaks, &v, 5.5e3, 0.5);
        let mut f = panel(&g, 1.5, true);
        f.range = 1;
        for end in 40..60 {
            let view = |from: usize, to: usize| View { pts: v[0].pts[from..to].to_vec(), t0: from as f64 * 60.0, dt: 60.0, lead: 1 };
            let (a, b) = (view(5, end), view(6, end + 1));
            let shot = |f: &mut Flyout| {
                f.render(&g, &th, &d, Hit::None, f.rows(CHART_STRIP));
                f.surf.as_ref().unwrap().pixels()
            };
            f.curve.clear();
            f.curve.follow(&a, 0.0);
            let before = shot(&mut f);
            f.curve.follow(&b, 0.0);
            let start = shot(&mut f);
            f.curve.follow(&b, 0.5999);
            assert!(f.curve.gliding());
            let nearly = shot(&mut f);
            f.curve.follow(&b, 0.1);
            assert!(!f.curve.gliding());
            let rest = shot(&mut f);
            // Not counting the last two columns, where the line's cut-off end was.
            let (w, edge) = (f.surf.as_ref().unwrap().w as usize, ((P + CW) * 1.5) as usize - 2);
            let differs = |a: u32, b: u32| (0..4).any(|k| (a >> (k * 8) & 255).abs_diff(b >> (k * 8) & 255) > 12);
            let clear = |a: &[u32], b: &[u32]| (0..a.len()).filter(|&i| i % w < edge && differs(a[i], b[i])).count();
            assert!(clear(&start, &nearly) > 500, "nothing moved");
            assert!(clear(&before, &start) <= 2, "{} pixels jump at the start, point {end}", clear(&before, &start));
            assert!(clear(&nearly, &rest) <= 2, "{} pixels jump at the end, point {end}", clear(&nearly, &rest));
        }
    }

    /// With nothing going on, a range that doesn't scroll must stop asking for frames.
    #[test]
    fn a_still_panel_draws_nothing() {
        let g = Gfx::new().unwrap();
        let th = Theme { motion: true, ..crate::theme::load() };
        let (rows, peaks, v) = ([Row::default(); N_ROWS], [(0.0, 0.0); N_RANGES], views(0));
        let d = data(&rows, &peaks, &v, 5.5e3, 0.5);
        let mut f = panel(&g, 1.0, true);
        f.dur = 0.0;
        let settle = |f: &mut Flyout| {
            for _ in 0..2000 {
                f.frame(0.01, &g, &th, &d);
            }
            f.fps()
        };
        assert_eq!(settle(&mut f), 60.0); // 1 min
        f.set_range(3);
        assert_eq!(f.fps(), FPS_UI);
        f.grow_start = Instant::now() - Duration::from_secs(5);
        assert_eq!(settle(&mut f), 0.0); // 7 days
        f.mouse_move(200, 230);
        assert_eq!(f.fps(), FPS_UI);
        assert_eq!(settle(&mut f), 0.0); // resting on the chart

        // A new point: the chart moves at its own rate, then rests again.
        let mut next = views(0);
        for fps in [30, 60, 120] {
            next[3].t0 += next[3].dt;
            next[3].pts.rotate_left(1);
            let d = data(&rows, &peaks, &next, 5.5e3, 0.5);
            f.set_chart_fps(fps);
            f.frame(0.01, &g, &th, &d);
            assert_eq!(f.fps(), fps as f32);
            for _ in 0..200 {
                f.frame(0.01, &g, &th, &d);
            }
            std::thread::sleep(Duration::from_millis(40)); // its last frame falls due
            f.frame(0.01, &g, &th, &d);
            assert_eq!(f.fps(), 0.0);
        }
        f.close();
        assert_eq!(f.fps(), FPS_UI);
    }

    /// With Windows' animations off, everything is where it belongs in the first frame, and
    /// even the 1-minute chart rests until the next second.
    #[test]
    fn nothing_moves_with_animations_off() {
        let g = Gfx::new().unwrap();
        let th = Theme { motion: false, ..crate::theme::load() };
        let (rows, peaks, v) = ([Row { label: "Today", dn: 9_000_000_000, up: 440_000_000, secs: 9000.0 }; N_ROWS], [(4e6, 1e6); N_RANGES], views(0));
        let mut f = panel(&g, 1.0, true);
        (f.vis, f.from, f.start, f.dur) = (0.0, 0.0, Instant::now(), 0.24);
        f.set_range(3);
        for range in [3, 0] {
            f.set_range(range);
            f.frame(0.01, &g, &th, &data(&rows, &peaks, &v, 5.5e3, 0.5));
            assert!(f.vis == 1.0 && f.pill == range as f32);
            std::thread::sleep(Duration::from_millis(40)); // the chart's last frame falls due
            f.frame(0.01, &g, &th, &data(&rows, &peaks, &v, 5.5e3, 0.5));
            let still = f.surf.as_ref().unwrap().pixels();
            assert_eq!(f.fps(), 0.0);
            f.invalidate();
            f.frame(0.01, &g, &th, &data(&rows, &peaks, &v, 5.5e3, 0.9));
            assert!(f.surf.as_ref().unwrap().pixels() == still);
        }
        f.close();
        f.frame(0.01, &g, &th, &data(&rows, &peaks, &v, 5.5e3, 0.5));
        assert!(!f.visible());
    }

    /// Not a check: prints what frames cost. `cargo test --release cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn frame_cost() {
        let g = Gfx::new().unwrap();
        let th = Theme { motion: true, ..crate::theme::load() };
        let (rows, peaks, v) = ([Row { label: "Today", dn: 9_000_000_000, up: 440_000_000, secs: 9000.0 }; N_ROWS], [(4e6, 1e6); N_RANGES], views(0));
        let d = data(&rows, &peaks, &v, 5.5e3, 0.5);
        let mut f = panel(&g, 1.5, true);
        f.rate_w = [90.0; 2];
        f.curve.scroll(&v[0], d.phase);
        for (name, r) in [("everything", f.all_rows()), ("chart strip", f.rows(CHART_STRIP)), ("speeds strip", f.rows(RATES_STRIP))] {
            let t = Instant::now();
            for _ in 0..400 {
                f.render(&g, &th, &d, Hit::None, r);
            }
            println!("{name:14}{:.3} ms", t.elapsed().as_secs_f64() * 1e3 / 400.0);
        }
    }
}
