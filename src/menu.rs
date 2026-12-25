//! Native context menu. Win32 menus get Windows 11 rounded corners and animations
//! for free; dark mode needs uxtheme's (undocumented but stable since 1809)
//! SetPreferredAppMode / FlushMenuThemes, looked up by ordinal.
//!
//! The first row shows the version, greyed, and opens the project page. Windows ignores
//! clicks on greyed items, and an owner-drawn row would lose the native look, so a
//! message filter picks up the click while the menu is open.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{DeleteObject, GetMonitorInfoW, MonitorFromRect, HBITMAP, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::fmt::Units;
use crate::gfx::{font, Align, Gfx, Surface, REGULAR};
use crate::net;
use crate::settings::{self, Settings, FPS};
use crate::theme::{Color, Theme};

pub enum Cmd {
    Iface(Option<u64>),
    Units(Units),
    Blur,
    Fps(u32),
    Autostart,
    AutoUpdate,
    /// Look for an update, or restart into the one that is ready.
    Update,
    NetSettings,
    Repo,
    Exit,
}

const ID_AUTO: usize = 100;
const ID_IFACE0: usize = 101;
const ID_BYTES: usize = 200;
const ID_BITS: usize = 201;
const ID_BLUR: usize = 202;
const ID_FPS_DISPLAY: usize = 210;
const ID_FPS0: usize = 211;
const ID_AUTOSTART: usize = 300;
const ID_NETSET: usize = 301;
const ID_UPDATE: usize = 302;
const ID_AUTOUPDATE: usize = 303;
const ID_EXIT: usize = 400;
const ID_ABOUT: usize = 500;

thread_local! {
    /// The open menu, for `filter`.
    static ROOT: Cell<HMENU> = Cell::default();
    /// The version row was chosen.
    static ABOUT: Cell<bool> = const { Cell::new(false) };
    /// Why "Blurred background" is greyed, while the menu is open and it is.
    static HINT: RefCell<Option<Hint>> = const { RefCell::new(None) };
}

const HINT_TEXT: &str = "Transparency effects are turned off in Windows settings";

/// A tooltip for a greyed row. Menus have none of their own.
pub struct Hint {
    hwnd: HWND,
    surf: Surface,
    scale: f32,
    /// When its row was reached.
    since: Option<Instant>,
    shown: bool,
}

impl Hint {
    pub fn new(g: &Gfx, th: &Theme, owner: HWND) -> Option<Hint> {
        let scale = unsafe { GetDpiForWindow(owner) }.max(96) as f32 / 96.0;
        let f = font(12.0, REGULAR);
        let (w, h) = (g.measure(HINT_TEXT, f) + 18.0, 30.0);
        let surf = Surface::new(g, (w * scale).ceil() as i32, (h * scale).ceil() as i32, scale).ok()?;
        surf.draw(g, |c| {
            let line = 1.0 / scale;
            c.fill_rr(0.0, 0.0, w, h, 4.0, th.panel);
            c.stroke_rr(line / 2.0, line / 2.0, w - line, h - line, 4.0, th.border, line);
            c.text(HINT_TEXT, f, 0.0, 0.0, w, h, Align::Center, th.text);
        });
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = unsafe { CreateWindowExW(ex, w!("Static"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None) }.ok()?;
        Some(Hint { hwnd, surf, scale, since: None, shown: false })
    }

    /// Shows it beside its row once that has been selected for a moment.
    unsafe fn tick(&mut self, root: HMENU) {
        let on = GetMenuState(root, ID_BLUR as u32, MF_BYCOMMAND) & MF_HILITE.0 != 0;
        self.since = on.then(|| self.since.unwrap_or_else(Instant::now));
        let show = self.since.is_some_and(|t| t.elapsed() >= Duration::from_millis(400));
        if show == self.shown {
            return;
        }
        self.shown = show;
        if !show {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            return;
        }
        let row = (0..GetMenuItemCount(root)).find(|&i| GetMenuItemID(root, i) == ID_BLUR as u32).unwrap_or(0);
        let mut r = RECT::default();
        let _ = GetMenuItemRect(None, root, row as u32, &mut r);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi);
        let pos = beside(r, mi.rcMonitor, (12.0 * self.scale) as i32, (self.surf.w, self.surf.h));
        self.surf.present(self.hwnd, Some(pos), 255);
        let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

impl Drop for Hint {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Right of the menu, or left of it where the screen ends.
fn beside(row: RECT, mon: RECT, gap: i32, (w, h): (i32, i32)) -> POINT {
    let right = row.right + gap;
    let x = if right + w <= mon.right { right } else { row.left - gap - w };
    POINT { x, y: (row.top + row.bottom - h) / 2 }
}

/// Call this often while the menu is open.
pub fn tick() {
    HINT.with(|h| {
        if let Some(hint) = h.borrow_mut().as_mut() {
            unsafe { hint.tick(ROOT.get()) };
        }
    });
}

pub fn set_menu_theme(dark: bool) {
    unsafe {
        let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        // 135: SetPreferredAppMode(mode) — 2 = ForceDark, 3 = ForceLight
        // 136: FlushMenuThemes()
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

fn item(m: HMENU, id: usize, text: &str, checked: bool) {
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let _ = AppendMenuW(m, flags, id, &HSTRING::from(text));
    }
}

/// The GitHub mark in the greyed text's colour, sized for the menu `owner` opens.
pub fn github_icon(g: &Gfx, th: &Theme, owner: HWND) -> Option<HBITMAP> {
    let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(owner).max(96)) };
    let surf = Surface::new(g, px, px, 1.0).ok()?;
    // Windows fades the icons of greyed items, so start stronger than the text.
    let ink = Color { a: 0.85, ..th.text3 };
    surf.draw(g, |c| c.github(0.0, 0.0, px as f32, ink));
    Some(surf.into_bitmap())
}

/// Whether the pointer is on the version row, and not on a submenu covering it.
unsafe fn on_about(root: HMENU, p: POINT) -> bool {
    const MN_GETHMENU: u32 = 0x01E1;
    let menu = SendMessageW(WindowFromPoint(p), MN_GETHMENU, None, None);
    menu.0 == root.0 as isize && MenuItemFromPoint(None, root, p) == 0
}

/// Sees every message while the menu is open. Returning 1 keeps it from the menu.
unsafe extern "system" fn filter(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == MSGF_MENU as i32 {
        let msg = &*(lp.0 as *const MSG);
        let root = ROOT.get();
        let chosen = match msg.message {
            WM_LBUTTONUP | WM_RBUTTONUP => on_about(root, msg.pt),
            WM_KEYDOWN if msg.wParam.0 == VK_RETURN.0 as usize => GetMenuState(root, ID_ABOUT as u32, MF_BYCOMMAND) & MF_HILITE.0 != 0,
            _ => false,
        };
        if chosen {
            ABOUT.set(true);
            let _ = EndMenu();
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Shows the menu at (x, y) screen px. `above`: grow upwards from the point.
/// `transparency`: Windows transparency effects are on (otherwise the blur item is greyed).
/// `hz`: the display's refresh rate. `icon`: from `github_icon`; deleted here.
/// `hint`: says why the blur item is greyed.
/// `update`: the version that is ready to restart into; the outer `None` hides updates.
#[allow(clippy::too_many_arguments)]
pub fn show(owner: HWND, x: i32, y: i32, above: bool, right: bool, cfg: &Settings, dark: bool, transparency: bool, hz: u32, icon: Option<HBITMAP>, hint: Option<Hint>, update: Option<Option<&str>>) -> Option<Cmd> {
    set_menu_theme(dark);
    let ifaces = net::selectable();
    unsafe {
        let root = CreatePopupMenu().ok()?;
        let sub_if = CreatePopupMenu().ok()?;
        let sub_units = CreatePopupMenu().ok()?;
        let sub_fps = CreatePopupMenu().ok()?;

        item(sub_if, ID_AUTO, "Automatic", cfg.iface.is_none());
        let _ = AppendMenuW(sub_if, MF_SEPARATOR, 0, None);
        for (i, f) in ifaces.iter().enumerate().take(32) {
            item(sub_if, ID_IFACE0 + i, &f.name, cfg.iface == Some(f.luid));
        }
        item(sub_units, ID_BYTES, "Bytes  (KB/s, MB/s)", cfg.units == Units::Bytes);
        item(sub_units, ID_BITS, "Bits  (Kbps, Mbps)", cfg.units == Units::Bits);
        for (i, f) in FPS.iter().enumerate() {
            item(sub_fps, ID_FPS0 + i, &format!("{f} fps"), cfg.fps == *f);
        }
        item(sub_fps, ID_FPS_DISPLAY, &format!("Match display  ({hz} Hz)"), cfg.fps == 0);

        item(root, ID_ABOUT, concat!("NetMeter ", env!("CARGO_PKG_VERSION")), false);
        let _ = EnableMenuItem(root, ID_ABOUT as u32, MF_BYCOMMAND | MF_GRAYED);
        if let Some(icon) = icon {
            // Icon and check marks share one column, so the other rows stay where they were.
            let style = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_STYLE, dwStyle: MNS_CHECKORBMP, ..Default::default() };
            let _ = SetMenuInfo(root, &style);
            let info = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_BITMAP, hbmpItem: icon, ..Default::default() };
            let _ = SetMenuItemInfoW(root, ID_ABOUT as u32, false, &info);
        }
        let _ = AppendMenuW(root, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(root, MF_POPUP, sub_if.0 as usize, w!("Network adapter"));
        let _ = AppendMenuW(root, MF_POPUP, sub_units.0 as usize, w!("Units"));
        let _ = AppendMenuW(root, MF_POPUP, sub_fps.0 as usize, w!("Chart frame rate"));
        item(root, ID_BLUR, "Blurred background", cfg.blur && transparency);
        if !transparency {
            let _ = EnableMenuItem(root, ID_BLUR as u32, MF_BYCOMMAND | MF_GRAYED);
        }
        let _ = AppendMenuW(root, MF_SEPARATOR, 0, None);
        item(root, ID_AUTOSTART, "Start with Windows", settings::autostart_enabled());
        if let Some(ready) = update {
            let sub = CreatePopupMenu().ok()?;
            let text = ready.map_or("Check for updates".into(), |v| format!("Restart to use {v}"));
            item(sub, ID_UPDATE, &text, false);
            item(sub, ID_AUTOUPDATE, "Update automatically", cfg.auto_update);
            let _ = AppendMenuW(root, MF_POPUP, sub.0 as usize, w!("Updates"));
        }
        item(root, ID_NETSET, "Network settings", false);
        let _ = AppendMenuW(root, MF_SEPARATOR, 0, None);
        item(root, ID_EXIT, "Exit NetMeter", false);

        // Required so the menu dismisses when clicking elsewhere (KB135788).
        let _ = SetForegroundWindow(owner);
        let mut flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY;
        flags |= if above { TPM_BOTTOMALIGN } else { TPM_TOPALIGN };
        flags |= if right { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
        ROOT.set(root);
        HINT.set(hint.filter(|_| !transparency));
        ABOUT.set(false);
        let hook = SetWindowsHookExW(WH_MSGFILTER, Some(filter), None, GetCurrentThreadId());
        let id = TrackPopupMenuEx(root, flags.0, x, y, owner, None).0 as usize;
        if let Ok(hook) = hook {
            let _ = UnhookWindowsHookEx(hook);
        }
        HINT.set(None);
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(root); // destroys submenus too
        if let Some(icon) = icon {
            let _ = DeleteObject(icon);
        }
        if ABOUT.get() {
            return Some(Cmd::Repo);
        }

        match id {
            ID_AUTO => Some(Cmd::Iface(None)),
            ID_BYTES => Some(Cmd::Units(Units::Bytes)),
            ID_BITS => Some(Cmd::Units(Units::Bits)),
            ID_BLUR => Some(Cmd::Blur),
            ID_FPS_DISPLAY => Some(Cmd::Fps(0)),
            i if i >= ID_FPS0 && i < ID_FPS0 + FPS.len() => Some(Cmd::Fps(FPS[i - ID_FPS0])),
            ID_AUTOSTART => Some(Cmd::Autostart),
            ID_UPDATE => Some(Cmd::Update),
            ID_AUTOUPDATE => Some(Cmd::AutoUpdate),
            ID_NETSET => Some(Cmd::NetSettings),
            ID_EXIT => Some(Cmd::Exit),
            i if i >= ID_IFACE0 && i < ID_IFACE0 + ifaces.len() => Some(Cmd::Iface(Some(ifaces[i - ID_IFACE0].luid))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_stays_on_screen() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let row = |left| RECT { left, top: 500, right: left + 200, bottom: 530 };
        assert_eq!(beside(row(300), mon, 12, (240, 30)), POINT { x: 512, y: 500 });
        assert_eq!(beside(row(1700), mon, 12, (240, 30)), POINT { x: 1448, y: 500 });
    }
}
