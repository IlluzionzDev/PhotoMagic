//! Finding photos and folders on disk.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Memory cards that are plugged in: anything with a folder that cameras make.
pub fn memory_cards() -> Vec<PathBuf> {
    let places: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec!["/Volumes".into()]
    } else if cfg!(windows) {
        ('D'..='Z').map(|letter| format!("{letter}:\\").into()).collect()
    } else {
        let user = std::env::var_os("USER").unwrap_or_default();
        ["/media", "/run/media"].map(|p| Path::new(p).join(&user)).into()
    };
    let inside = |place: PathBuf| -> Vec<PathBuf> {
        if cfg!(windows) {
            return vec![place];
        }
        let entries = std::fs::read_dir(place).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect()
    };
    let cards = places.into_iter().flat_map(inside).map(|p| p.join("DCIM"));
    cards.filter(|p| p.is_dir()).collect()
}

/// A name to show, also for the top of a disk, which has no file name.
pub fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into())
}

/// Opens files in an app of the user's choice.
pub fn open_in(app: &Path, files: &[PathBuf]) -> Result<()> {
    use std::process::Command;
    // Apps on a Mac are folders. Plain programs are started as anywhere else.
    let mut command = if cfg!(target_os = "macos") && app.is_dir() {
        let mut command = Command::new("open");
        command.arg("-a").arg(app);
        command
    } else {
        Command::new(app)
    };
    let opened = command.args(files).spawn();
    opened.with_context(|| format!("{} could not be opened", name(app)))?;
    Ok(())
}

/// The licences of everything in the app. They are only there in a package.
pub fn licences() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.canonicalize().ok()?;
    let folder = app.parent()?;
    let places = ["../Resources", "../share/doc/photomagic", "."];
    let files = places.map(|place| folder.join(place).join("LICENCES.html"));
    files.into_iter().find(|f| f.is_file())?.canonicalize().ok()
}

/// Shows a page in the browser. It can also be a file.
pub fn open_page(address: &str) -> Result<()> {
    use std::process::Command;
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        Command::new("explorer")
    } else {
        Command::new("xdg-open")
    };
    command.arg(address).spawn().context("the browser could not be opened")?;
    Ok(())
}

/// Opens the system's file browser with a file selected.
pub fn reveal(path: &Path) -> Result<()> {
    use std::process::Command;
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    } else if cfg!(windows) {
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path);
        let mut command = Command::new("explorer");
        command.arg(select);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    command.spawn().context("the file browser could not be opened")?;
    Ok(())
}
