//! The entry in Settings › Apps › Installed apps, and the uninstall it starts.
//!
//! There is no installer: the app lists itself, and removes itself with `--uninstall`.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows::core::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::settings::{self, set_string, Settings};
use crate::shortcut;

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NetMeter");

/// Lists this exe as installed, at its current place and version.
pub fn refresh() {
    let Ok(exe) = std::env::current_exe() else { return };
    let path = exe.display().to_string();
    set_string(KEY, w!("DisplayName"), "NetMeter");
    set_string(KEY, w!("DisplayVersion"), env!("CARGO_PKG_VERSION"));
    set_string(KEY, w!("Publisher"), "BuzzMoody");
    set_string(KEY, w!("DisplayIcon"), &path);
    set_string(KEY, w!("URLInfoAbout"), "https://github.com/BuzzMoody/NetMeter");
    set_string(KEY, w!("UninstallString"), &format!("\"{path}\" --uninstall"));
    set_string(KEY, w!("QuietUninstallString"), &format!("\"{path}\" --uninstall --quiet"));
    set_number(w!("NoModify"), 1);
    set_number(w!("NoRepair"), 1);
    set_number(w!("EstimatedSize"), std::fs::metadata(&exe).map_or(0, |m| m.len().div_ceil(1024) as u32));
}

fn set_number(name: PCWSTR, value: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&value as *const u32 as *const _), 4);
    }
}

/// Removes everything NetMeter added, then the exe itself. `quiet` asks nothing and
/// keeps the history and settings. `close` ends a running instance; false if it can't.
pub fn uninstall(quiet: bool, close: impl Fn() -> bool) {
    let mut keep = true;
    if !quiet {
        let answer = ask(
            w!("NetMeter will be removed from this PC.\n\nKeep your usage history and settings, in case you use it again?"),
            MB_YESNOCANCEL | MB_ICONQUESTION,
        );
        match answer {
            IDYES => {}
            IDNO => keep = false,
            _ => return,
        }
    }
    if !close() {
        if !quiet {
            ask(w!("NetMeter is still running. Close it, then try again."), MB_OK | MB_ICONWARNING);
        }
        return;
    }
    settings::forget_autostart();
    let _ = shortcut::remove();
    if keep {
        // A later install should add the shortcut again.
        let mut cfg = Settings::load();
        cfg.start_menu = false;
        cfg.save();
    } else {
        let _ = std::fs::remove_dir_all(settings::data_dir());
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, KEY);
    }
    if let Ok(exe) = std::env::current_exe() {
        delete_after_exit(&exe);
    }
}

fn ask(text: PCWSTR, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(None, text, w!("Uninstall NetMeter"), style | MB_SETFOREGROUND) }
}

/// A running exe can't delete itself, so a hidden command prompt retries until it can.
/// It also removes the exe's folder if that is NetMeter's own and now empty.
fn delete_after_exit(exe: &Path) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir = exe.parent().filter(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("NetMeter")));
    // Everything after the first `if` depends on it, so the loop does nothing once the exe is gone.
    let script = format!(
        "for /l %i in (1,1,20) do @if exist \"%NETMETER_EXE%\" del /f /q \"%NETMETER_EXE%\"{} & if exist \"%NETMETER_EXE%\" ping -n 2 127.0.0.1 >nul",
        if dir.is_some() { " & rmdir \"%NETMETER_DIR%\"" } else { "" }
    );
    // The paths go through variables so that no character in them is read as a command.
    let _ = Command::new("cmd.exe")
        .raw_arg(format!("/d /s /c \"{script}\""))
        .env("NETMETER_EXE", exe)
        .env("NETMETER_DIR", dir.unwrap_or(exe))
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_the_exe_and_its_empty_folder() {
        let base = std::env::temp_dir().join(format!("netmeter & 100% {}", std::process::id()));
        let dir = base.join("NetMeter");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("NetMeter.exe");
        std::fs::write(&exe, "x").unwrap();
        delete_after_exit(&exe);
        for _ in 0..100 {
            if !dir.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!dir.exists());
        std::fs::remove_dir(&base).unwrap();
    }
}
