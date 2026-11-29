//! CPU, memory, battery and clock readings on macOS: the Mach host statistics, IOKit's power
//! sources and the C library's local time.

use std::ffi::c_void;

use super::cf::{self, Cf};
use super::ffi::{IOPSCopyPowerSourcesInfo, IOPSCopyPowerSourcesList, IOPSGetPowerSourceDescription};
use crate::sysinfo::LocalTime;

const HOST_CPU_LOAD_INFO: i32 = 3;
const HOST_VM_INFO64: i32 = 4;
const CPU_STATE_USER: usize = 0;
const CPU_STATE_SYSTEM: usize = 1;
const CPU_STATE_IDLE: usize = 2;
const CPU_STATE_NICE: usize = 3;

/// `vm_statistics64` from <mach/vm_statistics.h>, as `host_statistics64(HOST_VM_INFO64)`
/// fills it.
#[repr(C)]
#[derive(Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

unsafe extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn host_page_size(host: u32, size: *mut usize) -> i32;
}

/// CPU time since boot, all cores: (idle, total), in clock ticks.
pub fn cpu_times() -> Option<(u64, u64)> {
    let mut ticks = [0u32; 4];
    let mut count = ticks.len() as u32;
    let r = unsafe { host_statistics(mach_host_self(), HOST_CPU_LOAD_INFO, ticks.as_mut_ptr() as *mut i32, &mut count) };
    if r != 0 {
        return None;
    }
    let t = |i: usize| ticks[i] as u64;
    Some((t(CPU_STATE_IDLE), t(CPU_STATE_USER) + t(CPU_STATE_SYSTEM) + t(CPU_STATE_IDLE) + t(CPU_STATE_NICE)))
}

fn total_memory() -> u64 {
    let mut v = 0u64;
    let mut len = std::mem::size_of::<u64>();
    let r = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), &mut v as *mut u64 as *mut c_void, &mut len, std::ptr::null_mut(), 0) };
    if r == 0 { v } else { 0 }
}

/// Physical memory in use, percent (0 if it can't be read): what Activity Monitor calls
/// "memory used", app memory (active and inactive anonymous pages, less purgeable), wired
/// and compressed.
pub fn memory_load() -> u32 {
    let mut vm = VmStatistics64::default();
    let mut count = (std::mem::size_of::<VmStatistics64>() / std::mem::size_of::<i32>()) as u32;
    let mut page = 0usize;
    let host = unsafe { mach_host_self() };
    if unsafe { host_statistics64(host, HOST_VM_INFO64, &mut vm as *mut VmStatistics64 as *mut i32, &mut count) } != 0
        || unsafe { host_page_size(host, &mut page) } != 0
    {
        return 0;
    }
    let total = total_memory();
    let app = (vm.internal_page_count as u64).saturating_sub(vm.purgeable_count as u64);
    let used = (app + vm.wire_count as u64 + vm.compressor_page_count as u64) * page as u64;
    used_percent(used, total)
}

fn used_percent(used: u64, total: u64) -> u32 {
    if total == 0 { 0 } else { (used.min(total) * 100 / total) as u32 }
}

/// (percent, charging); None on Macs without a battery. "Charging" means on the charger, as on
/// Windows (plugged in and full counts).
pub fn battery() -> Option<(u32, bool)> {
    let blob = Cf::owned(unsafe { IOPSCopyPowerSourcesInfo() })?;
    let list = Cf::owned(unsafe { IOPSCopyPowerSourcesList(blob.ptr()) })?;
    let (cur, max, state) = (cf::string("Current Capacity"), cf::string("Max Capacity"), cf::string("Power Source State"));
    let kind = cf::string("Type");
    for ps in list.array() {
        let Some(desc) = Cf::retained(unsafe { IOPSGetPowerSourceDescription(blob.ptr(), ps.ptr()) }) else { continue };
        if desc.get(kind.ptr()).and_then(|t| t.string()).as_deref() != Some("InternalBattery") {
            continue;
        }
        let c = desc.get(cur.ptr()).and_then(|v| v.i64())?;
        let m = desc.get(max.ptr()).and_then(|v| v.i64()).filter(|m| *m > 0)?;
        let on_ac = desc.get(state.ptr()).and_then(|v| v.string()).as_deref() == Some("AC Power");
        return Some(((c * 100 / m).clamp(0, 100) as u32, on_ac));
    }
    None
}

pub fn local_time() -> LocalTime {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return LocalTime { year: 1970, month: 1, day_of_week: 4, day: 1, hour: 0, minute: 0, second: 0, millis: 0 };
    }
    LocalTime {
        year: (tm.tm_year + 1900) as u16,
        month: (tm.tm_mon + 1) as u16,
        day_of_week: tm.tm_wday as u16,
        day: tm.tm_mday as u16,
        hour: tm.tm_hour as u16,
        minute: tm.tm_min as u16,
        second: tm.tm_sec as u16,
        millis: now.subsec_millis() as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_ticks_add_up() {
        let (idle, total) = cpu_times().expect("host_statistics");
        assert!(total > 0 && idle <= total);
    }

    #[test]
    fn memory_is_a_percentage() {
        assert!(total_memory() > 0);
        let m = memory_load();
        assert!((1..=100).contains(&m), "{m}");
        assert_eq!(used_percent(5, 0), 0);
        assert_eq!(used_percent(50, 200), 25);
        assert_eq!(used_percent(300, 200), 100);
    }

    #[test]
    fn local_time_is_sane() {
        let t = local_time();
        assert!(t.year >= 2024 && (1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.day_of_week < 7 && t.hour < 24);
    }
}
