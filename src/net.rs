//! Interface counters via `GetIfTable2` (64-bit octet counters, no WMI, no PDH).

use std::collections::HashMap;
use std::time::Instant;

use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, MediaConnectStateConnected};

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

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
                up: r.OperStatus == IfOperStatusUp && r.MediaConnectState == MediaConnectStateConnected,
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
    last: HashMap<u64, (u64, u64)>,
    t: Option<Instant>,
}

impl Sampler {
    /// `sel` = a specific interface LUID, or `None` for automatic
    /// (sum of all connected physical adapters — tunnels such as Tailscale or VPNs
    /// are excluded because their traffic already flows through a physical NIC).
    pub fn sample(&mut self, sel: Option<u64>) -> Sample {
        let ifs = list();
        let now = Instant::now();
        let dt = self.t.map(|t| (now - t).as_secs_f64()).unwrap_or(0.0);
        self.t = Some(now);

        let manual = sel.filter(|l| ifs.iter().any(|i| i.luid == *l));
        let chosen: Vec<&Iface> = match manual {
            Some(l) => ifs.iter().filter(|i| i.luid == l).collect(),
            None => ifs.iter().filter(|i| i.hw && i.up).collect(),
        };

        let mut s = Sample { secs: dt, ..Default::default() };
        for i in &chosen {
            if let Some(&(rx, tx)) = self.last.get(&i.luid) {
                // Counters can reset (driver reload, resume); never go negative.
                s.dn_bytes += i.rx.saturating_sub(rx);
                s.up_bytes += i.tx.saturating_sub(tx);
            }
        }
        self.last = ifs.iter().map(|i| (i.luid, (i.rx, i.tx))).collect();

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
        s
    }
}
