//! The Start menu shortcut. Windows Search lists what is in the Start menu's Programs
//! folder, so this is also what makes NetMeter searchable.

use std::path::{Path, PathBuf};

use windows::core::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::UI::Shell::{FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT, SLGP_RAWPATH};

/// Points the shortcut at this exe if it points elsewhere (e.g. after the exe was moved).
/// `create`: also add it if there is none.
pub fn refresh(create: bool) -> Result<()> {
    let file = link_file()?;
    if !file.exists() && !create {
        return Ok(());
    }
    point_at(&file, &std::env::current_exe()?)
}

pub fn remove() -> Result<()> {
    Ok(std::fs::remove_file(link_file()?)?)
}

fn link_file() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
        let dir = p.to_hstring();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(PathBuf::from(dir?.to_os_string()).join("NetMeter.lnk"))
    }
}

fn point_at(file: &Path, exe: &Path) -> Result<()> {
    if target(file).is_ok_and(|t| t == exe) {
        return Ok(());
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.SetDescription(w!("Network speed meter for the taskbar"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(file), true)
    }
}

/// The path stored in a shortcut.
fn target(file: &Path) -> Result<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(file), STGM_READ)?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    fn follows_the_exe() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let dir = std::env::temp_dir().join(format!("netmeter-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("NetMeter.lnk");
        for exe in ["C:\\Apps\\NetMeter.exe", "C:\\Moved here\\NetMeter.exe"] {
            point_at(&link, Path::new(exe)).unwrap();
            assert_eq!(target(&link).unwrap(), Path::new(exe));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
