//! Keeps the computer from falling asleep, and the app at full speed, while it
//! works on something that nobody wants to sit and wait for. That ends as soon as
//! this is dropped, or the app is gone. The screen may still turn off.

#[cfg(target_os = "macos")]
pub struct Awake(
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
);

#[cfg(target_os = "macos")]
impl Awake {
    pub fn new(why: &str) -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
        // Without this, macOS also slows down apps that nobody is looking at.
        let options = NSActivityOptions::UserInitiated;
        let why = NSString::from_str(why);
        Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &why))
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: this is what beginning it returned, and it ends only once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.0) }
    }
}

#[cfg(windows)]
pub struct Awake;

#[cfg(windows)]
impl Awake {
    pub fn new(_why: &str) -> Self {
        use windows_sys::Win32::System::Power as power;
        // SAFETY: takes only a number. It counts for the thread that calls it, which
        // is the one with the window, both here and when it ends.
        unsafe {
            power::SetThreadExecutionState(power::ES_CONTINUOUS | power::ES_SYSTEM_REQUIRED);
        }
        Self
    }
}

#[cfg(windows)]
impl Drop for Awake {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Power as power;
        // SAFETY: as above.
        unsafe {
            power::SetThreadExecutionState(power::ES_CONTINUOUS);
        }
    }
}

/// Holds a small program for as long as it is needed. Systems without it go to
/// sleep as usual.
#[cfg(not(any(target_os = "macos", windows)))]
pub struct Awake(Option<std::process::Child>);

#[cfg(not(any(target_os = "macos", windows)))]
impl Awake {
    pub fn new(why: &str) -> Self {
        use std::process::{Command, Stdio};
        // `cat` ends when its input does, so also when this app has crashed.
        let child = Command::new("systemd-inhibit")
            .args(["--what=idle:sleep", "--who=PhotoMagic", &format!("--why={why}"), "cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        Self(child.ok())
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            // Its input ends here, which makes it stop.
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}
