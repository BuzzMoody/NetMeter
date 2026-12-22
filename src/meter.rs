//! The readout that lives inside the taskbar.
//!
//! It is a *child window of `Shell_TrayWnd`*, not a topmost popup hovering above it:
//!  * it is clipped, hidden and z-ordered together with the taskbar — full-screen apps
//!    cover it exactly like they cover the clock, and it can never steal their clicks;
//!  * it moves with auto-hide and survives taskbar animations for free.
//! The window is WS_EX_LAYERED so we can draw anti-aliased text with per-pixel alpha
//! directly over the taskbar's Mica/acrylic background.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::Graphics::Gdi::MapWindowPoints;

use crate::anim::{approach, approach_eps};
use crate::app::{push, Ev};
use crate::fmt::{self, Units};
use crate::gfx::{font, Align, Gfx, Surface, REGULAR};
use crate::theme::{Color, Theme};

pub const CLASS: PCWSTR = w!("NetMeter.Meter");
pub const WM_MOUSELEAVE: u32 = 0x02A3;

const FONT_SIZE: f32 = 12.0;
const PAD_L: f32 = 9.0;
const ARROW_W: f32 = 8.0;
const GAP: f32 = 6.0;
const UNIT_GAP: f32 = 3.5;
const PAD_R: f32 = 9.0;
const LINE_H: f32 = 16.0;

pub struct Meter {
    pub hwnd: HWND,
    pub taskbar: HWND,
    surf: Option<Surface>,
    pub scale: f32,
    w: i32,
    h: i32,
    x: f32,
    tx: f32,
    placed: bool,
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
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            push(Ev::MeterDown);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            push(Ev::MeterUp);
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
        Some(Meter {
            hwnd,
            taskbar: tb,
            surf: None,
            scale: 1.0,
            w: 0,
            h: 0,
            x: 0.0,
            tx: 0.0,
            placed: false,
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
        })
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
            let (num_w, unit_w) = if self.num_w == 0.0 || units != self.units || scale != self.scale {
                let f = font(FONT_SIZE, REGULAR);
                (
                    ["888", "88.8"].iter().map(|s| g.measure(s, f)).fold(0.0, f32::max),
                    fmt::unit_names(units).iter().map(|s| g.measure(s, f)).fold(0.0, f32::max),
                )
            } else {
                (self.num_w, self.unit_w)
            };
            let w_dip = PAD_L + ARROW_W + GAP + num_w + UNIT_GAP + unit_w + PAD_R;

            let mut tbr = RECT::default();
            let _ = GetWindowRect(self.taskbar, &mut tbr);
            let w = (w_dip * scale).ceil() as i32;
            let h = tbr.bottom - tbr.top;

            // Right edge hugs the left edge of the notification area (the ^ chevron).
            let right_screen = match find_taskbar() {
                Some((_, tray)) if !tray.is_invalid() => {
                    let mut tr = RECT::default();
                    let _ = GetWindowRect(tray, &mut tr);
                    if tr.right > tr.left { tr.left } else { tbr.right - (300.0 * scale) as i32 }
                }
                _ => tbr.right - (300.0 * scale) as i32,
            };
            let mut p = [POINT { x: right_screen - w - ((2.0 + offset) * scale).round() as i32, y: tbr.top }];
            MapWindowPoints(None, self.taskbar, &mut p);
            self.tx = p[0].x as f32;

            let resized = w != self.w || h != self.h || scale != self.scale || units != self.units;
            self.scale = scale;
            self.num_w = num_w;
            self.unit_w = unit_w;
            self.units = units;
            if resized || self.surf.is_none() {
                self.w = w;
                self.h = h;
                self.surf = Surface::new(g, w, h, scale).ok();
                self.key.clear();
            }
            if !self.placed {
                self.x = self.tx;
                self.placed = true;
                let _ = SetWindowPos(self.hwnd, HWND_TOP, self.x as i32, p[0].y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else if resized {
                let _ = SetWindowPos(self.hwnd, HWND_TOP, self.x.round() as i32, p[0].y, w, h, SWP_NOACTIVATE);
            } else if GetWindow(self.taskbar, GW_CHILD).map(|c| c != self.hwnd).unwrap_or(false) {
                // Explorer reshuffled its children: get back above the XAML island.
                let _ = SetWindowPos(self.hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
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
            || (self.x - self.tx).abs() > 0.01
    }

    pub fn frame(&mut self, dt: f32) {
        // 1 % in log space is below the 3-significant-digit display resolution.
        approach_eps(&mut self.dn, self.dn_t, dt, 0.075, 0.01);
        approach_eps(&mut self.up, self.up_t, dt, 0.075, 0.01);
        approach(&mut self.hover, self.hover_t, dt, 0.05);
        approach(&mut self.press, self.press_t, dt, 0.03);
        approach(&mut self.active, self.active_t, dt, 0.06);
        let old = self.x.round();
        // Glide alongside the tray when its icons change.
        if (self.x - self.tx).abs() > 40.0 * self.scale {
            self.x = self.tx;
        } else if !approach(&mut self.x, self.tx, dt, 0.06) {
            self.x = self.tx;
        }
        if self.x.round() != old {
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, self.x.round() as i32, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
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
        let (num_w, unit_w) = (self.num_w, self.unit_w);
        surf.draw(g, |c| {
            // Alpha 1/255 everywhere: invisible, but makes the whole box clickable
            // (fully transparent pixels of layered windows are click-through).
            c.fill_rect(0.0, 0.0, w, h, Color::rgba(0.0, 0.0, 0.0, 1.0 / 255.0));

            // Hover / pressed plate, same geometry as native taskbar buttons.
            let plate = th.tb_hover.lerp(th.tb_press, pr);
            c.fill_rr(2.0, 4.0, w - 4.0, h - 8.0, 4.0, plate.a(bg.max(pr)));

            let top = ((h - LINE_H * 2.0) / 2.0).round();
            let f = font(FONT_SIZE, REGULAR);
            let num_x = PAD_L + ARROW_W + GAP;
            let unit_x = num_x + num_w + UNIT_GAP;
            for (i, (n, u, col, a, down)) in [(&dn_n, dn_u, th.dn, a_dn, true), (&up_n, up_u, th.up, a_up, false)].into_iter().enumerate() {
                let y = top + i as f32 * LINE_H;
                let cy = y + LINE_H / 2.0;
                c.arrow(PAD_L + ARROW_W / 2.0, cy, 8.5, down, col.a(a), 1.35);
                c.text(n, f, num_x, y, num_w, LINE_H, Align::Right, th.text);
                c.text(u, f, unit_x, y, unit_w + 2.0, LINE_H, Align::Left, th.text2);
            }
        });
        surf.present(self.hwnd, None, 255);
    }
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
