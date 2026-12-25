//! Traffic history, at four resolutions:
//!
//! * `secs`     — the last ~minute of 1-second rates (memory only; the live chart)
//! * `mins`     — 1440 per-minute slots = 24 hours
//! * `quarters` — 3072 quarter-hour slots = 32 days (7-day and calendar-month views)
//! * `days`     — 400 local calendar days, for months that are over
//!
//! Every slot keeps byte counts, the peak 1-second rates seen inside it and how many
//! seconds of it were measured, so totals, peaks *and* averages can be answered for any
//! span, whether or not the PC was on throughout. Quarter-hours line up with local midnight
//! in every time zone (all UTC offsets are multiples of 15 minutes), so "Today" and
//! "This month" are exact. All but the seconds are persisted to `history.bin`.

use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::ops::Range;
use std::path::Path;

use crate::clock;
use crate::disk;
use crate::net::Sample;

const N: usize = 1440;
const Q: u32 = 15; // minutes per quarter slot
const QN: usize = 32 * 96;
const DN: usize = 400;
pub const SECS: usize = 62; // 60 visible + 2 for smooth scrolling
const MAGIC_V1: &[u8; 4] = b"NMH1";
const MAGIC_V2: &[u8; 4] = b"NMH2";
const MAGIC: &[u8; 4] = b"NMH3";
/// Bytes per slot on disk; formats 1 and 2 had no `secs`.
const REC: usize = 32;
const REC_OLD: usize = 28;
/// A longer gap between two samples means the PC was asleep: not measured time.
const MAX_GAP: f64 = 60.0;

#[derive(Clone, Copy, Default)]
struct Slot {
    t: u32, // unix minute (mins), unix quarter-hour (quarters) or `clock::day` (days)
    dn: u64,
    up: u64,
    pd: f32,
    pu: f32,
    /// Seconds of this slot that were actually measured.
    secs: f32,
}

impl Slot {
    /// Adds another slot's traffic to this one (its `t` is ignored).
    fn add(&mut self, o: &Slot) {
        self.dn += o.dn;
        self.up += o.up;
        self.pd = self.pd.max(o.pd);
        self.pu = self.pu.max(o.pu);
        self.secs += o.secs;
    }
}

/// Adds `s` to its place in a ring, replacing whatever older slot was there.
fn put(ring: &mut [Slot], s: Slot) {
    let i = s.t as usize % ring.len();
    if ring[i].t == s.t {
        ring[i].add(&s);
    } else {
        ring[i] = s;
    }
}

pub struct History {
    mins: Vec<Slot>,
    quarters: Vec<Slot>,
    days: Vec<Slot>,
    pub secs: VecDeque<(f32, f32)>,
    /// Unix time of the newest entry in `secs`.
    pub secs_t: f64,
    /// Totals since NetMeter started.
    pub session: Totals,
    last_min: u32,
    /// The file on disk exists but could not be read yet, so it must not be replaced.
    pub unread: bool,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Totals {
    pub dn: u64,
    pub up: u64,
    pub peak_dn: f32,
    pub peak_up: f32,
    /// Measured time inside the span: excludes time the PC was off or asleep.
    pub secs: f64,
}

impl Totals {
    fn take(&mut self, s: &Slot) {
        self.dn += s.dn;
        self.up += s.up;
        self.peak_dn = self.peak_dn.max(s.pd);
        self.peak_up = self.peak_up.max(s.pu);
        self.secs += s.secs as f64;
    }
}

/// A chart range, resolved to points: `pts[i]` is the average rate (bytes/s) of the
/// bucket starting at `t0 + i·dt` (Unix seconds).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct View {
    pub pts: Vec<(f32, f32)>,
    pub t0: f64,
    pub dt: f64,
    /// How many of the points come before the range itself, so that the curve enters at
    /// the left edge with the right slope.
    pub lead: usize,
}

impl History {
    pub fn new() -> Self {
        Self {
            mins: vec![Slot::default(); N],
            quarters: vec![Slot::default(); QN],
            days: vec![Slot::default(); DN],
            secs: std::iter::repeat((0.0, 0.0)).take(SECS).collect(),
            secs_t: 0.0,
            session: Totals::default(),
            last_min: 0,
            unread: false,
        }
    }

    pub fn add(&mut self, now: f64, now_min: u32, s: &Sample) {
        let (pd, pu) = (s.dn_rate as f32, s.up_rate as f32);
        let secs = if s.secs <= MAX_GAP { s.secs as f32 } else { 0.0 };
        let slot = Slot { t: now_min, dn: s.dn_bytes, up: s.up_bytes, pd, pu, secs };
        put(&mut self.mins, slot);
        put(&mut self.quarters, Slot { t: now_min / Q, ..slot });
        put(&mut self.days, Slot { t: clock::day(now_min as u64 * 60), ..slot });
        self.session.take(&slot);

        // One chart point per second covered: after a late sample, or hours of sleep, the
        // live chart moves on by the time that really passed (at the average rate).
        for _ in 0..(s.secs.round() as usize).clamp(1, SECS) {
            self.secs.push_back((pd, pu));
        }
        while self.secs.len() > SECS {
            self.secs.pop_front();
        }
        self.secs_t = now;
        // Follows the clock even backwards, in case it was wrong and has been corrected.
        self.last_min = now_min;
    }

    fn min(&self, m: u32) -> Option<&Slot> {
        let s = &self.mins[m as usize % N];
        (s.t == m && m != 0).then_some(s)
    }

    fn quarter(&self, q: u32) -> Option<&Slot> {
        let s = &self.quarters[q as usize % QN];
        (s.t == q && q != 0).then_some(s)
    }

    /// Totals for the minutes `[from, to)`. Uses per-minute slots wherever they still
    /// exist and quarter-hours before that. A span starting further back than the minutes
    /// go is only exact to the quarter-hour: a partial quarter at `from` is skipped.
    pub fn totals(&self, from: u32, to: u32) -> Totals {
        let mut t = Totals::default();
        // Minute slots cover [window, last_min]. A span that reaches back beyond them
        // switches over on a quarter boundary, so the two never overlap or leave a hole.
        let window = self.last_min.saturating_sub(N as u32 - 1);
        let split = if from >= window { from } else { (window.div_ceil(Q) * Q).min(to.max(from)) };
        for q in from.div_ceil(Q)..split / Q {
            if let Some(s) = self.quarter(q) {
                t.take(s);
            }
        }
        for m in split..to {
            if let Some(s) = self.min(m) {
                t.take(s);
            }
        }
        t
    }

    /// Totals for whole local days, numbered as in `clock::day`.
    pub fn days(&self, days: Range<u32>) -> Totals {
        let mut t = Totals::default();
        for d in days {
            let s = &self.days[d as usize % DN];
            if s.t == d {
                t.take(s);
            }
        }
        t
    }

    /// Whether every 1-second sample from time `ta` on is still in memory.
    pub fn holds_secs(&self, ta: f64) -> bool {
        self.secs_t - (self.secs.len() - 1) as f64 <= ta - 0.5
    }

    /// Totals over the 1-second samples whose times fall in `[ta, tb]` (Unix seconds).
    pub fn secs_totals(&self, ta: f64, tb: f64) -> Totals {
        let n = self.secs.len();
        let mut t = Totals::default();
        for (i, &(d, u)) in self.secs.iter().enumerate() {
            let ti = self.secs_t - (n - 1 - i) as f64;
            if ti >= ta - 0.5 && ti <= tb + 0.5 {
                t.dn += d as u64;
                t.up += u as u64;
                t.peak_dn = t.peak_dn.max(d);
                t.peak_up = t.peak_up.max(u);
            }
        }
        t
    }

    /// `count` buckets of `width` minutes from minute `start`, as average rates over the
    /// minutes before `end`; one that `end` falls in is averaged over its elapsed part.
    fn buckets(&self, start: u32, width: u32, count: usize, end: u32) -> View {
        let pts = (0..count as u32)
            .map(|b| {
                let from = start + b * width;
                let elapsed = end.saturating_sub(from).min(width) * 60;
                let t = self.totals(from, from + elapsed / 60);
                if elapsed == 0 {
                    (0.0, 0.0)
                } else {
                    (t.dn as f32 / elapsed as f32, t.up as f32 / elapsed as f32)
                }
            })
            .collect();
        View { pts, t0: start as f64 * 60.0, dt: width as f64 * 60.0, lead: 0 }
    }

    /// Chart data for range 0 = 1 min, 1 = 1 hour, 2 = 24 hours, 3 = 7 days,
    /// 4 = this calendar month. `day_min` / `month_min`: local midnight today / on the 1st.
    ///
    /// All but the first are made of finished minutes only, in buckets whose edges stay
    /// put, so they change once a minute and hold still in between.
    pub fn view(&self, range: usize, now_min: u32, day_min: u32, month_min: u32) -> View {
        // `count` buckets up to the one starting at `last`, plus the one before them.
        let up_to = |last: u32, width: u32, count: u32| View { lead: 1, ..self.buckets(last - count * width, width, count as usize + 1, now_min) };
        let done = now_min - 1;
        match range {
            0 => {
                let n = self.secs.len();
                View { pts: self.secs.iter().copied().collect(), t0: self.secs_t - (n - 1) as f64, dt: 1.0, lead: 0 }
            }
            1 => up_to(done, 1, 60),
            // Quarter-hours, like the slots that hold what is over 24 hours old.
            2 => up_to(done / Q * Q, Q, 96),
            3 => {
                // 84 two-hour buckets on even *local* hours (midnight is quarter-aligned
                // in every zone, so buckets never straddle a quarter slot).
                let last = if done >= day_min { day_min + (done - day_min) / 120 * 120 } else { day_min - 120 };
                up_to(last, 120, 84)
            }
            _ => {
                let span = now_min.saturating_sub(month_min);
                let width = [15, 30, 60, 120, 180, 360, 720].into_iter().find(|w| span.div_ceil(*w) <= 124).unwrap_or(720);
                let count = (span.div_ceil(width) as usize).max(2);
                self.buckets(month_min, width, count, now_min)
            }
        }
    }

    /// Saves in the background: see `disk`.
    pub fn save(&mut self, path: &Path) {
        if self.unread {
            self.merge_file(path);
            if self.unread {
                return; // still can't see what we would be overwriting
            }
        }
        let mut buf = Vec::with_capacity(16 + (N + QN + DN) * REC);
        buf.extend_from_slice(MAGIC);
        for ring in [&self.mins, &self.quarters, &self.days] {
            let live: Vec<&Slot> = ring.iter().filter(|s| s.t != 0).collect();
            buf.extend_from_slice(&(live.len() as u32).to_le_bytes());
            for s in live {
                buf.extend_from_slice(&s.t.to_le_bytes());
                buf.extend_from_slice(&s.dn.to_le_bytes());
                buf.extend_from_slice(&s.up.to_le_bytes());
                buf.extend_from_slice(&s.pd.to_le_bytes());
                buf.extend_from_slice(&s.pu.to_le_bytes());
                buf.extend_from_slice(&s.secs.to_le_bytes());
            }
        }
        disk::save(path.into(), buf);
    }

    pub fn load(path: &Path, now_min: u32) -> Self {
        let mut h = Self { last_min: now_min, unread: true, ..Self::new() };
        h.merge_file(path);
        h
    }

    /// Adds the history on disk to what is in memory. If the file can't be read right now
    /// (say a backup tool has it locked) `unread` stays set: call again later. A file that
    /// isn't ours or is damaged is set aside rather than overwritten.
    pub fn merge_file(&mut self, path: &Path) {
        match fs::read(path) {
            Ok(data) => {
                if let Some([mins, quarters, days]) = parse(&data) {
                    for (ring, slots) in [(&mut self.mins, mins), (&mut self.quarters, quarters), (&mut self.days, days)] {
                        for s in slots.into_iter().filter(|s| s.t != 0) {
                            let cur = ring[s.t as usize % ring.len()].t;
                            if cur == 0 || cur == s.t {
                                put(ring, s); // otherwise ours is from the current run: keep it
                            }
                        }
                    }
                } else if fs::rename(path, path.with_file_name(format!("history-unreadable-{}.bin", self.last_min))).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return,
        }
        self.unread = false;
    }
}

/// Decodes any version of the file into its minute, quarter-hour and day slots.
fn parse(data: &[u8]) -> Option<[Vec<Slot>; 3]> {
    let (mut p, rec) = match data.get(..4)? {
        m if m == MAGIC => (4, REC),
        m if m == MAGIC_V2 => (8, REC_OLD), // magic, then a "recording since" minute
        m if m == MAGIC_V1 => (4, REC_OLD),
        _ => return None,
    };
    let v1 = data.starts_with(MAGIC_V1);
    let mut ring = || -> Vec<Slot> {
        let count = data.get(p..p + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        p += 4;
        let mut out = Vec::new();
        for _ in 0..count {
            let Some(r) = data.get(p..p + rec) else { break };
            out.push(Slot {
                t: u32::from_le_bytes(r[0..4].try_into().unwrap()),
                dn: u64::from_le_bytes(r[4..12].try_into().unwrap()),
                up: u64::from_le_bytes(r[12..20].try_into().unwrap()),
                pd: f32::from_le_bytes(r[20..24].try_into().unwrap()),
                pu: f32::from_le_bytes(r[24..28].try_into().unwrap()),
                // Older formats: a minute that exists was, as good as always, a full one.
                secs: if rec == REC { f32::from_le_bytes(r[28..32].try_into().unwrap()) } else { 60.0 },
            });
            p += rec;
        }
        out
    };
    let mins = ring();
    let mut quarters = if v1 { Vec::new() } else { ring() };
    if v1 {
        // The 24-hour format had no quarters: build them from the minutes.
        let mut built = vec![Slot::default(); QN];
        for s in &mins {
            put(&mut built, Slot { t: s.t / Q, ..*s });
        }
        quarters = built;
    } else if rec == REC_OLD {
        // Quarters still covered by minutes were measured for as many minutes as exist;
        // about earlier ones nothing is known, so take them as complete.
        let first = mins.iter().map(|s| s.t).max().unwrap_or(0).saturating_sub(N as u32 - 1);
        for q in &mut quarters {
            let n = mins.iter().filter(|s| s.t / Q == q.t).count() as u32;
            q.secs = 60.0 * if q.t * Q >= first && n > 0 { n } else { Q } as f32;
        }
    }
    // Up to 1.1.3 there were no days: build them from the quarters. Those versions ignore
    // the days if they come across them.
    let mut days = if rec == REC { ring() } else { Vec::new() };
    if days.is_empty() {
        days = vec![Slot::default(); DN];
        for s in quarters.iter().filter(|s| s.t != 0) {
            put(&mut days, Slot { t: clock::day((s.t * Q) as u64 * 60), ..*s });
        }
    }
    Some([mins, quarters, days])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;

    const NOW: u32 = 29_700_000;
    const MB: u64 = 1024 * 1024;

    fn sample(bytes: u64, secs: f64) -> Sample {
        Sample { dn_bytes: bytes, dn_rate: if secs > 0.0 { bytes as f64 / secs } else { 0.0 }, secs, ..Default::default() }
    }
    /// 1 MB in every minute of `[from, to]`.
    fn fill(h: &mut History, from: u32, to: u32) {
        for m in from..=to {
            h.add(m as f64 * 60.0, m, &sample(MB, 60.0));
        }
    }
    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netmeter-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("history.bin")
    }

    #[test]
    fn last_24_hours_counts_every_minute() {
        for now in NOW..NOW + 15 {
            let mut h = History::new();
            fill(&mut h, now - 4320, now);
            assert_eq!(h.totals(now - 1439, now + 1).dn, 1440 * MB);
            let v = h.view(2, now, now - 600, now - 3000);
            assert!((v.pts[0].0 - v.pts[30].0).abs() < 1.0, "first bucket is short");
            // Further back, minutes and quarters must join without overlap or hole.
            let from = (now - 4000).div_ceil(Q) * Q;
            assert_eq!(h.totals(from, now + 1).dn, (now + 1 - from) as u64 * MB);
        }
    }

    #[test]
    fn averages_ignore_time_off_and_asleep() {
        let mut h = History::new();
        fill(&mut h, NOW - 600, NOW - 591); // 10 min, then the PC is off
        fill(&mut h, NOW - 20, NOW - 11); // 10 min, then asleep for 10
        h.add(NOW as f64 * 60.0, NOW, &sample(0, 600.0));
        assert_eq!(h.totals(NOW - 1439, NOW + 1).secs, 1200.0);
        assert_eq!(h.session.secs, 1200.0);
    }

    #[test]
    fn live_chart_moves_on_during_sleep_and_stalls() {
        let mut h = History::new();
        for i in 0..SECS {
            h.add(i as f64, NOW, &sample(MB, 1.0));
        }
        h.add(66.0, NOW, &sample(10 * MB, 5.0)); // a 5 s stall at 2 MB/s
        assert_eq!(h.secs.iter().filter(|s| s.0 > 1.5 * MB as f32).count(), 5);
        h.add(28_800.0, NOW + 480, &sample(0, 28_734.0));
        assert!(h.secs.iter().all(|s| s.0 == 0.0));
    }

    #[test]
    fn knows_when_a_selection_scrolls_out() {
        let mut h = History::new();
        for i in 0..SECS {
            h.add(i as f64, NOW, &sample(MB, 1.0));
        }
        assert!(h.holds_secs(20.0));
        for i in SECS..SECS + 30 {
            h.add(i as f64, NOW, &sample(MB, 1.0));
        }
        assert!(!h.holds_secs(20.0));
    }

    #[test]
    fn survives_a_clock_jump() {
        let mut h = History::new();
        fill(&mut h, NOW - 120, NOW - 1);
        h.add((NOW + 2880) as f64 * 60.0, NOW + 2880, &sample(0, 1.0));
        fill(&mut h, NOW, NOW + 29);
        let now = NOW + 29;
        assert!(h.view(1, now, now - 600, now - 3000).pts.iter().all(|p| p.0 > 0.0));
    }

    #[test]
    fn longer_charts_hold_still_between_minutes() {
        let (day, month) = (NOW / 1440 * 1440, NOW / 1440 * 1440 - 9 * 1440);
        let mut h = History::new();
        // A different amount every minute, so any change of bucket edges shows.
        let add = |h: &mut History, m: u32| h.add(m as f64 * 60.0, m, &sample((m as u64 * 7919 % 97) * MB, 1.0));
        for m in month - 3000..NOW {
            add(&mut h, m);
        }
        for now in NOW..NOW + 300 {
            for r in 1..5 {
                let v = h.view(r, now, day, month);
                add(&mut h, now); // the minute in progress
                assert_eq!(h.view(r, now, day, month), v, "range {r}");
                // A minute later, only the last bucket may differ.
                let w = h.view(r, now + 1, day, month);
                if v.dt == w.dt {
                    let off = ((w.t0 - v.t0) / v.dt) as usize;
                    let same = v.pts.len() - 1 - off;
                    assert_eq!(v.pts[off..off + same], w.pts[..same], "range {r}, minute {now}");
                }
                h.mins[now as usize % N] = Slot::default();
                let q = &mut h.quarters[(now / Q) as usize % QN];
                q.dn -= (now as u64 * 7919 % 97) * MB;
            }
            add(&mut h, now);
        }
    }

    #[test]
    fn a_locked_file_is_never_overwritten() {
        let p = file("locked");
        let mut old = History::new();
        fill(&mut old, NOW - 600, NOW - 1);
        old.save(&p);
        disk::finish();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
        let mut h = History::load(&p, NOW);
        assert!(h.unread);
        fill(&mut h, NOW, NOW);
        h.save(&p);
        disk::finish();
        drop(lock);
        assert_eq!(History::load(&p, NOW).totals(NOW - 1439, NOW + 1).dn, 600 * MB);
        h.save(&p); // readable again: old and new are merged
        disk::finish();
        assert_eq!(History::load(&p, NOW).totals(NOW - 1439, NOW + 1).dn, 601 * MB);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn an_unknown_file_is_set_aside() {
        let p = file("unknown");
        fs::write(&p, b"something else").unwrap();
        let mut h = History::load(&p, NOW);
        fill(&mut h, NOW, NOW);
        h.save(&p);
        disk::finish();
        let kept = p.with_file_name(format!("history-unreadable-{NOW}.bin"));
        assert_eq!(fs::read(kept).unwrap(), b"something else");
        assert_eq!(History::load(&p, NOW).totals(NOW, NOW + 1).dn, MB);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn a_month_that_is_over_keeps_its_total() {
        let p = file("months");
        let last = clock::last_month(NOW as u64 * 60);
        let start = (clock::month_start(NOW as u64 * 60) / 60) as u32;
        let mut h = History::new();
        fill(&mut h, start - 3000, start + 100);
        assert_eq!(h.days(last.clone()).dn, 3000 * MB);
        assert_eq!(h.days(last.end..last.end + 1).dn, 101 * MB);
        // Long after the quarter-hours are gone, and across a restart.
        for later in [40 * 1440, 80 * 1440] {
            h.add((start + later) as f64 * 60.0, start + later, &sample(MB, 1.0));
            h.save(&p);
            disk::finish();
            h = History::load(&p, start + later);
            assert_eq!(h.days(last.clone()).dn, 3000 * MB);
        }
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn days_are_made_from_an_older_file() {
        let p = file("days");
        let mut h = History::new();
        fill(&mut h, NOW - 9000, NOW);
        h.save(&p);
        disk::finish();
        // Version 1.1.3 wrote the same file, but without the days at the end.
        let mut data = fs::read(&p).unwrap();
        data.truncate(data.len() - 4 - h.days.iter().filter(|s| s.t != 0).count() * REC);
        fs::write(&p, data).unwrap();
        let old = History::load(&p, NOW);
        let today = clock::day(NOW as u64 * 60);
        for d in today - 7..=today {
            let (a, b) = (h.days(d..d + 1), old.days(d..d + 1));
            assert_eq!((a.dn, a.secs, a.peak_dn), (b.dn, b.secs, b.peak_dn), "{} days ago", today - d);
        }
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn upgrades_version_2_files() {
        // 20 measured minutes, a night off, 10 more; plus one quarter from days ago.
        let mins: Vec<u32> = (NOW - 600..NOW - 580).chain(NOW - 9..=NOW).collect();
        let mut quarters: Vec<(u32, u64)> = vec![((NOW - 5000) / Q, 7 * MB)];
        for m in &mins {
            match quarters.last_mut() {
                Some(q) if q.0 == m / Q => q.1 += MB,
                _ => quarters.push((m / Q, MB)),
            }
        }
        let mut data = MAGIC_V2.to_vec();
        data.extend((NOW - 5000).to_le_bytes());
        for ring in [mins.iter().map(|&m| (m, MB)).collect(), quarters] {
            data.extend((ring.len() as u32).to_le_bytes());
            for (t, dn) in ring {
                data.extend(t.to_le_bytes());
                data.extend(dn.to_le_bytes());
                data.extend([0u8; 16]);
            }
        }
        let p = file("v2");
        fs::write(&p, data).unwrap();
        let day = History::load(&p, NOW).totals(NOW - 1439, NOW + 1);
        assert_eq!((day.dn, day.secs), (30 * MB, 1800.0));
        let all = History::load(&p, NOW + 2000).totals((NOW - 5000) / Q * Q, NOW / Q * Q + Q);
        assert_eq!((all.dn, all.secs), (37 * MB, 1800.0 + 900.0));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }
}
