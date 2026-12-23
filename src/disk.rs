//! Saves files so that a power cut can't lose them, without holding up the taskbar.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

/// The newest save. It waits for the one before it, so they finish in order.
static LAST: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Replaces a file from another thread: reaching the disk can take longer than a frame,
/// and much longer when it's busy. If it fails, the old file stays.
pub fn save(path: PathBuf, data: Vec<u8>) {
    let mut last = LAST.lock().unwrap();
    let before = last.take();
    let work = move || {
        if let Some(before) = before {
            let _ = before.join();
        }
        let _ = replace(&path, &data);
    };
    *last = thread::Builder::new().spawn(work).ok();
}

/// Waits for every save so far. Call it before the process ends.
pub fn finish() {
    let mut last = LAST.lock().unwrap();
    if let Some(last) = last.take() {
        let _ = last.join();
    }
}

/// The new data is on the disk before it takes the old file's place, so whenever the power
/// goes, one of the two is there in full.
fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netmeter-disk-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_last_save_wins() {
        let dir = dir("order");
        let path = dir.join("settings.ini");
        for i in 0..50 {
            save(path.clone(), format!("{i}").repeat(if i % 2 == 0 { 50_000 } else { 1 }).into_bytes());
        }
        finish();
        assert_eq!(fs::read(&path).unwrap(), b"49");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "something was left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_save_keeps_the_old_file() {
        let dir = dir("failed");
        let path = dir.join("history.bin");
        save(path.clone(), b"old".to_vec());
        finish();
        fs::create_dir(dir.join("history.tmp")).unwrap(); // in the way
        save(path.clone(), b"new".to_vec());
        finish();
        assert_eq!(fs::read(&path).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }
}
