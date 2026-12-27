//! How much room there is on a disk.

use std::path::Path;

/// Bytes that are free where a folder is or is about to be, if the system tells.
pub(crate) fn free(folder: &Path) -> Option<u64> {
    free_at(folder.ancestors().find(|f| f.is_dir())?)
}

#[cfg(unix)]
// How large these numbers are depends on the system.
#[allow(clippy::unnecessary_cast)]
fn free_at(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: it is a plain set of numbers, for which zeros are fine.
    let mut about: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: both are there until it returns, and the path ends with a zero.
    let is_known = unsafe { libc::statvfs(path.as_ptr(), &raw mut about) } == 0;
    is_known.then(|| about.f_bavail as u64 * about.f_frsize as u64)
}

#[cfg(windows)]
fn free_at(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, none) = (0, std::ptr::null_mut());
    // SAFETY: both are there until it returns, and the path ends with a zero.
    let is_known = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &raw mut free, none, none) } != 0;
    is_known.then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_room_even_for_folders_that_are_not_there_yet() {
        let here = std::env::temp_dir();
        let free = free(&here).expect("the system tells");
        assert!(free > 0);
        assert!(super::free(&here.join("not/there/yet")).is_some());
    }
}
