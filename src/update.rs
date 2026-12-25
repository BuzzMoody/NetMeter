//! Keeps the installed exe up to date.
//!
//! Once a day the app starts a second, short-lived copy of itself (`--update`) that looks
//! for a newer release, so the networking code never stays in the app's memory. That copy
//! downloads the new exe, checks its signature, swaps it in (a running exe can be renamed,
//! though not replaced) and prints its version. The app restarts into it once nobody is at
//! the PC. If the new version fails to start, the old one takes its place again.

use std::ffi::c_void;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use crate::dialog::{self, Button, Glyph};
use crate::disk;
use crate::history::Totals;
use crate::installed;
use crate::settings::Settings;

const HOST: PCWSTR = w!("github.com");
const RELEASES: &str = "/BuzzMoody/NetMeter/releases";
/// The public half of the key that signs releases: X then Y of a P-256 point, in hex.
const KEY: &str = include_str!("update-key.txt");
const VERSION: &str = env!("CARGO_PKG_VERSION");

const FIRST_CHECK: Duration = Duration::from_secs(120);
const EVERY: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);
/// No mouse or keyboard for this long: a good moment to restart.
const AWAY: Duration = Duration::from_secs(300);
/// A new version that ends with an error this soon doesn't work.
const TRIAL_MS: u32 = 10_000;

/// The app's side: when to look, and when to restart.
pub struct Updater {
    check: Option<Child>,
    next: Instant,
    /// The user asked while a check was already running.
    asked: bool,
    /// A newer version is in place and only needs a restart.
    pub ready: Option<String>,
}

impl Updater {
    pub fn new() -> Self {
        Self { check: None, next: Instant::now() + FIRST_CHECK, asked: false, ready: None }
    }

    /// Looks for an update and shows the outcome.
    pub fn ask(&mut self) {
        if self.check.is_some() {
            self.asked = true;
        } else {
            self.start(true);
        }
    }

    /// Call once a second. `auto`: updates are automatic. `busy`: NetMeter is being used.
    /// True when it's time to restart into the new version.
    pub fn poll(&mut self, auto: bool, busy: bool) -> bool {
        if let Some(check) = &mut self.check {
            let Ok(status) = check.try_wait() else {
                self.check = None;
                return false;
            };
            let Some(status) = status else { return false };
            let mut said = String::new();
            if let Some(mut out) = check.stdout.take() {
                let _ = out.read_to_string(&mut said);
            }
            self.check = None;
            self.next = Instant::now() + if status.success() { EVERY } else { RETRY };
            let mut words = said.split_whitespace();
            self.ready = words.next().map(Into::into);
            let asked = std::mem::take(&mut self.asked);
            if asked && self.ready.is_none() {
                self.start(true);
            }
            return self.ready.is_some() && (asked || words.next() == Some("now"));
        }
        if self.ready.is_some() {
            return auto && !busy && idle() >= AWAY;
        }
        if Instant::now() >= self.next {
            self.next = Instant::now() + EVERY;
            installed::tidy();
            if auto {
                self.start(false);
            }
        }
        false
    }

    fn start(&mut self, ask: bool) {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut check = Command::new(exe);
        check.arg("--update").stdout(Stdio::piped());
        if ask {
            check.arg("--ask");
        }
        self.check = check.spawn().ok();
    }
}

/// Time since the last mouse or keyboard input.
fn idle() -> Duration {
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return Duration::ZERO;
        }
        Duration::from_millis(GetTickCount().wrapping_sub(info.dwTime) as u64)
    }
}

/// Starts the new version in this one's place, carrying on this session's totals. Call it
/// once everything is saved and closed. Puts this version back if the new one doesn't work.
pub fn restart(version: &str, session: Totals) {
    let Ok(exe) = std::env::current_exe() else { return };
    let start = || {
        Command::new(&exe)
            .raw_arg(format!("--session {} {} {}", session.dn, session.up, session.secs))
            .spawn()
    };
    let works = start().is_ok_and(|mut new| unsafe {
        WaitForSingleObject(HANDLE(new.as_raw_handle()), TRIAL_MS) == WAIT_TIMEOUT || new.wait().is_ok_and(|s| s.success())
    });
    if !works && installed::put_back(&exe).is_ok() {
        crate::app::log(&format!("{version} didn't start; went back to {VERSION}"));
        let mut cfg = Settings::load();
        cfg.skip = version.into();
        cfg.save();
        disk::finish();
        let _ = start();
    }
}

/// The totals handed over by `restart`.
pub fn session() -> Totals {
    let mut args = std::env::args().skip_while(|a| a != "--session").skip(1);
    let mut next = || args.next().unwrap_or_default();
    Totals { dn: next().parse().unwrap_or(0), up: next().parse().unwrap_or(0), secs: next().parse().unwrap_or(0.0), ..Default::default() }
}

/// `--update`: what the second copy does. It prints the version it put in place, if any,
/// then "now" if the user wants it straight away. `ask`: show the outcome.
pub fn run(ask: bool) {
    let skip = if ask { String::new() } else { Settings::load().skip };
    loop {
        match find(&skip) {
            Ok(Some(version)) => {
                let now = ask
                    && dialog::ask(
                        Glyph::Logo,
                        &format!("NetMeter {version} is ready"),
                        "Restart to use it. It only takes a moment.",
                        &[Button::Main("Restart now"), Button::Plain("Later")],
                    ) == Some(0);
                println!("{version}{}", if now { " now" } else { "" });
                return;
            }
            Ok(None) => {
                if ask {
                    dialog::ask(Glyph::Tick, "You're up to date", &format!("NetMeter {VERSION} is the latest version."), &[]);
                }
                return;
            }
            Err(e) => {
                crate::app::log(&format!("update failed: {e}"));
                if !ask || dialog::ask(Glyph::Caution, "NetMeter couldn't update", e.said(), &[Button::Main("Try again")]).is_none() {
                    std::process::exit(1);
                }
            }
        }
    }
}

enum Failure {
    Network(Error),
    Status(u32),
    Unreadable,
    Signature,
    Disk(std::io::Error),
}

impl Failure {
    /// In the user's words.
    fn said(&self) -> &'static str {
        match self {
            Self::Network(_) | Self::Status(_) => "It couldn't reach GitHub. Check your internet connection and try again.",
            Self::Unreadable | Self::Signature => "The download couldn't be verified, so it wasn't installed. Try again later.",
            Self::Disk(_) => "The new version couldn't be saved. Check that your disk isn't full and try again.",
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Network(e) => write!(f, "{e}"),
            Self::Status(s) => write!(f, "GitHub answered {s}"),
            Self::Unreadable => write!(f, "update.txt isn't readable"),
            Self::Signature => write!(f, "the signature is wrong"),
            Self::Disk(e) => write!(f, "{e}"),
        }
    }
}

/// Puts the latest release in place if it's newer than this one and isn't `skip`.
fn find(skip: &str) -> std::result::Result<Option<String>, Failure> {
    let about = match get(&format!("{RELEASES}/latest/download/update.txt"), 4096) {
        // The latest release is one from before updates.
        Err(Failure::Status(404)) => return Ok(None),
        about => about?,
    };
    let (version, signature) = read(&about).ok_or(Failure::Unreadable)?;
    if number(&version) <= number(VERSION) || version == skip {
        return Ok(None);
    }
    let exe = get(&format!("{RELEASES}/download/v{version}/NetMeter.exe"), 64 << 20)?;
    let key = unhex(KEY.trim()).ok_or(Failure::Signature)?;
    if !genuine(&key, &version, &exe, &signature) {
        return Err(Failure::Signature);
    }
    std::env::current_exe().and_then(|home| installed::replace(&home, &exe)).map_err(Failure::Disk)?;
    Ok(Some(version))
}

/// `update.txt`: the version, then the signature in hex.
fn read(about: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut words = std::str::from_utf8(about).ok()?.split_whitespace();
    let version = words.next().filter(|v| number(v).is_some())?;
    Some((version.into(), unhex(words.next()?)?))
}

/// "1.2.3" as something to compare. `None` is lower than any version.
pub fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Checks an ECDSA P-256 signature over "NetMeter <version>\n" and the exe. The version is
/// part of it so that an old release can't be passed off as a new one.
fn genuine(key: &[u8], version: &str, exe: &[u8], signature: &[u8]) -> bool {
    if key.len() != 64 || signature.len() != 64 {
        return false;
    }
    let mut blob = Vec::new();
    blob.extend(BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob.extend(32u32.to_le_bytes());
    blob.extend(key);
    let mut signed = format!("NetMeter {version}\n").into_bytes();
    signed.extend(exe);
    let mut hash = [0u8; 32];
    unsafe {
        if BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &signed, &mut hash).is_err() {
            return false;
        }
        let mut alg = BCRYPT_ALG_HANDLE::default();
        if BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDSA_P256_ALGORITHM, None, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).is_err() {
            return false;
        }
        let mut handle = BCRYPT_KEY_HANDLE::default();
        let imported = BCryptImportKeyPair(alg, None, BCRYPT_ECCPUBLIC_BLOB, &mut handle, &blob, 0).is_ok();
        let good = imported && BCryptVerifySignature(handle, None, &hash, signature, BCRYPT_FLAGS(0)).is_ok();
        if imported {
            let _ = BCryptDestroyKey(handle);
        }
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        good
    }
}

struct Http(*mut c_void);

impl Http {
    fn new(h: *mut c_void) -> std::result::Result<Self, Failure> {
        if h.is_null() {
            return Err(Failure::Network(Error::from_win32()));
        }
        Ok(Self(h))
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Network(e)
    }
}

/// Downloads `path` over HTTPS, following redirects. Fails if it's longer than `max` bytes.
fn get(path: &str, max: usize) -> std::result::Result<Vec<u8>, Failure> {
    unsafe {
        let session = Http::new(WinHttpOpen(w!("NetMeter"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 20_000)?;
        let connection = Http::new(WinHttpConnect(session.0, HOST, INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Http::new(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let (mut status, mut size) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        WinHttpQueryHeaders(request.0, what, None, Some(&mut status as *mut u32 as *mut _), &mut size, std::ptr::null_mut())?;
        if status != 200 {
            return Err(Failure::Status(status));
        }
        let mut body = Vec::new();
        let mut part = vec![0u8; 64 << 10];
        loop {
            let mut n = 0u32;
            WinHttpReadData(request.0, part.as_mut_ptr() as *mut _, part.len() as u32, &mut n)?;
            if n == 0 {
                return Ok(body);
            }
            body.extend(&part[..n as usize]);
            if body.len() > max {
                return Err(Failure::Unreadable);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with a throwaway key, the way the release workflow signs.
    const TEST_KEY: &str = "d140d2f425de446a672a133f1f4ad0c3ed5dbdac584bff3184b085b5255bbada3472af87f763d088eee2b968d1db64c42698c21438d0716071acadf7f39291be";
    const TEST_SIGNATURE: &str = "89847b94d0405419483981f303008c3adf5934cfcf6a7be67681cfe9f9f2773947757649412fb2a645d2666d3ea93a3b4d265d0b7ed4683e03a27c1b053900c9";

    #[test]
    fn accepts_only_what_was_signed() {
        let (key, sig) = (unhex(TEST_KEY).unwrap(), unhex(TEST_SIGNATURE).unwrap());
        assert!(genuine(&key, "1.2.3", b"the exe", &sig));
        assert!(!genuine(&key, "1.2.4", b"the exe", &sig));
        assert!(!genuine(&key, "1.2.3", b"another exe", &sig));
        assert!(!genuine(&unhex(KEY.trim()).unwrap(), "1.2.3", b"the exe", &sig));
        assert!(!genuine(&key, "1.2.3", b"the exe", &sig[1..]));
        assert!(!genuine(&key, "1.2.3", b"the exe", &[0; 64]));
    }

    #[test]
    #[ignore = "needs the internet"]
    fn downloads_from_github() {
        let exe = get(&format!("{RELEASES}/download/v1.0.1/NetMeter.exe"), 64 << 20).ok().unwrap();
        assert_eq!((exe.len(), &exe[..2]), (659_968, &b"MZ"[..]));
        assert!(matches!(get(&format!("{RELEASES}/download/v1.0.1/none"), 4096), Err(Failure::Status(404))));
        assert!(matches!(get(&format!("{RELEASES}/download/v1.0.1/NetMeter.exe"), 4096), Err(Failure::Unreadable)));
    }

    #[test]
    fn compares_versions() {
        assert!(number("1.10.0") > number("1.9.9"));
        assert!(number("2.0.0") > number("1.99.99"));
        assert_eq!(number("1.0"), None);
        assert_eq!(number("1.0.0-beta"), None);
        assert_eq!(number("1.0.0/../x"), None);
        assert!(number(VERSION).is_some());
    }

    #[test]
    fn reads_update_txt() {
        assert_eq!(read(b"1.2.3\r\n0aFF\r\n"), Some(("1.2.3".into(), vec![0x0a, 0xff])));
        assert_eq!(read(b"1.2.3\n"), None);
        assert_eq!(read(b"<html>"), None);
        assert_eq!(read(b"1.2.3\n0g"), None);
    }
}
