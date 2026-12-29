use crate::sensors::SensorReader;
use std::collections::HashMap;
use std::time::Instant;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

pub const HISTORY_LEN: usize = 48;

#[derive(Clone, Debug)]
pub struct RingBuffer {
    data: [f32; HISTORY_LEN],
    head: usize,
    filled: usize,
}

impl Default for RingBuffer {
    fn default() -> Self {
        Self {
            data: [0.0; HISTORY_LEN],
            head: 0,
            filled: 0,
        }
    }
}

impl RingBuffer {
    pub fn push(&mut self, value: f32) {
        self.data[self.head] = value;
        self.head = (self.head + 1) % HISTORY_LEN;
        if self.filled < HISTORY_LEN {
            self.filled += 1;
        }
    }

    /// Writes samples oldest-to-newest into `out`, returning the count written.
    pub fn ordered(&self, out: &mut [f32; HISTORY_LEN]) -> usize {
        if self.filled == 0 {
            return 0;
        }
        let start = if self.filled < HISTORY_LEN {
            0
        } else {
            self.head
        };
        for i in 0..self.filled {
            out[i] = self.data[(start + i) % HISTORY_LEN];
        }
        self.filled
    }

    pub fn max_value(&self) -> f32 {
        let mut max = 0.0f32;
        for i in 0..self.filled {
            if self.data[i] > max {
                max = self.data[i];
            }
        }
        max
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cpu_pct: f32,
    pub cpu_temp_c: Option<f32>,
    pub gpu_pct: f32,
    pub gpu_available: bool,
    pub mem_pct: f32,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub net_up_bps: f64,
    pub net_down_bps: f64,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
}

#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

#[derive(Clone, Copy)]
struct NetCounters {
    in_octets: u64,
    out_octets: u64,
}

pub struct MetricsCollector {
    prev_cpu: Option<CpuTimes>,
    prev_net: HashMap<u64, NetCounters>,
    prev_net_time: Option<Instant>,
    sensors: SensorReader,
    pub current: Snapshot,
    pub cpu_hist: RingBuffer,
    pub gpu_hist: RingBuffer,
    pub mem_hist: RingBuffer,
    pub up_hist: RingBuffer,
    pub down_hist: RingBuffer,
}

impl MetricsCollector {
    pub fn new() -> Self {
        let mut collector = Self {
            prev_cpu: read_cpu_times(),
            prev_net: HashMap::new(),
            prev_net_time: None,
            sensors: SensorReader::new(),
            current: Snapshot::default(),
            cpu_hist: RingBuffer::default(),
            gpu_hist: RingBuffer::default(),
            mem_hist: RingBuffer::default(),
            up_hist: RingBuffer::default(),
            down_hist: RingBuffer::default(),
        };
        // Prime network counters and initial memory snapshot without spiking speeds.
        if let Some(counters) = read_net_counters() {
            collector.prev_net = counters;
            collector.prev_net_time = Some(Instant::now());
        }
        if let Some((pct, used, total)) = read_memory() {
            collector.current.mem_pct = pct;
            collector.current.mem_used_bytes = used;
            collector.current.mem_total_bytes = total;
            collector.mem_hist.push(pct);
        }
        collector
    }

    pub fn sample(&mut self) -> &Snapshot {
        if let Some(now_cpu) = read_cpu_times() {
            if let Some(prev) = self.prev_cpu {
                self.current.cpu_pct = calc_cpu_pct(prev, now_cpu);
                self.cpu_hist.push(self.current.cpu_pct);
            }
            self.prev_cpu = Some(now_cpu);
        }

        if let Some((pct, used, total)) = read_memory() {
            self.current.mem_pct = pct;
            self.current.mem_used_bytes = used;
            self.current.mem_total_bytes = total;
            self.mem_hist.push(pct);
        }

        let sensor = self.sensors.sample();
        self.current.gpu_available = sensor.gpu_available;
        if sensor.gpu_available {
            self.current.gpu_pct = sensor.gpu_pct;
            self.gpu_hist.push(sensor.gpu_pct);
        }
        self.current.cpu_temp_c = sensor.cpu_temp_c;
        self.current.disk_read_bps = sensor.disk_read_bps;
        self.current.disk_write_bps = sensor.disk_write_bps;

        let now = Instant::now();
        if let Some(now_net) = read_net_counters() {
            if let Some(prev_time) = self.prev_net_time {
                let dt = now.duration_since(prev_time).as_secs_f64();
                if dt > 0.05 {
                    let mut delta_in = 0u64;
                    let mut delta_out = 0u64;
                    for (&luid, &cur) in &now_net {
                        if let Some(&prev) = self.prev_net.get(&luid) {
                            delta_in = delta_in.saturating_add(cur.in_octets.saturating_sub(prev.in_octets));
                            delta_out =
                                delta_out.saturating_add(cur.out_octets.saturating_sub(prev.out_octets));
                        }
                    }
                    self.current.net_down_bps = delta_in as f64 / dt;
                    self.current.net_up_bps = delta_out as f64 / dt;
                    self.down_hist.push(self.current.net_down_bps as f32);
                    self.up_hist.push(self.current.net_up_bps as f32);
                }
            }
            self.prev_net = now_net;
            self.prev_net_time = Some(now);
        }

        &self.current
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_cpu_times() -> Option<CpuTimes> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
    }
    Some(CpuTimes {
        idle: filetime_to_u64(idle),
        kernel: filetime_to_u64(kernel),
        user: filetime_to_u64(user),
    })
}

fn calc_cpu_pct(prev: CpuTimes, cur: CpuTimes) -> f32 {
    let idle = cur.idle.saturating_sub(prev.idle);
    let kernel = cur.kernel.saturating_sub(prev.kernel);
    let user = cur.user.saturating_sub(prev.user);
    // On Windows, kernel time includes idle time.
    let total = kernel.saturating_add(user);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(idle);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

fn read_memory() -> Option<(f32, u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe {
        GlobalMemoryStatusEx(&mut status).ok()?;
    }
    let total = status.ullTotalPhys;
    let used = total.saturating_sub(status.ullAvailPhys);
    let pct = if total > 0 {
        (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };
    Some((pct, used, total))
}

fn is_countable_interface(row: &MIB_IF_ROW2) -> bool {
    if row.OperStatus != IfOperStatusUp {
        return false;
    }
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK || row.Type == IF_TYPE_TUNNEL {
        return false;
    }
    // Skip NDIS filter interfaces (WFP, QoS, Hyper-V lightweight filters) to avoid double counting.
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    let is_filter = (flags & 0x02) != 0;
    if is_filter {
        return false;
    }
    // Prefer real hardware interfaces; also allow common virtual NICs (WSL/VPN) only if not filters.
    let is_hardware = (flags & 0x01) != 0;
    if is_hardware {
        return true;
    }
    // Exclude Windows pseudo-adapters that mirror physical traffic (e.g. Microsoft Wi-Fi Direct Virtual Adapter
    // when not carrying unique traffic, or zero-traffic stub adapters).
    let desc_len = row
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(row.Description.len());
    let desc = String::from_utf16_lossy(&row.Description[..desc_len]).to_ascii_lowercase();
    if desc.contains("wfp")
        || desc.contains("filter")
        || desc.contains("qos")
        || desc.contains("pseudo")
        || desc.contains("teredo")
        || desc.contains("isatap")
        || desc.contains("6to4")
        || desc.contains("kernel debug")
        || desc.contains("wan miniport")
    {
        return false;
    }
    true
}

fn read_net_counters() -> Option<HashMap<u64, NetCounters>> {
    unsafe {
        let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table_ptr).is_err() || table_ptr.is_null() {
            return None;
        }
        let num = (*table_ptr).NumEntries as usize;
        let rows_ptr = (*table_ptr).Table.as_ptr();
        let rows = std::slice::from_raw_parts(rows_ptr, num);

        let mut map = HashMap::with_capacity(8);
        for row in rows {
            if is_countable_interface(row) {
                map.insert(
                    row.InterfaceLuid.Value,
                    NetCounters {
                        in_octets: row.InOctets,
                        out_octets: row.OutOctets,
                    },
                );
            }
        }
        FreeMibTable(table_ptr as *const _);
        Some(map)
    }
}

pub fn format_speed(bps: f64) -> String {
    if bps < 1024.0 {
        format!("{:.0} B/s", bps.max(0.0))
    } else if bps < 1024.0 * 1024.0 {
        let kb = bps / 1024.0;
        if kb < 100.0 {
            format!("{kb:.1} KB/s")
        } else {
            format!("{kb:.0} KB/s")
        }
    } else if bps < 1024.0 * 1024.0 * 1024.0 {
        let mb = bps / (1024.0 * 1024.0);
        if mb < 10.0 {
            format!("{mb:.2} MB/s")
        } else if mb < 100.0 {
            format!("{mb:.1} MB/s")
        } else {
            format!("{mb:.0} MB/s")
        }
    } else {
        format!("{:.2} GB/s", bps / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_speed_short(bps: f64) -> String {
    if bps < 1024.0 {
        format!("{:.0}B", bps.max(0.0))
    } else if bps < 1024.0 * 1024.0 {
        format!("{:.0}K", bps / 1024.0)
    } else if bps < 1024.0 * 1024.0 * 1024.0 {
        let mb = bps / (1024.0 * 1024.0);
        if mb < 10.0 {
            format!("{mb:.1}M")
        } else {
            format!("{mb:.0}M")
        }
    } else {
        format!("{:.1}G", bps / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_gb_pair(used: u64, total: u64) -> String {
    let gib = 1024.0 * 1024.0 * 1024.0;
    let u = used as f64 / gib;
    let t = total as f64 / gib;
    format!("{u:.1}/{t:.0}G")
}

pub fn format_temp(temp_c: Option<f32>) -> String {
    match temp_c {
        Some(t) => format!("{:.0}°C", t.round()),
        None => "--°C".to_string(),
    }
}

pub fn format_temp_short(temp_c: Option<f32>) -> String {
    match temp_c {
        Some(t) => format!("{:.0}°", t.round()),
        None => "--°".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_pct_handles_kernel_includes_idle() {
        let prev = CpuTimes {
            idle: 100,
            kernel: 200,
            user: 50,
        };
        let cur = CpuTimes {
            idle: 175,
            kernel: 300,
            user: 150,
        };
        // total = 100 + 100 = 200, idle = 75, busy = 125 -> 62.5%
        let pct = calc_cpu_pct(prev, cur);
        assert!((pct - 62.5).abs() < 0.01);
    }

    #[test]
    fn ring_buffer_orders_oldest_to_newest() {
        let mut rb = RingBuffer::default();
        for i in 0..(HISTORY_LEN + 3) {
            rb.push(i as f32);
        }
        let mut out = [0.0f32; HISTORY_LEN];
        let n = rb.ordered(&mut out);
        assert_eq!(n, HISTORY_LEN);
        assert_eq!(out[0], 3.0);
        assert_eq!(out[HISTORY_LEN - 1], (HISTORY_LEN + 2) as f32);
    }

    #[test]
    fn speed_formatting() {
        assert_eq!(format_speed(0.0), "0 B/s");
        assert_eq!(format_speed(512.0), "512 B/s");
        assert_eq!(format_speed(12.3 * 1024.0), "12.3 KB/s");
        assert_eq!(format_speed(150.0 * 1024.0), "150 KB/s");
        assert_eq!(format_speed(2.34 * 1024.0 * 1024.0), "2.34 MB/s");
        assert_eq!(format_speed(18.7 * 1024.0 * 1024.0), "18.7 MB/s");
        assert_eq!(format_speed_short(12.0 * 1024.0), "12K");
        assert_eq!(format_speed_short(1.5 * 1024.0 * 1024.0), "1.5M");
    }
}
