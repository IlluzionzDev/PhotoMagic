//! A package for Debian and Ubuntu, and an archive with an installer for the others.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;

use crate::{ABOUT, Parts, VERSION, copy, icon, processor, root, run, write};

/// Includes what is only loaded once it runs, which no tool could find out.
const NEEDS: &str = "libc6 (>= 2.39), libstdc++6 (>= 14), libfontconfig1, libvulkan1, libx11-6, \
     libx11-xcb1, libxcursor1, libxi6, libxrandr2, libxkbcommon0, libxkbcommon-x11-0, \
     libwayland-client0, curl, xdg-utils";

fn entry() -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=PhotoMagic\nGenericName=Photo Editor\n\
         Comment={ABOUT}\nExec=photomagic %f\nIcon=photomagic\nTerminal=false\n\
         Categories=Graphics;Photography;\nKeywords=RAW;photo;develop;library;\n\
         StartupWMClass=photomagic\n"
    )
}

/// The files where every Linux system expects them, below `to`.
fn lay_out(parts: &Parts, to: &Path) -> Result<()> {
    copy(&parts.app, to.join("bin/photomagic"))?;
    let share = to.join("share");
    write(share.join("applications/photomagic.desktop"), entry())?;
    let icons = share.join("icons/hicolor");
    for size in [16, 24, 32, 48, 64, 128, 256, 512] {
        let file = icons.join(format!("{size}x{size}/apps/photomagic.png"));
        write(file, icon::plain(size)?)?;
    }
    // Without the margin that is only for macOS.
    let drawing = icon::drawing()?.replacen("0 0 1024 1024", "100 100 824 824", 1);
    write(icons.join("scalable/apps/photomagic.svg"), drawing)?;
    copy(&parts.licences, share.join("doc/photomagic/LICENCES.html"))?;
    copy(&root().join("LICENSE"), share.join("doc/photomagic/copyright"))
}

fn description(size: u64) -> Result<String> {
    Ok(format!(
        "Package: photomagic\nVersion: {VERSION}\nArchitecture: {}\nSection: graphics\n\
         Priority: optional\nMaintainer: The PhotoMagic contributors\nInstalled-Size: {}\n\
         Depends: {NEEDS}\nRecommends: mesa-vulkan-drivers, xdg-desktop-portal\n\
         Description: {ABOUT}\n PhotoMagic is a fast RAW photo editor and library. It never \
         changes your\n original photos.\n",
        processor("arm64", "amd64")?,
        size / 1024,
    ))
}

pub fn pack(parts: &Parts) -> Result<Vec<PathBuf>> {
    let debian = parts.work.join("deb");
    lay_out(parts, &debian.join("usr"))?;
    let size = std::fs::metadata(&parts.app)?.len();
    write(debian.join("DEBIAN/control"), description(size)?)?;
    let name = format!("photomagic_{VERSION}_{}.deb", processor("arm64", "amd64")?);
    let package = parts.out.join(name);
    let mut make = Command::new("dpkg-deb");
    make.args(["--build", "--root-owner-group", "-Zxz"]).arg(&debian).arg(&package);
    run(&mut make)?;

    let name = format!("PhotoMagic-{VERSION}-linux-{}", processor("arm64", "x86_64")?);
    let folder = parts.work.join(&name);
    lay_out(parts, &folder)?;
    copy(&root().join("packaging/linux/install.sh"), folder.join("install.sh"))?;
    let archive = parts.out.join(format!("{name}.tar.xz"));
    let mut make = Command::new("tar");
    make.args(["--owner=0", "--group=0", "-cJf"]).arg(&archive);
    run(make.arg("-C").arg(&parts.work).arg(&name))?;
    Ok(vec![package, archive])
}
