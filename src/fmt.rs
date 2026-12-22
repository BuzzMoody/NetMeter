//! Human-friendly formatting of rates and sizes.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Units {
    Bytes,
    Bits,
}

const BYTE_UNITS: [&str; 4] = ["KB/s", "MB/s", "GB/s", "TB/s"];
const BIT_UNITS: [&str; 4] = ["Kbps", "Mbps", "Gbps", "Tbps"];

pub fn unit_names(u: Units) -> &'static [&'static str; 4] {
    match u {
        Units::Bytes => &BYTE_UNITS,
        Units::Bits => &BIT_UNITS,
    }
}

/// (divisor for unit index 0, step between units)
fn base(u: Units) -> (f64, f64) {
    match u {
        Units::Bytes => (1024.0, 1024.0),
        Units::Bits => (1000.0 / 8.0, 1000.0),
    }
}

fn pick(bps: f64, u: Units) -> (f64, usize) {
    let (d0, step) = base(u);
    let mut v = bps.max(0.0) / d0;
    let mut i = 0;
    while v >= 999.5 && i < 3 {
        v /= step;
        i += 1;
    }
    (v, i)
}

/// Splits a rate (bytes/second) into a number and a unit: ("52.3", "MB/s").
/// At most three significant digits so the readout never jitters in width.
pub fn rate(bps: f64, u: Units) -> (String, &'static str) {
    let (v, i) = pick(bps, u);
    (num(v), unit_names(u)[i])
}

pub fn rate_str(bps: f64, u: Units) -> String {
    let (n, unit) = rate(bps, u);
    format!("{n} {unit}")
}

fn num(v: f64) -> String {
    if v < 0.05 {
        "0".into()
    } else if v < 99.95 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// Byte totals: "1.24 GB", "312 MB".
pub fn size(bytes: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else if v < 10.0 {
        format!("{v:.2} {}", U[i])
    } else if v < 100.0 {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.0} {}", U[i])
    }
}

/// "120 MB" → ("120", "MB"), for big-number layouts.
pub fn size_parts(bytes: u64) -> (String, String) {
    let s = size(bytes);
    match s.split_once(' ') {
        Some((n, u)) => (n.to_string(), u.to_string()),
        None => (s, String::new()),
    }
}

/// "45 s", "12 min", "9 h 52 min", "3 days 4 h".
pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{m} min")
    } else if d == 0 {
        if m == 0 { format!("{h} h") } else { format!("{h} h {m} min") }
    } else {
        let days = if d == 1 { "day" } else { "days" };
        if h == 0 { format!("{d} {days}") } else { format!("{d} {days} {h} h") }
    }
}

/// Rounds a rate up to a "nice" axis maximum (1, 2, 5 × 10ⁿ in display units).
/// Returns the value in bytes/second and its label.
pub fn nice_ceil(bps: f64, u: Units) -> (f64, String) {
    let (d0, step) = base(u);
    let floor = d0; // never below "1 KB/s" / "8 Kbps"-ish
    let (v, mut i) = pick(bps.max(floor), u);
    let exp = 10f64.powf(v.log10().floor());
    let f = v / exp;
    let nf = if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    let mut nv = nf * exp;
    if nv >= 1000.0 && i < 3 {
        i += 1;
        nv = 1.0;
    }
    let factor = d0 * step.powi(i as i32);
    let label = format!("{} {}", trim_num(nv), unit_names(u)[i]);
    (nv * factor, label)
}

fn trim_num(v: f64) -> String {
    if v.fract().abs() < 1e-9 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}
