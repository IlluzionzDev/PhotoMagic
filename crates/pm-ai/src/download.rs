//! Downloads files with `curl`, which macOS, Windows and nearly every Linux come
//! with. It knows about proxies and certificates, and PhotoMagic needs no network
//! code of its own.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use crate::models::File;

/// Where a file is until all of it is there and has been checked.
pub(crate) fn unfinished(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

/// Stops the download if it is given up on.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Fetches a file unless it is there already. `report` hears how many bytes there
/// are, and an error from it stops the download.
pub(crate) fn fetch(
    file: &File,
    path: &Path,
    report: &(dyn Fn(u64) -> Result<()> + Sync),
) -> Result<()> {
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
    if size(path) == file.bytes {
        return Ok(());
    }
    let part = unfinished(path);
    if size(&part) > file.bytes {
        std::fs::remove_file(&part)?;
    }
    if size(&part) < file.bytes {
        let mut running = Running(start(file, &part)?);
        let status = loop {
            if let Some(status) = running.0.try_wait()? {
                break status;
            }
            report(size(&part).min(file.bytes))?;
            std::thread::sleep(Duration::from_millis(100));
        };
        if !status.success() {
            let mut said = String::new();
            if let Some(mut errors) = running.0.stderr.take() {
                let _ = errors.read_to_string(&mut said);
            }
            bail!("{}", reason(status.code(), said.trim()));
        }
    }
    if checksum(&part)? != file.sha256 {
        std::fs::remove_file(&part)?;
        bail!("the download is not the file that was expected, so it was deleted");
    }
    std::fs::rename(&part, path)?;
    Ok(())
}

fn start(file: &File, part: &Path) -> Result<Child> {
    let mut command = Command::new("curl");
    // Tests have no network.
    let allowed = if cfg!(test) { "=file" } else { "=https" };
    command
        .args(["--fail", "--location", "--silent", "--show-error", "--proto", allowed])
        // Carry on where it stopped. Give up if nothing happens for a while.
        .args(["--continue-at", "-", "--connect-timeout", "20"])
        .args(["--speed-limit", "1000", "--speed-time", "30", "--output"])
        .arg(part)
        .arg(file.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow!("“curl” is needed for downloads"),
        _ => anyhow!(e).context("the download could not be started"),
    })
}

/// In plain words, by curl's exit codes.
fn reason(code: Option<i32>, said: &str) -> String {
    match code {
        Some(5..=7) => "there is no connection to the server".into(),
        Some(22) => format!("the server does not have the file ({said})"),
        Some(23) => "the file could not be written. Is the disk full?".into(),
        Some(18 | 28 | 52 | 56) => "the connection was lost. Try again to carry on".into(),
        Some(35 | 51 | 58 | 60) => "a safe connection was not possible".into(),
        _ if said.is_empty() => "the download stopped".into(),
        _ => format!("the download stopped: {said}"),
    }
}

fn checksum(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).context("the download cannot be read")?;
    let mut sum = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sum.update(&buffer[..count]);
    }
    Ok(sum.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Folder;

    /// "photo", as a file to download.
    fn sample(folder: &Path, sha256: &'static str) -> File {
        std::fs::write(folder.join("there"), "photo").unwrap();
        let url = format!("file://{}", folder.join("there").display());
        File { name: "it", url: url.leak(), bytes: 5, sha256 }
    }

    const RIGHT: &str = "42cd7f63f9bad7d6e3aaa5a3bd4bb23dd8e6f1ec0f1fae2b7a8f5b0d5b4a5c2d";

    #[test]
    fn a_wrong_file_is_never_kept() {
        let folder = Folder::new("wrong");
        let path = folder.0.join("it");
        let error = fetch(&sample(&folder.0, RIGHT), &path, &|_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("not the file"), "{error}");
        assert!(!path.exists() && !unfinished(&path).exists());
    }

    #[test]
    fn downloads_carry_on_and_are_checked() {
        let folder = Folder::new("right");
        let path = folder.0.join("it");
        let file = sample(&folder.0, "");
        let right = checksum(&folder.0.join("there")).unwrap().leak();
        std::fs::write(unfinished(&path), "ph").unwrap();
        fetch(&File { sha256: right, ..file }, &path, &|_| Ok(())).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"photo");
        assert!(!unfinished(&path).exists());
    }

    #[test]
    fn what_went_wrong_is_said_in_plain_words() {
        let folder = Folder::new("missing");
        let file = File { name: "it", url: "file:///nowhere/at/all", bytes: 5, sha256: RIGHT };
        assert!(fetch(&file, &folder.0.join("it"), &|_| Ok(())).is_err());
        assert!(reason(Some(6), "").contains("no connection"));
    }
}
