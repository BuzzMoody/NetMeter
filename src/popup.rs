//! What the panel and the dialog cards have in common: where they open, and the blur
//! Windows puts behind them.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::theme::{Color, Theme};

/// Distance to the taskbar and the edges of the screen, in DIPs.
pub const GAP: f32 = 12.0;

/// Gives a window without a frame Windows' own rounded corners, border and shadow, and the
/// acrylic of the system's flyouts if `blur`. Its transparent pixels show that acrylic.
pub fn frame(hwnd: HWND, blur: bool) {
    let set = |what: DWMWINDOWATTRIBUTE, value: i32| unsafe {
        let _ = DwmSetWindowAttribute(hwnd, what, &value as *const _ as *const _, 4);
    };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
    }
    set(DWMWA_SYSTEMBACKDROP_TYPE, if blur { DWMSBT_TRANSIENTWINDOW.0 } else { DWMSBT_NONE.0 });
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
}

/// Tint of the acrylic, and the border and shadow.
pub fn set_dark(hwnd: HWND, dark: bool) {
    let v: BOOL = dark.into();
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const _ as *const _, 4);
    }
}

/// The taskbar's rectangle and its monitor's. Without a taskbar, the bottom edge of the
/// main screen takes its place.
pub fn surroundings(taskbar: HWND) -> (RECT, RECT) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST), &mut mi);
        let mon = mi.rcMonitor;
        let mut tb = RECT::default();
        if GetWindowRect(taskbar, &mut tb).is_err() {
            tb = RECT { top: mon.bottom, ..mon };
        }
        (tb, mon)
    }
}

/// Where a window of `size` goes: beside the taskbar and centred on `anchor`, `gap` away
/// from the taskbar and the edges of the screen. Also returns the direction the taskbar is
/// in, which the window slides out from.
pub fn place(anchor: RECT, tb: RECT, mon: RECT, gap: i32, (w, h): (i32, i32)) -> ((i32, i32), (i32, i32)) {
    // Never past the left or top edge, even on a screen that is too small.
    let within = |at: i32, low: i32, high: i32| at.min(high - gap).max(low + gap);
    if tb.bottom - tb.top > tb.right - tb.left {
        let y = within((anchor.top + anchor.bottom - h) / 2, mon.top, mon.bottom - h);
        return if tb.left + tb.right > mon.left + mon.right {
            ((tb.left - gap - w, y), (1, 0))
        } else {
            ((tb.right + gap, y), (-1, 0))
        };
    }
    let x = within((anchor.left + anchor.right - w) / 2, mon.left, mon.right - w);
    if tb.top > (mon.top + mon.bottom) / 2 {
        ((x, tb.top - gap - h), (0, 1))
    } else {
        ((x, tb.bottom + gap), (0, -1))
    }
}

/// Our own tint over the acrylic, at full strength. The acrylic's luminosity layer pulls
/// everything towards a fixed mid-tone, which lifts dark content to a flat grey; this
/// pushes it back towards the theme's base colour.
pub fn tint(th: &Theme) -> Color {
    if th.dark { Color::hex(0x1C1C1C).a(0.42) } else { Color::hex(0xF3F3F3).a(0.55) }
}

/// How much of that tint a backdrop of lightness `l` (L*, 0..1) needs: none over light
/// content (the acrylic already looks right there), rising smoothly to full over dark content.
pub fn tint_strength(l: f32) -> f32 {
    let t = ((0.62 - l) / 0.45).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    const TB: RECT = RECT { left: 0, top: 1032, right: 1920, bottom: 1080 };

    #[test]
    fn opens_from_the_meter_and_stays_on_screen() {
        let at = |left| RECT { left, right: left + 90, ..TB };
        // Centred on the meter, unless that reaches past an edge.
        assert_eq!(place(at(1000), TB, MON, 12, (360, 200)), ((865, 820), (0, 1)));
        assert_eq!(place(at(1800), TB, MON, 12, (360, 200)), ((1548, 820), (0, 1)));
        assert_eq!(place(at(0), TB, MON, 12, (360, 200)), ((12, 820), (0, 1)));
        // A taskbar at the top.
        let top = RECT { top: 0, bottom: 48, ..TB };
        assert_eq!(place(at(1000), top, MON, 12, (360, 200)), ((865, 60), (0, -1)));
        // A screen left of the main one.
        let left = RECT { left: -1920, right: 0, ..MON };
        assert_eq!(place(at(-200), RECT { left: -1920, right: 0, ..TB }, left, 12, (360, 200)), ((-372, 820), (0, 1)));
    }

    #[test]
    fn opens_beside_a_taskbar_at_the_side() {
        let left = RECT { left: 0, top: 0, right: 48, bottom: 1080 };
        let right = RECT { left: 1872, right: 1920, ..left };
        let at = |bar, top| RECT { top, bottom: top + 74, ..bar };
        assert_eq!(place(at(left, 500), left, MON, 12, (360, 200)), ((60, 437), (-1, 0)));
        assert_eq!(place(at(right, 500), right, MON, 12, (360, 200)), ((1500, 437), (1, 0)));
        // The meter is near the bottom, and the panel is taller than what's left below it.
        assert_eq!(place(at(left, 860), left, MON, 12, (360, 534)), ((60, 534), (-1, 0)));
        assert_eq!(place(at(left, 0), left, MON, 12, (360, 200)), ((60, 12), (-1, 0)));
        // Taller than the screen: the top stays reachable.
        assert_eq!(place(at(left, 860), left, MON, 12, (360, 1200)).0, (60, 12));
        // A screen left of the main one, with the taskbar on its right edge.
        let mon = RECT { left: -1920, right: 0, ..MON };
        let tb = RECT { left: -48, right: 0, ..left };
        assert_eq!(place(at(tb, 500), tb, mon, 12, (360, 200)), ((-420, 437), (1, 0)));
    }
}
