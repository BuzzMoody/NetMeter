//! Where the notification area really starts.
//!
//! When the taskbar moves between the side of the screen and its top or bottom, Explorer can
//! leave `TrayNotifyWnd` as long as it was before, until some tray icon changes. The meter
//! would then cover the ^ chevron. So after such a move, UI Automation is asked where the
//! icons are. That takes a few milliseconds and 1 MB of memory: too much to do every second.

use std::sync::Mutex;
use std::time::Duration;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The rectangle that was wrong, and where the icons start.
static WRONG: Mutex<Option<(RECT, i32)>> = Mutex::new(None);

/// When to look after a move. Explorer may still be busy the first time.
const LOOK: [Duration; 3] = [Duration::from_millis(150), Duration::from_millis(850), Duration::from_secs(2)];

/// The left edge of the notification area, or its top on a taskbar at the side.
pub fn edge(tray: RECT, side: bool) -> i32 {
    corrected(tray, side, *WRONG.lock().unwrap())
}

fn corrected(tray: RECT, side: bool, wrong: Option<(RECT, i32)>) -> i32 {
    match wrong {
        // Once Explorer changes the rectangle, it is right again.
        Some((rect, edge)) if rect == tray => edge,
        _ if side => tray.top,
        _ => tray.left,
    }
}

/// Call this when the taskbar has moved between a side and the top or bottom. Posts `done`
/// to `meter` if the rectangle turns out to be wrong.
pub fn check(taskbar: HWND, side: bool, meter: HWND, done: u32) {
    let (taskbar, meter) = (taskbar.0 as isize, meter.0 as isize);
    std::thread::spawn(move || unsafe {
        let (taskbar, meter) = (HWND(taskbar as *mut _), HWND(meter as *mut _));
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return;
        }
        for wait in LOOK {
            std::thread::sleep(wait);
            let mut rect = RECT::default();
            let tray = FindWindowExW(taskbar, None, w!("TrayNotifyWnd"), None).unwrap_or_default();
            let Ok(Some(first)) = first_icon(taskbar, side) else { continue };
            if GetWindowRect(tray, &mut rect).is_err() {
                continue;
            }
            let wrong = (first != if side { rect.top } else { rect.left }).then_some((rect, first));
            let old = std::mem::replace(&mut *WRONG.lock().unwrap(), wrong);
            if old != wrong {
                let _ = PostMessageW(meter, done, WPARAM(0), LPARAM(0));
            }
        }
        CoUninitialize();
    });
}

/// Where the first icon in the notification area starts.
unsafe fn first_icon(taskbar: HWND, side: bool) -> Result<Option<i32>> {
    let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    // The part of the taskbar with the icons. Starting here also keeps clear of the meter.
    let icons = FindWindowExW(taskbar, None, w!("Windows.UI.Composition.DesktopWindowContentBridge"), None)?;
    let id = |id: &str| uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id));
    let either = uia.CreateOrCondition(&id("SystemTrayIcon")?, &id("NotifyItemIcon")?)?;
    let found = uia.ElementFromHandle(icons)?.FindAll(TreeScope_Descendants, &either)?;
    let mut bar = RECT::default();
    GetWindowRect(taskbar, &mut bar)?;
    let count = found.Length()?;
    if count < 2 {
        // Explorer is still filling it: only "Show desktop" is there.
        return Ok(None);
    }
    let mut first = None;
    for i in 0..count {
        let r = found.GetElement(i)?.CurrentBoundingRectangle()?;
        let inside = r.right > r.left && r.bottom > r.top && r.left >= bar.left && r.right <= bar.right && r.top >= bar.top && r.bottom <= bar.bottom;
        let at = if side { r.top } else { r.left };
        if inside && first.map_or(true, |first| at < first) {
            first = Some(at);
        }
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_correction_ends_when_the_tray_changes() {
        let stale = RECT { left: 3486, top: 2088, right: 3840, bottom: 2160 };
        assert_eq!(corrected(stale, false, None), 3486);
        assert_eq!(corrected(stale, false, Some((stale, 3429))), 3429);
        assert_eq!(corrected(RECT { left: 3471, ..stale }, false, Some((stale, 3429))), 3471);
        assert_eq!(corrected(stale, true, None), 2088);
    }
}
