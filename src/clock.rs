//! Wall-clock helpers: Unix time, local calendar boundaries (honouring the time zone
//! and daylight saving rules) and locale-formatted dates and times.

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::*;
use windows::Win32::System::Time::*;

/// 1601-01-01 → 1970-01-01 in 100 ns ticks.
const EPOCH_TICKS: u64 = 116_444_736_000_000_000;

/// Unix time in seconds, with sub-second precision.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn to_utc(t: u64) -> SYSTEMTIME {
    let v = t * 10_000_000 + EPOCH_TICKS;
    let ft = FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 };
    let mut st = SYSTEMTIME::default();
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut st);
    }
    st
}

fn from_utc(st: &SYSTEMTIME) -> u64 {
    let mut ft = FILETIME::default();
    unsafe {
        let _ = SystemTimeToFileTime(st, &mut ft);
    }
    let v = (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64;
    v.saturating_sub(EPOCH_TICKS) / 10_000_000
}

/// Local calendar time for a Unix time.
pub fn local(t: u64) -> SYSTEMTIME {
    let utc = to_utc(t);
    let mut l = SYSTEMTIME::default();
    unsafe {
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut l).is_err() {
            return utc;
        }
    }
    l
}

fn from_local(l: &SYSTEMTIME) -> u64 {
    let mut utc = SYSTEMTIME::default();
    unsafe {
        if TzSpecificLocalTimeToSystemTime(None, l, &mut utc).is_err() {
            return from_utc(l);
        }
    }
    from_utc(&utc)
}

/// Unix time of local midnight on the day containing `t`.
pub fn day_start(t: u64) -> u64 {
    let mut l = local(t);
    (l.wHour, l.wMinute, l.wSecond, l.wMilliseconds) = (0, 0, 0, 0);
    from_local(&l)
}

/// Unix time of local midnight on the 1st of the month containing `t`.
pub fn month_start(t: u64) -> u64 {
    let mut l = local(t);
    l.wDay = 1;
    (l.wHour, l.wMinute, l.wSecond, l.wMilliseconds) = (0, 0, 0, 0);
    from_local(&l)
}

/// The local calendar day containing `t`, as a number that goes up by one a day.
pub fn day(t: u64) -> u32 {
    let mut l = local(t);
    (l.wHour, l.wMinute, l.wSecond, l.wMilliseconds) = (0, 0, 0, 0);
    // The date read as if it were UTC, where every day is equally long.
    (from_utc(&l) / 86_400) as u32
}

/// The days of the calendar month before the one containing `t`.
pub fn last_month(t: u64) -> Range<u32> {
    let this = month_start(t);
    day(month_start(this.saturating_sub(1)))..day(this)
}

fn utf16(buf: &[u16], n: i32) -> String {
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}

/// "2:31 pm" / "14:31", in the user's time format.
pub fn time_str(t: u64) -> String {
    let st = local(t);
    let mut buf = [0u16; 64];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&st), PCWSTR::null(), Some(&mut buf)) };
    utf16(&buf, n)
}

/// "Mon 15 Dec" or "Mon Dec 15", following the order of the user's short date format.
pub fn date_str(t: u64) -> String {
    let st = local(t);
    let mut pat = [0u16; 64];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SSHORTDATE, Some(&mut pat)) };
    let month_first = utf16(&pat, n).trim_start().starts_with('M');
    let picture = if month_first { w!("ddd MMM d") } else { w!("ddd d MMM") };
    let mut buf = [0u16; 64];
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), Some(&st), picture, Some(&mut buf), PCWSTR::null()) };
    utf16(&buf, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_and_days_follow_the_calendar() {
        // The 15th of every month for three years, whatever the time zone.
        let mut t = 1_792_022_400; // 15 October 2026, 00:00 UTC
        for _ in 0..36 {
            let (this, last) = (local(month_start(t)), last_month(t));
            let first = to_utc(last.start as u64 * 86_400);
            assert_eq!(first.wDay, 1);
            assert_eq!(this.wMonth, first.wMonth % 12 + 1);
            assert!((28..=31).contains(&last.len()));
            assert_eq!(last.end, day(month_start(t)));
            assert_eq!(day(t + 86_400), day(t) + 1);
            t = month_start(t + 20 * 86_400) + 14 * 86_400 + 43_200;
        }
    }
}
