use std::collections::HashMap;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
};
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

#[derive(Clone, Copy, Debug, Default)]
pub struct SensorSample {
    pub gpu_pct: f32,
    pub gpu_available: bool,
    pub cpu_temp_c: Option<f32>,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
}

pub struct SensorReader {
    query: PDH_HQUERY,
    c_disk_read: Option<PDH_HCOUNTER>,
    c_disk_write: Option<PDH_HCOUNTER>,
    c_gpu_util: Option<PDH_HCOUNTER>,
    c_thermal_hp: Option<PDH_HCOUNTER>,
    c_thermal: Option<PDH_HCOUNTER>,
    gpu_buf: Vec<u8>,
    thermal_buf: Vec<u8>,
    gpu_engine_sums: HashMap<u64, f64>,
    primed: bool,
}

impl SensorReader {
    pub fn new() -> Self {
        let mut reader = Self {
            query: PDH_HQUERY::default(),
            c_disk_read: None,
            c_disk_write: None,
            c_gpu_util: None,
            c_thermal_hp: None,
            c_thermal: None,
            gpu_buf: Vec::new(),
            thermal_buf: Vec::new(),
            gpu_engine_sums: HashMap::with_capacity(16),
            primed: false,
        };

        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut reader.query) == 0 {
                reader.c_disk_read = add_counter(
                    reader.query,
                    w!("\\PhysicalDisk(_Total)\\Disk Read Bytes/sec"),
                );
                reader.c_disk_write = add_counter(
                    reader.query,
                    w!("\\PhysicalDisk(_Total)\\Disk Write Bytes/sec"),
                );
                reader.c_gpu_util = add_counter(
                    reader.query,
                    w!("\\GPU Engine(*)\\Utilization Percentage"),
                );
                reader.c_thermal_hp = add_counter(
                    reader.query,
                    w!("\\Thermal Zone Information(*)\\High Precision Temperature"),
                );
                reader.c_thermal = add_counter(
                    reader.query,
                    w!("\\Thermal Zone Information(*)\\Temperature"),
                );
                // Prime rate-based PDH counters.
                let _ = PdhCollectQueryData(reader.query);
                reader.primed = true;
            }
        }

        reader
    }

    pub fn sample(&mut self) -> SensorSample {
        let mut out = SensorSample::default();

        if !self.query.is_invalid() {
            unsafe {
                let status = PdhCollectQueryData(self.query);
                if status == 0 && self.primed {
                    if let Some(c) = self.c_disk_read {
                        out.disk_read_bps = read_scalar_double(c).unwrap_or(0.0).max(0.0);
                    }
                    if let Some(c) = self.c_disk_write {
                        out.disk_write_bps = read_scalar_double(c).unwrap_or(0.0).max(0.0);
                    }
                    if let Some(c) = self.c_gpu_util
                        && let Some(pct) =
                            read_gpu_utilization(c, &mut self.gpu_buf, &mut self.gpu_engine_sums)
                    {
                        out.gpu_pct = pct;
                        out.gpu_available = true;
                    }
                    if let Some(c) = self.c_thermal_hp {
                        out.cpu_temp_c = read_thermal_zone(c, &mut self.thermal_buf, true);
                    }
                    if out.cpu_temp_c.is_none()
                        && let Some(c) = self.c_thermal
                    {
                        out.cpu_temp_c = read_thermal_zone(c, &mut self.thermal_buf, false);
                    }
                } else {
                    self.primed = true;
                }
            }
        }

        // Fall back to documented user-mode shared memory sensors when ACPI thermal zone is absent.
        if out.cpu_temp_c.is_none() {
            out.cpu_temp_c = read_hwinfo_cpu_temp();
        }
        if out.cpu_temp_c.is_none() {
            out.cpu_temp_c = read_coretemp_cpu_temp();
        }

        out
    }
}

impl Drop for SensorReader {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

unsafe fn add_counter(query: PDH_HQUERY, path: PCWSTR) -> Option<PDH_HCOUNTER> {
    let mut counter = PDH_HCOUNTER::default();
    let status = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut counter) };
    if status == 0 { Some(counter) } else { None }
}

unsafe fn read_scalar_double(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut value = Default::default();
    let status = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) };
    if status == 0 && (value.CStatus == 0 || value.CStatus == 1) {
        let v = unsafe { value.Anonymous.doubleValue };
        if v.is_finite() {
            return Some(v);
        }
    }
    None
}

unsafe fn read_counter_array<'a>(
    counter: PDH_HCOUNTER,
    buf: &'a mut Vec<u8>,
) -> Option<&'a [PDH_FMT_COUNTERVALUE_ITEM_W]> {
    let mut buf_size = buf.len() as u32;
    let mut item_count = 0u32;

    let mut status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut buf_size,
            &mut item_count,
            if buf.is_empty() {
                None
            } else {
                Some(buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W)
            },
        )
    };

    if status == PDH_MORE_DATA {
        let needed = (buf_size as usize).max(std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
        buf.resize(needed + 256, 0);
        buf_size = buf.len() as u32;
        item_count = 0;
        status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                Some(buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            )
        };
    }

    if status != 0 || item_count == 0 {
        return None;
    }

    let ptr = buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W;
    Some(unsafe { std::slice::from_raw_parts(ptr, item_count as usize) })
}

/// Computes headline GPU utilization across `(luid, engtype)` buckets (same method as Task Manager).
unsafe fn read_gpu_utilization(
    counter: PDH_HCOUNTER,
    buf: &mut Vec<u8>,
    sums: &mut HashMap<u64, f64>,
) -> Option<f32> {
    let items = unsafe { read_counter_array(counter, buf)? };
    sums.clear();

    for item in items {
        let val = unsafe { item.FmtValue.Anonymous.doubleValue };
        if !val.is_finite() || val <= 0.0 {
            continue;
        }
        let name_ptr = item.szName.0;
        if name_ptr.is_null() {
            continue;
        }
        let key = unsafe { gpu_bucket_key_utf16(name_ptr) };
        *sums.entry(key).or_insert(0.0) += val;
    }

    let max_sum = sums.values().copied().fold(0.0f64, f64::max);
    Some(max_sum.clamp(0.0, 100.0) as f32)
}

/// Hashes the `luid_..._engtype_...` engine bucket without heap allocation.
/// Instance names look like: `pid_19420_luid_0x00000000_0x00012dc6_phys_0_eng_0_engtype_3d`.
unsafe fn gpu_bucket_key_utf16(ptr: *const u16) -> u64 {
    let mut len = 0usize;
    while len < 256 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };

    // Extract everything starting from "luid_" (skipping "pid_XXXX_"), keeping luid + phys + engtype.
    // Fast FNV-1a over UTF-16 code units, ignoring the `pid_<digits>_` prefix and `_eng_<digits>_` segment.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut i = 0usize;
    // Skip leading `pid_<num>_`
    if slice.len() > 4
        && slice[0] == b'p' as u16
        && slice[1] == b'i' as u16
        && slice[2] == b'd' as u16
        && slice[3] == b'_' as u16
    {
        i = 4;
        while i < slice.len() && slice[i] != b'_' as u16 {
            i += 1;
        }
        if i < slice.len() {
            i += 1;
        }
    }
    while i < slice.len() {
        hash ^= slice[i] as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
        i += 1;
    }
    hash
}

unsafe fn read_thermal_zone(
    counter: PDH_HCOUNTER,
    buf: &mut Vec<u8>,
    high_precision: bool,
) -> Option<f32> {
    let items = unsafe { read_counter_array(counter, buf)? };
    let mut best: Option<f32> = None;

    for item in items {
        let raw = unsafe { item.FmtValue.Anonymous.doubleValue };
        if !raw.is_finite() || raw <= 0.0 {
            continue;
        }
        let celsius = if high_precision {
            raw / 10.0 - 273.15
        } else {
            raw - 273.15
        };
        if (15.0..=115.0).contains(&celsius) {
            let c = celsius as f32;
            best = Some(best.map_or(c, |prev| prev.max(c)));
        }
    }
    best
}

/// Reads CPU temperature from HWiNFO shared memory (`Global\HWiNFO_SENS_SM2`) if HWiNFO is running.
fn read_hwinfo_cpu_temp() -> Option<f32> {
    const HWINFO_MAGIC: u32 = 0x5369_5748; // "HWiS"
    const SENSOR_TYPE_TEMP: u32 = 1;

    for name in [w!("Global\\HWiNFO_SENS_SM2"), w!("HWiNFO_SENS_SM2")] {
        let Ok(handle) = (unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, name) }) else {
            continue;
        };
        let view: MEMORY_MAPPED_VIEW_ADDRESS =
            unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            unsafe {
                let _ = CloseHandle(handle);
            }
            continue;
        }

        let result = unsafe { parse_hwinfo_view(view.Value as *const u8, HWINFO_MAGIC, SENSOR_TYPE_TEMP) };

        unsafe {
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(handle);
        }
        if result.is_some() {
            return result;
        }
    }
    None
}

unsafe fn parse_hwinfo_view(base: *const u8, magic: u32, temp_type: u32) -> Option<f32> {
    // HWiNFO_SENSORS_SHARED_MEM2 header (packed):
    // 0: dwSignature (u32), 4: dwVersion (u32), 8: dwRevision (u32), 12: poll_time (i64)
    // 20: dwOffsetOfSensorSection (u32), 24: dwSizeOfSensorElement (u32), 28: dwNumSensorElements (u32)
    // 32: dwOffsetOfReadingSection (u32), 36: dwSizeOfReadingElement (u32), 40: dwNumReadingElements (u32)
    let read_u32 = |off: usize| -> u32 {
        let ptr = unsafe { base.add(off) as *const u32 };
        unsafe { ptr.read_unaligned() }
    };
    let read_f64 = |off: usize| -> f64 {
        let ptr = unsafe { base.add(off) as *const f64 };
        unsafe { ptr.read_unaligned() }
    };

    if read_u32(0) != magic {
        return None;
    }

    let reading_off = read_u32(32) as usize;
    let reading_size = read_u32(36) as usize;
    let reading_count = read_u32(40) as usize;
    if reading_size < 316 || reading_count == 0 || reading_count > 4096 {
        return None;
    }

    let mut best: Option<(u8, f32)> = None;
    for i in 0..reading_count {
        let entry = reading_off + i * reading_size;
        let r_type = read_u32(entry);
        if r_type != temp_type {
            continue;
        }
        // LabelUser starts at offset 12+128 = 140 (128 bytes ASCII)
        // LabelOrig starts at offset 12 (128 bytes ASCII)
        // Value (f64) is at offset 12 + 128 + 128 + 16 = 284
        let val = read_f64(entry + 284);
        if !(15.0..=115.0).contains(&val) {
            continue;
        }
        let label_bytes = unsafe { std::slice::from_raw_parts(base.add(entry + 12), 128) };
        let len = label_bytes.iter().position(|&b| b == 0).unwrap_or(128);
        let label = std::str::from_utf8(&label_bytes[..len])
            .unwrap_or("")
            .to_ascii_lowercase();

        let priority = if label.contains("tctl/tdie") {
            1
        } else if label.contains("cpu package") || label.contains("cpu die") {
            2
        } else if label.contains("core max") {
            3
        } else if label.contains("cpu") {
            4
        } else {
            continue;
        };

        if best.is_none_or(|(p, _)| priority < p) {
            best = Some((priority, val as f32));
            if priority == 1 {
                break;
            }
        }
    }

    best.map(|(_, t)| t)
}

/// Reads CPU temperature from Core Temp shared memory if Core Temp is running.
fn read_coretemp_cpu_temp() -> Option<f32> {
    for name in [w!("CoreTempMappingObject"), w!("Global\\CoreTempMappingObject")] {
        let Ok(handle) = (unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, name) }) else {
            continue;
        };
        let view: MEMORY_MAPPED_VIEW_ADDRESS =
            unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            unsafe {
                let _ = CloseHandle(handle);
            }
            continue;
        }

        let temp = unsafe {
            let base = view.Value as *const u8;
            // CORE_TEMP_SHARED_DATA layout:
            // 0: uiLoad[256] (1024 bytes)
            // 1024: uiTjMax[128] (512 bytes)
            // 1536: uiCoreCnt (u32), 1540: uiCPUCnt (u32)
            // 1544: fTemp[256] (1024 bytes)
            // 2568: fVID (f32), 2572: fCPUSpeed (f32), 2576: fFSBSpeed (f32), 2580: fMultipier (f32)
            // 2584: sCPUName[100] (100 bytes), 2684: ucFahrenheit (u8)
            let core_cnt = (base.add(1536) as *const u32).read_unaligned() as usize;
            let cpu_cnt = (base.add(1540) as *const u32).read_unaligned() as usize;
            let total_cores = core_cnt.saturating_mul(cpu_cnt.max(1)).clamp(1, 256);
            let fahrenheit = *base.add(2684) != 0;
            let mut max_c: Option<f32> = None;
            for i in 0..total_cores {
                let raw = (base.add(1544 + i * 4) as *const f32).read_unaligned();
                let c = if fahrenheit {
                    (raw - 32.0) * 5.0 / 9.0
                } else {
                    raw
                };
                if c.is_finite() && (15.0..=115.0).contains(&c) {
                    max_c = Some(max_c.map_or(c, |p| p.max(c)));
                }
            }
            max_c
        };

        unsafe {
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(handle);
        }
        if temp.is_some() {
            return temp;
        }
    }
    None
}
