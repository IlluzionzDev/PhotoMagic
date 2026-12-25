//! A zip file for Windows. It needs no installer: PhotoMagic runs from any folder.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::{Parts, VERSION, copy, processor, run, write};

/// Parts of Microsoft's C++ library that a new computer may not have.
const LIBRARY: [&str; 6] = [
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
    "msvcp140_atomic_wait.dll",
];

const READ_ME: &str = "PhotoMagic\r\n==========\r\n\r\n\
    To install, move this folder to where you keep your programs, and start \
    PhotoMagic.exe.\r\n\
    To update, close PhotoMagic and replace this folder with the new one.\r\n\
    To uninstall, delete this folder.\r\n\r\n\
    Windows may warn that it does not know who made this, as PhotoMagic is not signed. \
    Choose \"More info\", then \"Run anyway\".\r\n\r\n\
    Your library and edits are not in here but in %APPDATA%\\PhotoMagic, so they stay \
    when you update or uninstall.\r\n";

/// Which of the libraries a program names.
fn needed(app: &[u8]) -> Vec<&'static str> {
    let named = |name: &str| {
        let name = format!("{name}\0");
        app.windows(name.len()).any(|w| w.eq_ignore_ascii_case(name.as_bytes()))
    };
    LIBRARY.into_iter().filter(|name| named(name)).collect()
}

pub fn pack(parts: &Parts) -> Result<Vec<PathBuf>> {
    let name = format!("PhotoMagic-{VERSION}-windows-{}", processor("arm64", "x64")?);
    let folder = parts.work.join(&name);
    copy(&parts.app, folder.join("PhotoMagic.exe"))?;
    copy(&parts.licences, folder.join("LICENCES.html"))?;
    write(folder.join("Read me.txt"), READ_ME)?;
    let system = std::env::var_os("SystemRoot").context("Windows names its folder")?;
    let system = Path::new(&system).join("System32");
    for library in needed(&std::fs::read(&parts.app)?) {
        copy(&system.join(library), folder.join(library))?;
    }
    // Comes with ONNX Runtime, and is newer than the one in Windows.
    let beside = parts.app.parent().context("the app is in a folder")?;
    copy(&beside.join("DirectML.dll"), folder.join("DirectML.dll"))?;

    let archive = parts.out.join(format!("{name}.zip"));
    // The one that comes with Windows can write zip files.
    let mut make = Command::new(system.join("tar.exe"));
    make.args(["-a", "-cf"]).arg(&archive).arg("-C").arg(&parts.work).arg(&name);
    run(&mut make)?;
    Ok(vec![archive])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_libraries_that_are_used_come_along() {
        let app = b"..VCRUNTIME140.dll\0KERNEL32.dll\0MSVCP140.dll\0";
        assert_eq!(needed(app), ["vcruntime140.dll", "msvcp140.dll"]);
    }
}
