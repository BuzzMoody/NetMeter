//! Interface counters via `GetIfTable2` and `GetIfEntry2` (64-bit octet counters, no WMI,
//! no PDH).
//!
//! Windows lists dozens of interfaces, most of them filters and tunnels nobody uses, so the
//! whole list is only read when it may have changed. In between, only the adapters in use
//! are.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, MediaConnectStateConnected};
use windows::Win32::Networking::WinSock::AF_UNSPEC;

/// Read the whole list this often, even if Windows hasn't announced a change.
const LIST_EVERY: Duration = Duration::from_secs(5);

/// Windows announced a change to the network interfaces.
static CHANGED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn changed(_context: *const c_void, _row: *const MIB_IPINTERFACE_ROW, _kind: MIB_NOTIFICATION_TYPE) {
    CHANGED.store(true, Ordering::Relaxed);
}

#[derive(Clone, Debug)]
pub struct Iface {
    pub luid: u64,
    pub name: String,
    pub desc: String,
    /// A real NIC (Ethernet, Wi-Fi, WWAN) rather than a tunnel/virtual adapter.
    pub hw: bool,
    pub up: bool,
    pub rx: u64,
    pub tx: u64,
}

fn wstr(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn is_up(r: &MIB_IF_ROW2) -> bool {
    r.OperStatus == IfOperStatusUp && r.MediaConnectState == MediaConnectStateConnected
}

/// Every non-filter, non-loopback interface.
pub fn list() -> Vec<Iface> {
    let mut out = Vec::new();
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return out;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        for r in rows {
            // Bitfield: HardwareInterface:1, FilterInterface:1, ConnectorPresent:1, ...
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let hw = flags & 0b001 != 0;
            let filter = flags & 0b010 != 0;
            if filter || r.Type == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            out.push(Iface {
                luid: r.InterfaceLuid.Value,
                name: wstr(&r.Alias),
                desc: wstr(&r.Description),
                hw,
                up: is_up(r),
                rx: r.InOctets,
                tx: r.OutOctets,
            });
        }
        FreeMibTable(table as *const _);
    }
    out
}

/// Interfaces worth offering in the menu: up, and either physical or carrying traffic.
pub fn selectable() -> Vec<Iface> {
    let mut v: Vec<Iface> = list().into_iter().filter(|i| i.up && (i.hw || i.rx + i.tx > 0)).collect();
    v.sort_by(|a, b| b.hw.cmp(&a.hw).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v.dedup_by_key(|i| i.luid);
    v
}

#[derive(Default, Clone)]
pub struct Sample {
    pub dn_rate: f64,
    pub up_rate: f64,
    pub dn_bytes: u64,
    pub up_bytes: u64,
    /// Seconds since the previous sample (0 for the first). Includes time asleep.
    pub secs: f64,
    pub title: String,
    pub sub: String,
}

#[derive(Default)]
pub struct Sampler {
    /// All interfaces, as of the last time the whole list was read. The counters of those
    /// in use are newer.
    ifs: Vec<Iface>,
    listed: Option<Instant>,
    sel: Option<u64>,
    /// Counters to count on from.
    last: HashMap<u64, (u64, u64)>,
    t: Option<Instant>,
}

impl Iface {
    /// Reads its counters again. False if it's gone, or was connected or disconnected.
    fn refresh(&mut self) -> bool {
        let mut r = MIB_IF_ROW2::default();
        r.InterfaceLuid.Value = self.luid;
        if unsafe { GetIfEntry2(&mut r) }.is_err() || is_up(&r) != self.up {
            return false;
        }
        (self.rx, self.tx) = (r.InOctets, r.OutOctets);
        true
    }
}

impl Sampler {
    /// Whether the interface with this LUID counts.
    fn uses(&self, i: &Iface) -> bool {
        match self.sel {
            Some(luid) => i.luid == luid,
            None => i.hw && i.up,
        }
    }

    /// Brings `ifs` up to date. True if that took the whole list.
    fn read(&mut self, sel: Option<u64>) -> bool {
        if self.listed.is_none() {
            let mut handle = HANDLE::default(); // for as long as we run
            let _ = unsafe { NotifyIpInterfaceChange(AF_UNSPEC, Some(changed), None, false, &mut handle) };
        }
        let mut list_all = CHANGED.swap(false, Ordering::Relaxed);
        list_all |= sel != self.sel || self.listed.map_or(true, |t| t.elapsed() >= LIST_EVERY);
        self.sel = sel;
        if !list_all {
            let mut ifs = std::mem::take(&mut self.ifs);
            let mut used = ifs.iter_mut().filter(|i| self.uses(i)).peekable();
            // With none in use, one may appear any moment.
            list_all = used.peek().is_none() || !used.all(|i| i.refresh());
            self.ifs = ifs;
        }
        if list_all {
            self.ifs = list();
            self.listed = Some(Instant::now());
        }
        list_all
    }

    /// `sel` = a specific interface LUID, or `None` for automatic
    /// (sum of all connected physical adapters — tunnels such as Tailscale or VPNs
    /// are excluded because their traffic already flows through a physical NIC).
    pub fn sample(&mut self, sel: Option<u64>) -> Sample {
        let all = self.read(sel);
        let now = Instant::now();
        let dt = self.t.map(|t| (now - t).as_secs_f64()).unwrap_or(0.0);
        self.t = Some(now);

        let manual = sel.filter(|l| self.ifs.iter().any(|i| i.luid == *l));
        if manual.is_none() {
            self.sel = None; // it isn't there: automatic until it is
        }
        let chosen: Vec<&Iface> = self.ifs.iter().filter(|i| self.uses(i)).collect();

        let mut s = Sample { secs: dt, ..Default::default() };
        for i in &chosen {
            if let Some(&(rx, tx)) = self.last.get(&i.luid) {
                // Counters can reset (driver reload, resume); never go negative.
                s.dn_bytes += i.rx.saturating_sub(rx);
                s.up_bytes += i.tx.saturating_sub(tx);
            }
        }
        // What wasn't read just now is out of date, unless it's down: then it can't count.
        let known = self.ifs.iter().filter(|i| all || !i.up || self.uses(i));
        let last = known.map(|i| (i.luid, (i.rx, i.tx))).collect();

        if dt > 0.05 {
            s.dn_rate = s.dn_bytes as f64 / dt;
            s.up_rate = s.up_bytes as f64 / dt;
        }

        s.title = match chosen.len() {
            0 => "Not connected".into(),
            _ => chosen.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(" + "),
        };
        s.sub = match (manual, chosen.len()) {
            (Some(_), _) => chosen.first().map(|i| i.desc.clone()).unwrap_or_default(),
            (None, 0) => "Automatic".into(),
            (None, 1) => format!("Automatic · {}", chosen[0].desc),
            (None, n) => format!("Automatic · {n} adapters"),
        };
        self.last = last;
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a check: prints what reading the counters costs.
    /// `cargo test --release cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sample_cost() {
        let time = |what: &str, f: &mut dyn FnMut()| {
            let t = Instant::now();
            for _ in 0..500 {
                f();
            }
            println!("{what:26}{:.3} ms", t.elapsed().as_secs_f64() * 1e3 / 500.0);
        };
        let mut s = Sampler::default();
        s.sample(None);
        println!("{} interfaces, {} in use", s.ifs.len(), s.ifs.iter().filter(|i| s.uses(i)).count());
        time("the whole list", &mut || drop(list()));
        time("a sample from it", &mut || {
            s.listed = Instant::now().checked_sub(LIST_EVERY);
            s.sample(None);
        });
        time("a sample of those in use", &mut || {
            s.listed = Some(Instant::now());
            s.sample(None);
        });
    }
}
