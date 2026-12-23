/// Memory charged to this process in megabytes, including GPU memory where the
/// system reports it. On a Mac this is the figure Activity Monitor shows.
pub fn memory_in_use_mb() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the call fills in a struct of the size its version implies.
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                (&raw mut info).cast(),
            )
        };
        (ok == 0).then_some(info.ri_phys_footprint / (1024 * 1024))
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// Asks the system to take back memory that has been freed. macOS otherwise
/// keeps it charged to us for a long time after large photos have been closed.
pub fn release_freed_memory() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: a null zone means all of them, and a goal of 0 as much as possible.
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    }
}
