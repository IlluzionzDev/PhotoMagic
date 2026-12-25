//! Keeps what is needed to find out why something went wrong.
//!
//! Nothing is ever sent from here. A report is a text file in the data folder, and
//! whoever wants to pass it on can read all of it first.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};

/// Older reports are deleted.
const KEPT: usize = 10;
/// The end of a long report says little.
const LONGEST: usize = 24_000;

/// Which graphics chip draws, once that is known.
static GRAPHICS: OnceLock<String> = OnceLock::new();

pub fn drawn_by(graphics: String) {
    let _ = GRAPHICS.set(graphics);
}

fn folder(data: &Path) -> PathBuf {
    data.join("Crashes")
}

/// Is there while the app runs. If it is still there at the next start, the app
/// did not get to close.
fn marker(data: &Path) -> PathBuf {
    data.join("running")
}

/// The version and the computer, which every report starts with.
pub fn about() -> String {
    let mut text = format!(
        "PhotoMagic {} on {} ({})\n",
        env!("CARGO_PKG_VERSION"),
        system(),
        std::env::consts::ARCH
    );
    if let Some(graphics) = GRAPHICS.get() {
        let _ = writeln!(text, "Graphics: {graphics}");
    }
    text
}

fn system() -> String {
    #[cfg(target_os = "macos")]
    {
        let version = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        format!("macOS {}.{}", version.majorVersion, version.minorVersion)
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let name = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="));
        name.map_or("Linux", |n| n.trim_matches('"')).to_owned()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    std::env::consts::OS.to_owned()
}

/// Leaves out the user's name, which is part of most paths.
fn without_home(text: &str, home: Option<PathBuf>) -> String {
    match home.as_deref().and_then(Path::to_str).filter(|h| h.len() > 3) {
        Some(home) => text.replace(home, "~"),
        None => text.to_owned(),
    }
}

/// From now on, a crash on any thread leaves a report.
pub fn watch(data: &Path) {
    let folder = folder(data);
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let said = info.payload_as_str().unwrap_or("no reason given");
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        let place = place.unwrap_or_default();
        let thread = std::thread::current();
        let mut text = about();
        let name = thread.name().unwrap_or("without a name");
        let _ = writeln!(text, "Thread: {name}\n\n{said}\nat {place}\n\n{}", {
            Backtrace::force_capture()
        });
        let mut text = without_home(&text, std::env::home_dir());
        text.truncate(text.floor_char_boundary(LONGEST));
        keep(&folder, &text);
        usual(info);
    }));
}

/// In milliseconds. Dates of files are no use here: some disks round them to seconds.
fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
}

/// Nothing here may fail loudly, as something already has.
fn keep(folder: &Path, text: &str) {
    let _ = std::fs::create_dir_all(folder);
    let _ = std::fs::write(folder.join(format!("{:015}.txt", now())), text);
    let mut all = reports(folder);
    while all.len() > KEPT {
        let _ = std::fs::remove_file(all.remove(0));
    }
}

/// The oldest first.
fn reports(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<_> =
        entries.map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "txt")).collect();
    all.sort();
    all
}

/// Notes that the app runs. If it was cut short the last time, returns what is known
/// about that.
pub fn began(data: &Path) -> Option<String> {
    let marker = marker(data);
    let cut_short = std::fs::read_to_string(&marker).ok().map(|since| {
        // Reports from before that start are about something else.
        let since: u128 = since.trim().parse().unwrap_or(0);
        let written = |p: &PathBuf| p.file_stem()?.to_str()?.parse::<u128>().ok();
        let last = reports(&folder(data)).pop();
        let last = last.filter(|p| written(p).is_some_and(|at| at >= since));
        last.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|| {
            about() + "\nPhotoMagic ended without being closed, and could not note why.\n"
        })
    });
    let _ = std::fs::write(marker, now().to_string());
    cut_short
}

/// Everything has been saved, and the app is about to end.
pub fn ended(data: &Path) {
    let _ = std::fs::remove_file(marker(data));
}

/// Does something with a photo that may crash, as damaged files and drivers can
/// make it. That costs one photo and not everything else that is open.
pub fn guard<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|said| {
        let text = said.downcast_ref::<String>().map(String::as_str);
        let text = text.or_else(|| said.downcast_ref::<&str>().copied());
        let text = text.unwrap_or("no reason given");
        Err(anyhow!("PhotoMagic ran into a mistake of its own: {text}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("pm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_start_after_a_crash_is_noticed() {
        let data = temporary("crash-marker");
        std::fs::create_dir_all(folder(&data)).unwrap();
        std::fs::write(folder(&data).join("000000000000001.txt"), "an old one").unwrap();
        assert_eq!(began(&data), None);
        ended(&data);
        assert_eq!(began(&data), None);
        // Not closed in between.
        assert!(began(&data).unwrap().contains("without being closed"));
        keep(&folder(&data), "it was the lens");
        assert_eq!(began(&data).as_deref(), Some("it was the lens"));
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn only_the_last_reports_are_kept() {
        let data = temporary("crash-reports");
        std::fs::create_dir_all(folder(&data)).unwrap();
        for i in 0..KEPT + 3 {
            std::fs::write(folder(&data).join(format!("{i:015}.txt")), format!("{i}")).unwrap();
        }
        keep(&folder(&data), "the newest");
        assert_eq!(reports(&folder(&data)).len(), KEPT);
        let last = reports(&folder(&data)).pop().unwrap();
        assert_eq!(std::fs::read_to_string(last).unwrap(), "the newest");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn a_crash_becomes_an_error() {
        assert_eq!(guard(|| Ok(5)).unwrap(), 5);
        let result: Result<()> = guard(|| panic!("on purpose, for a test"));
        assert!(result.unwrap_err().to_string().ends_with("on purpose, for a test"));
    }

    #[test]
    fn reports_do_not_name_the_user() {
        let home = Some(PathBuf::from("/Users/somebody"));
        let text = without_home("cannot read /Users/somebody/Photos/a.cr3", home);
        assert_eq!(text, "cannot read ~/Photos/a.cr3");
        assert_eq!(without_home("a/b", Some("/".into())), "a/b");
    }
}
