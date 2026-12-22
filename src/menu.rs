//! Native context menu. Win32 menus get Windows 11 rounded corners and animations
//! for free; dark mode needs uxtheme's (undocumented but stable since 1809)
//! SetPreferredAppMode / FlushMenuThemes, looked up by ordinal.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::fmt::Units;
use crate::net;
use crate::settings::{self, Settings, FPS};

pub enum Cmd {
    Iface(Option<u64>),
    Units(Units),
    Blur,
    Fps(u32),
    Autostart,
    NetSettings,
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
const ID_EXIT: usize = 400;

pub fn set_menu_theme(dark: bool) {
    unsafe {
        let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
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

/// Shows the menu at (x, y) screen px. `above`: grow upwards from the point.
/// `transparency`: Windows transparency effects are on (otherwise the blur item is greyed).
/// `hz`: the display's refresh rate.
#[allow(clippy::too_many_arguments)]
pub fn show(owner: HWND, x: i32, y: i32, above: bool, right: bool, cfg: &Settings, dark: bool, transparency: bool, hz: u32) -> Option<Cmd> {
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

        let _ = AppendMenuW(root, MF_POPUP, sub_if.0 as usize, w!("Network adapter"));
        let _ = AppendMenuW(root, MF_POPUP, sub_units.0 as usize, w!("Units"));
        let _ = AppendMenuW(root, MF_POPUP, sub_fps.0 as usize, w!("Chart frame rate"));
        item(root, ID_BLUR, "Blurred background", cfg.blur && transparency);
        if !transparency {
            let _ = EnableMenuItem(root, ID_BLUR as u32, MF_BYCOMMAND | MF_GRAYED);
        }
        let _ = AppendMenuW(root, MF_SEPARATOR, 0, None);
        item(root, ID_AUTOSTART, "Start with Windows", settings::autostart_enabled());
        item(root, ID_NETSET, "Network settings", false);
        let _ = AppendMenuW(root, MF_SEPARATOR, 0, None);
        item(root, ID_EXIT, "Exit NetMeter", false);

        // Required so the menu dismisses when clicking elsewhere (KB135788).
        let _ = SetForegroundWindow(owner);
        let mut flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY;
        flags |= if above { TPM_BOTTOMALIGN } else { TPM_TOPALIGN };
        flags |= if right { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
        let id = TrackPopupMenuEx(root, flags.0, x, y, owner, None).0 as usize;
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(root); // destroys submenus too

        match id {
            ID_AUTO => Some(Cmd::Iface(None)),
            ID_BYTES => Some(Cmd::Units(Units::Bytes)),
            ID_BITS => Some(Cmd::Units(Units::Bits)),
            ID_BLUR => Some(Cmd::Blur),
            ID_FPS_DISPLAY => Some(Cmd::Fps(0)),
            i if i >= ID_FPS0 && i < ID_FPS0 + FPS.len() => Some(Cmd::Fps(FPS[i - ID_FPS0])),
            ID_AUTOSTART => Some(Cmd::Autostart),
            ID_NETSET => Some(Cmd::NetSettings),
            ID_EXIT => Some(Cmd::Exit),
            i if i >= ID_IFACE0 && i < ID_IFACE0 + ifaces.len() => Some(Cmd::Iface(Some(ifaces[i - ID_IFACE0].luid))),
            _ => None,
        }
    }
}
