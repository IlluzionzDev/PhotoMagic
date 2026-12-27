//! Tells when there is a newer PhotoMagic. It only looks, and only if that is
//! wanted: getting and installing the new version is up to the user, as nothing here
//! could prove that a download is genuine.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

/// Where PhotoMagic is at home, from `repository` in `Cargo.toml`. While that is
/// empty, nothing looks for new versions, and there is no page to report problems.
pub const HOME: &str = env!("CARGO_PKG_REPOSITORY");

/// How often to look, in seconds.
pub const EVERY: i64 = 7 * 24 * 3600;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub version: String,
    #[serde(rename = "html_url")]
    pub page: String,
}

pub fn problem_page() -> String {
    format!("{HOME}/issues")
}

/// Where GitHub tells about the last release that is not a trial.
fn address(home: &str) -> Option<String> {
    let name = home.strip_prefix("https://github.com/")?.trim_end_matches('/');
    let (owner, project) = name.split_once('/')?;
    let is_plain = |t: &str| !t.is_empty() && !t.contains(['/', '?', '#']);
    let known = is_plain(owner) && is_plain(project);
    known.then(|| format!("https://api.github.com/repos/{owner}/{project}/releases/latest"))
}

/// Major, minor and patch. Trials like `1.2.0-beta.1` count as what they lead to.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let plain = version.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut parts = plain.split('.').map(|p| p.parse().ok());
    let mut next = || parts.next().unwrap_or(Some(0));
    Some([next()?, next()?, next()?])
}

fn is_newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a > b)
}

/// Asks for the last release. `None` if this is it. Takes a moment.
pub fn look() -> Result<Option<Release>> {
    let address = address(HOME).context("this copy of PhotoMagic has no page on GitHub")?;
    let release = ask(&address, "=https")?;
    Ok(release.filter(|r| is_newer(&r.version, env!("CARGO_PKG_VERSION"))))
}

/// Whether curl was told that there is no such page.
fn is_absent(complaint: &[u8]) -> bool {
    String::from_utf8_lossy(complaint).trim_end().ends_with("error: 404")
}

/// `None` if nothing has been released yet.
fn ask(address: &str, allowed: &str) -> Result<Option<Release>> {
    let mut command = Command::new("curl");
    command
        .args(["--fail", "--silent", "--show-error", "--location", "--proto", allowed])
        .args(["--max-time", "20", "--max-filesize", "1000000", "--user-agent", "PhotoMagic"])
        .arg(address)
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without a black window.
        command.creation_flags(0x0800_0000);
    }
    let answer = command.output().context("this needs “curl”, which is not installed")?;
    if is_absent(&answer.stderr) {
        return Ok(None);
    }
    ensure!(answer.status.success(), "the page with new versions could not be reached");
    let release: Release =
        serde_json::from_slice(&answer.stdout).context("the answer makes no sense")?;
    // It is opened in the browser, so it has to be a page.
    ensure!(release.page.starts_with("https://"), "the answer has no page to open");
    Ok(Some(release))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_their_numbers() {
        assert!(is_newer("v0.10.0", "0.9.3"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.9.3", "0.9.3"));
        assert!(!is_newer("0.9.2", "0.9.3"));
        assert!(!is_newer("nightly", "0.9.3"));
        assert!(!is_newer("0.9.3-beta.2", "0.9.3"));
    }

    #[test]
    fn only_projects_on_github_are_asked() {
        let expected = "https://api.github.com/repos/someone/photos/releases/latest";
        assert_eq!(address("https://github.com/someone/photos").as_deref(), Some(expected));
        assert_eq!(address("https://github.com/someone/photos/").as_deref(), Some(expected));
        for other in
            ["", "https://example.com/a/b", "https://github.com/a", "https://github.com/a/b/c"]
        {
            assert_eq!(address(other), None, "{other}");
        }
    }

    #[test]
    fn a_project_without_releases_is_no_problem() {
        assert!(is_absent(b"curl: (22) The requested URL returned error: 404\n"));
        assert!(!is_absent(b"curl: (22) The requested URL returned error: 403\n"));
        assert!(!is_absent(b"curl: (6) Could not resolve host: api.github.com\n"));
    }

    #[test]
    fn an_answer_is_read_and_nonsense_is_refused() {
        let folder = std::env::temp_dir().join(format!("pm-updates-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("latest.json");
        let ask_for = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let path = file.to_str().unwrap().replace('\\', "/");
            ask(&format!("file:///{}", path.trim_start_matches('/')), "=file")
        };
        let good = r#"{"tag_name": "v9.1.0", "html_url": "https://github.com/a/b", "id": 5}"#;
        assert_eq!(ask_for(good).unwrap().unwrap().version, "v9.1.0");
        assert!(ask_for(r#"{"tag_name": "v9.1.0", "html_url": "file:///etc"}"#).is_err());
        assert!(ask_for("<html>").is_err());
        std::fs::remove_dir_all(folder).unwrap();
        assert!(ask("file:///no/such/file", "=file").is_err());
    }
}
