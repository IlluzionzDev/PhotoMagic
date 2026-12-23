//! Moves files to the system's bin, from where they can still be brought back.

use std::path::Path;

use anyhow::{Context, Result};

#[cfg(target_os = "macos")]
pub fn throw_away(path: &Path) -> Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let text = path.to_str().context("the name has characters that cannot be used")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
}

#[cfg(windows)]
pub fn throw_away(path: &Path) -> Result<()> {
    // The path goes in as a variable, so that nothing in it can be mistaken for
    // part of the command.
    let script = "Add-Type -AssemblyName Microsoft.VisualBasic; \
        [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($env:PHOTOMAGIC_FILE, \
        'OnlyErrorDialogs', 'SendToRecycleBin')";
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("PHOTOMAGIC_FILE", path)
        .status()
        .context("the recycle bin could not be reached")?;
    anyhow::ensure!(status.success(), "the recycle bin did not accept it");
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn throw_away(path: &Path) -> Result<()> {
    let status = std::process::Command::new("gio")
        .args(["trash", "--"])
        .arg(path)
        .status()
        .context("the bin could not be reached: “gio” is needed for that")?;
    anyhow::ensure!(status.success(), "the bin did not accept it");
    Ok(())
}
