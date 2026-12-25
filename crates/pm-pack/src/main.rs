//! Makes the package of PhotoMagic for the system it runs on: a disk image for macOS,
//! a `.deb` and an archive for Linux, a zip file for Windows.
//!
//! `cargo run --release -p pm-pack` builds the app and puts the package in
//! `target/packages`. `… -- icons` draws the icons again after a change to
//! `assets/icon/photomagic.svg`, and `… -- licences <file>` only writes the list of
//! licences.
//!
//! Nothing is signed: see `docs/INSTALL.md` for what that means to people.

mod icon;
mod licences;
mod linux;
mod macos;
mod windows;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const ABOUT: &str = "Edit and organise RAW photos";

/// What goes into a package.
struct Parts {
    /// The program itself.
    app: PathBuf,
    /// The list of licences, as a web page.
    licences: PathBuf,
    /// Packages, and an empty folder to put one together in.
    out: PathBuf,
    work: PathBuf,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Runs a program, and fails if it does.
fn run(command: &mut Command) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command.status().with_context(|| format!("{name} could not be started"))?;
    ensure!(status.success(), "{name} failed: {status}");
    Ok(())
}

/// What a program prints.
fn output(command: &mut Command) -> Result<Vec<u8>> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command.output().with_context(|| format!("{name} could not be started"))?;
    let said = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{name} failed: {said}");
    Ok(output.stdout)
}

/// Writes a file, and the folders it is in.
fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, contents).with_context(|| format!("{} was not written", path.display()))
}

/// Copies a file, and says which one if it cannot.
fn copy(from: &Path, to: impl AsRef<Path>) -> Result<()> {
    let to = to.as_ref();
    std::fs::create_dir_all(to.parent().context("a file is in a folder")?)?;
    std::fs::copy(from, to).with_context(|| format!("{} was not copied", from.display()))?;
    Ok(())
}

/// The processor's name, as each kind of package writes it.
fn processor(arm: &'static str, intel: &'static str) -> Result<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Ok(arm),
        "x86_64" => Ok(intel),
        other => bail!("there is no ONNX Runtime for {other}"),
    }
}

/// Builds the app and its list of licences.
fn build() -> Result<Parts> {
    let metadata = licences::metadata()?;
    let target = metadata["target_directory"].as_str().context("cargo names its folder")?;
    let target = PathBuf::from(target);
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["build", "--profile", "dist", "--locked", "-p", "pm-app"]);
    // As in the bundle, so that it is not refused by a system it says it runs on.
    command.env("MACOSX_DEPLOYMENT_TARGET", macos::OLDEST);
    run(command.current_dir(root()))?;

    let app = target.join("dist").join(format!("photomagic{}", std::env::consts::EXE_SUFFIX));
    licences::check_runtime(&std::fs::read(&app).context("the app was not built")?)?;
    let out = target.join("packages");
    let work = out.join("work");
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(&work)?;
    let licences = out.join("LICENCES.html");
    write(&licences, licences::page(&metadata)?)?;
    Ok(Parts { app, licences, out, work })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["icons"] => return icon::write_for_app(&root().join("assets/icon")),
        ["licences", file] => return write(file, licences::page(&licences::metadata()?)?),
        [] => {}
        _ => bail!("use it alone, or with `icons` or `licences <file>`"),
    }
    let parts = build()?;
    let packages = if cfg!(target_os = "macos") {
        macos::pack(&parts)?
    } else if cfg!(windows) {
        windows::pack(&parts)?
    } else {
        linux::pack(&parts)?
    };
    std::fs::remove_dir_all(&parts.work)?;
    for package in packages {
        let size = std::fs::metadata(&package)?.len() as f64 / 1e6;
        println!("{} ({size:.0} MB)", package.display());
    }
    Ok(())
}
