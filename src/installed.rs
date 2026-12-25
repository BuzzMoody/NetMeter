//! Installing, the entry in Settings › Apps › Installed apps, and the uninstall it starts.
//!
//! There is no separate installer: opened from anywhere else, the exe copies itself to the
//! user's programs folder and carries on from there, which needs no administrator rights.
//! It lists itself, and removes itself with `--uninstall`.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};

use crate::dialog::{self, Button, Glyph};
use crate::disk;
use crate::settings::{self, set_string, Settings};
use crate::shortcut;
use crate::update::number;

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NetMeter");
/// The project page.
pub const REPO: &str = "https://github.com/BuzzMoody/NetMeter";

/// Where the installed exe lives. The data folder is next to it in AppData\Local.
fn home() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs\\NetMeter\\NetMeter.exe"))
}

/// Whether this is the installed exe.
pub fn at_home() -> bool {
    let same = || Some(home()?.canonicalize().ok()? == std::env::current_exe().ok()?.canonicalize().ok()?);
    same().unwrap_or(false)
}

/// One of Windows' own folders, as `read` reports it. Windows' programs are started from there
/// by full path: a bare name is looked for next to this exe first, and in a download folder
/// that can be anyone's file.
fn windows_folder(read: unsafe fn(Option<&mut [u16]>) -> u32) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let len = unsafe { read(Some(&mut buf)) } as usize;
    // 0 is a failure. A path that doesn't fit gives the size it needs.
    (1..buf.len()).contains(&len).then(|| OsString::from_wide(&buf[..len]).into())
}

/// Installs this exe and starts the installed one, unless this is it. An older version is
/// replaced, a newer one kept. `close` ends a running instance; false if it can't.
/// Returns whether this process is done.
pub fn install(close: impl Fn() -> bool) -> bool {
    // Development builds and `--no-install` run from where they are.
    if cfg!(debug_assertions) || std::env::args().any(|a| a == "--no-install") || at_home() {
        return false;
    }
    let Some(home) = home() else { return false };
    if !home.exists() || number(&listed_version()) < number(env!("CARGO_PKG_VERSION")) {
        while !close() {
            if !try_again() {
                return true;
            }
        }
        if let Err(e) = copy_to(&home) {
            // Still useful from here.
            crate::app::log(&format!("installing failed: {e}"));
            return false;
        }
    }
    // Through Explorer, so that it doesn't close along with whatever started this one.
    let Some(windows) = windows_folder(GetSystemWindowsDirectoryW) else { return false };
    Command::new(windows.join("explorer.exe")).raw_arg(format!("\"{}\"", home.display())).spawn().is_ok()
}

fn copy_to(home: &Path) -> io::Result<()> {
    // Not fs::copy: that would also copy the "from the internet" mark, and Windows would
    // ask again about the exe the user has just allowed.
    let exe = fs::read(std::env::current_exe()?)?;
    if let Some(dir) = home.parent() {
        fs::create_dir_all(dir)?;
    }
    replace(home, &exe)
}

/// Swaps in a new exe, even while the old one is running. It stays next to it as .old.
pub fn replace(home: &Path, exe: &[u8]) -> io::Result<()> {
    let (new, old) = (home.with_extension("new"), home.with_extension("old"));
    let mut file = fs::File::create(&new)?;
    file.write_all(exe)?;
    file.sync_all()?; // a power cut must not leave a half-written exe in place
    drop(file);
    if home.exists() {
        fs::rename(home, &old)?;
    }
    fs::rename(&new, home).inspect_err(|_| {
        let _ = fs::rename(&old, home);
    })
}

/// Undoes `replace`.
pub fn put_back(home: &Path) -> io::Result<()> {
    fs::rename(home.with_extension("old"), home)
}

/// Deletes what `replace` left behind.
pub fn tidy() {
    if let (true, Ok(exe)) = (at_home(), std::env::current_exe()) {
        let _ = fs::remove_file(exe.with_extension("old"));
        let _ = fs::remove_file(exe.with_extension("new"));
    }
}

/// The version `refresh` last listed.
fn listed_version() -> String {
    let mut buf = [0u16; 32];
    let mut size = std::mem::size_of_val(&buf) as u32;
    unsafe {
        let _ = RegGetValueW(HKEY_CURRENT_USER, KEY, w!("DisplayVersion"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
    }
    String::from_utf16_lossy(&buf).trim_end_matches('\0').into()
}

/// Says that NetMeter is still running. True to try closing it once more.
fn try_again() -> bool {
    dialog::ask(Glyph::Caution, "NetMeter is still running", "Close it, then try again.", &[Button::Main("Try again")]).is_some()
}

/// Lists this exe as installed, at its current place and version.
pub fn refresh() {
    let Ok(exe) = std::env::current_exe() else { return };
    let path = exe.display().to_string();
    set_string(KEY, w!("DisplayName"), "NetMeter");
    set_string(KEY, w!("DisplayVersion"), env!("CARGO_PKG_VERSION"));
    set_string(KEY, w!("Publisher"), "BuzzMoody");
    set_string(KEY, w!("DisplayIcon"), &path);
    set_string(KEY, w!("URLInfoAbout"), REPO);
    set_string(KEY, w!("UninstallString"), &format!("\"{path}\" --uninstall"));
    set_string(KEY, w!("QuietUninstallString"), &format!("\"{path}\" --uninstall --quiet"));
    set_number(w!("NoModify"), 1);
    set_number(w!("NoRepair"), 1);
    set_number(w!("EstimatedSize"), fs::metadata(&exe).map_or(0, |m| m.len().div_ceil(1024) as u32));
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
        let answer = dialog::ask(
            Glyph::None,
            "Uninstall NetMeter?",
            "Keep your usage history and settings?",
            &[
                Button::Keep("Uninstall and keep history", "It'll be there if you install NetMeter again"),
                Button::Delete("Uninstall and delete history", "This can't be undone"),
            ],
        );
        match answer {
            Some(0) => {}
            Some(1) => keep = false,
            _ => return,
        }
    }
    while !close() {
        if quiet || !try_again() {
            return;
        }
    }
    tidy();
    settings::forget_autostart();
    let _ = shortcut::remove();
    if keep {
        // A later install should add the shortcut again.
        let mut cfg = Settings::load();
        cfg.start_menu = false;
        cfg.save();
        disk::finish();
    } else {
        let _ = fs::remove_dir_all(settings::data_dir());
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, KEY);
    }
    if let Ok(exe) = std::env::current_exe() {
        delete_after_exit(&exe);
    }
}

/// A running exe can't delete itself, so a hidden command prompt retries until it can.
/// It also removes the exe's folder if that is NetMeter's own and now empty.
fn delete_after_exit(exe: &Path) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(system) = windows_folder(GetSystemDirectoryW) else { return };
    let dir = exe.parent().filter(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("NetMeter")));
    // Everything after the first `if` depends on it, so the loop does nothing once the exe is gone.
    let script = format!(
        "for /l %i in (1,1,20) do @if exist \"%NETMETER_EXE%\" del /f /q \"%NETMETER_EXE%\"{} & if exist \"%NETMETER_EXE%\" ping -n 2 127.0.0.1 >nul",
        if dir.is_some() { " & rmdir \"%NETMETER_DIR%\"" } else { "" }
    );
    // The paths go through variables so that no character in them is read as a command.
    let _ = Command::new(system.join("cmd.exe"))
        .raw_arg(format!("/d /s /c \"{script}\""))
        .env("NETMETER_EXE", exe)
        .env("NETMETER_DIR", dir.unwrap_or(exe))
        .current_dir(&system) // where cmd looks for ping first
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_windows_programs_by_full_path() {
        let explorer = windows_folder(GetSystemWindowsDirectoryW).unwrap().join("explorer.exe");
        let system = windows_folder(GetSystemDirectoryW).unwrap();
        for program in [explorer, system.join("cmd.exe"), system.join("ping.exe")] {
            assert!(program.is_absolute() && program.is_file(), "{}", program.display());
        }
    }

    #[test]
    fn deletes_the_exe_and_its_empty_folder() {
        let base = std::env::temp_dir().join(format!("netmeter & 100% {}", std::process::id()));
        let dir = base.join("NetMeter");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("NetMeter.exe");
        fs::write(&exe, "x").unwrap();
        delete_after_exit(&exe);
        for _ in 0..100 {
            if !dir.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!dir.exists());
        fs::remove_dir(&base).unwrap();
    }

    #[test]
    fn replaces_and_puts_back() {
        let dir = std::env::temp_dir().join(format!("netmeter-replace-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("NetMeter.exe");
        replace(&exe, b"1").unwrap(); // nothing there yet
        replace(&exe, b"2").unwrap();
        replace(&exe, b"3").unwrap(); // over a leftover .old
        assert_eq!(fs::read(&exe).unwrap(), b"3");
        put_back(&exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"2");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
