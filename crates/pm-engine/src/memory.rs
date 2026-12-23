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
