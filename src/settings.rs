//! Settings (a tiny key=value file) and "Start with Windows" (HKCU Run key).

use std::fs;
use std::path::PathBuf;

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::*;

use crate::disk;
use crate::fmt::Units;
use crate::theme::read_binary;

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("NetMeter");
/// Where Task Manager and Settings › Apps › Startup record that an entry is switched off.
const APPROVED_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");

#[derive(Clone, Debug)]
pub struct Settings {
    pub units: Units,
    /// `None` = automatic.
    pub iface: Option<u64>,
    /// Chart range last used in the flyout.
    pub range: usize,
    /// Extra gap (DIPs) between the meter and the notification area.
    pub offset: f32,
    /// Acrylic (blurred) flyout background, when Windows transparency effects are on.
    pub blur: bool,
    /// How often the flyout's chart is drawn while it moves, in frames per second;
    /// 0 = as often as the display refreshes.
    pub fps: u32,
    /// The Start menu shortcut has been added once. If it's gone since, the user removed it.
    pub start_menu: bool,
    /// Install new versions without asking.
    pub auto_update: bool,
    /// A version that didn't start here, so it isn't installed again. Empty if none.
    pub skip: String,
}

/// The choices for `Settings::fps`, besides 0.
pub const FPS: [u32; 3] = [30, 60, 120];

impl Default for Settings {
    fn default() -> Self {
        Self { units: Units::Bytes, iface: None, range: 0, offset: 0.0, blur: true, fps: 60, start_menu: false, auto_update: true, skip: String::new() }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("NetMeter");
    let _ = fs::create_dir_all(&dir);
    dir
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        let Ok(text) = fs::read_to_string(data_dir().join("settings.ini")) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match (k.trim(), v.trim()) {
                ("units", "bits") => s.units = Units::Bits,
                ("units", _) => s.units = Units::Bytes,
                ("interface", "auto") => s.iface = None,
                ("interface", v) => s.iface = v.parse().ok(),
                ("range", v) => s.range = v.parse().unwrap_or(0).min(4),
                ("offset", v) => s.offset = v.parse().unwrap_or(0.0f32).clamp(0.0, 10_000.0),
                ("blur", v) => s.blur = v != "off",
                ("fps", "display") => s.fps = 0,
                ("fps", v) => s.fps = v.parse().ok().filter(|f| FPS.contains(f)).unwrap_or(s.fps),
                ("startmenu", v) => s.start_menu = v == "added",
                ("updates", v) => s.auto_update = v != "off",
                ("skip", v) => s.skip = v.into(),
                _ => {}
            }
        }
        s
    }

    /// Saves in the background: see `disk`.
    pub fn save(&self) {
        let text = format!(
            "units={}\ninterface={}\nrange={}\noffset={}\nblur={}\nfps={}\nupdates={}\n{}{}",
            if self.units == Units::Bits { "bits" } else { "bytes" },
            self.iface.map(|l| l.to_string()).unwrap_or_else(|| "auto".into()),
            self.range,
            self.offset,
            if self.blur { "on" } else { "off" },
            if self.fps == 0 { "display".into() } else { self.fps.to_string() },
            if self.auto_update { "on" } else { "off" },
            if self.start_menu { "startmenu=added\n" } else { "" },
            if self.skip.is_empty() { String::new() } else { format!("skip={}\n", self.skip) }
        );
        disk::save(data_dir().join("settings.ini"), text.into_bytes());
    }
}

fn registered() -> bool {
    let mut size = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok() }
}

/// The first byte of a StartupApproved entry is odd when the user switched it off;
/// no entry means it was never touched.
fn approved(entry: Option<&[u8]>) -> bool {
    entry.and_then(|e| e.first()).map_or(true, |b| b & 1 == 0)
}

/// Whether Windows will really start us: registered, and not switched off in Task Manager.
pub fn autostart_enabled() -> bool {
    registered() && approved(read_binary(APPROVED_KEY, RUN_VALUE).as_deref())
}

pub fn set_autostart(on: bool) {
    if on && !approved(read_binary(APPROVED_KEY, RUN_VALUE).as_deref()) {
        // Ticked by the user in our menu: lift the "off" they set in Task Manager.
        unsafe {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, RUN_VALUE);
        }
    }
    register(on);
}

fn register(on: bool) {
    if on {
        let Ok(exe) = std::env::current_exe() else { return };
        set_string(RUN_KEY, RUN_VALUE, &format!("\"{}\"", exe.display()));
    } else {
        unsafe {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
        }
    }
}

/// Removes the startup entry and what Windows recorded about it.
pub fn forget_autostart() {
    register(false);
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, RUN_VALUE);
    }
}

pub fn set_string(key: PCWSTR, name: PCWSTR, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(wide.as_ptr() as *const _), (wide.len() * 2) as u32);
    }
}

/// If the startup entry points at an old location (e.g. after reinstalling), fix it.
/// Leaves it switched off if the user did that in Task Manager.
pub fn refresh_autostart_path() {
    if registered() {
        register(true);
    }
}

#[cfg(test)]
mod tests {
    use super::approved;

    #[test]
    fn respects_task_manager() {
        assert!(approved(None));
        assert!(approved(Some(&[2, 0, 0, 0])));
        assert!(approved(Some(&[6, 0, 0, 0])));
        assert!(!approved(Some(&[3, 0, 0, 0])));
        assert!(!approved(Some(&[7, 0, 0, 0])));
    }
}

