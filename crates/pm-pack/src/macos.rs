//! An app for macOS, in a disk image to drag it out of.

use std::path::PathBuf;
use std::process::Command;

use anyhow::Result;

use crate::{Parts, VERSION, copy, icon, processor, run, write};

/// The oldest macOS it runs on. ONNX Runtime was made for this one.
pub const OLDEST: &str = "13.4";

fn info() -> String {
    // macOS asks before an app may look into these places, and shows the reason.
    let places = ["Desktop", "Documents", "Downloads", "RemovableVolumes", "NetworkVolumes"];
    let reasons = places.map(|place| {
        let kind = if place.ends_with("Volumes") { "" } else { "Folder" };
        format!(
            "\t<key>NS{place}{kind}UsageDescription</key>\n\
             \t<string>PhotoMagic shows and edits the photos you keep there.</string>\n"
        )
    });
    let reasons = reasons.concat();
    let keys = [
        ("CFBundleName", "PhotoMagic"),
        ("CFBundleDisplayName", "PhotoMagic"),
        ("CFBundleIdentifier", "photomagic.editor"),
        ("CFBundleExecutable", "photomagic"),
        ("CFBundleIconFile", "PhotoMagic"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("CFBundleDevelopmentRegion", "en"),
        ("CFBundleShortVersionString", VERSION),
        ("CFBundleVersion", VERSION),
        ("LSMinimumSystemVersion", OLDEST),
        ("LSApplicationCategoryType", "public.app-category.photography"),
        ("NSHumanReadableCopyright", "Free and open source, under the MIT licence."),
    ];
    let keys = keys.map(|(k, v)| format!("\t<key>{k}</key>\n\t<string>{v}</string>\n")).concat();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n{keys}{reasons}\
         \t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n"
    )
}

pub fn pack(parts: &Parts) -> Result<Vec<PathBuf>> {
    let disk = parts.work.join("disk");
    let app = disk.join("PhotoMagic.app");
    let inside = app.join("Contents");
    write(inside.join("Info.plist"), info())?;
    copy(&parts.app, inside.join("MacOS/photomagic"))?;
    copy(&parts.licences, inside.join("Resources/LICENCES.html"))?;
    icon::write_icns(&parts.work, &inside.join("Resources/PhotoMagic.icns"))?;
    // Not a signature with a name to it: "-" only seals the app. Without a seal, Macs
    // with an Apple chip start nothing.
    run(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&app))?;
    run(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&app))?;

    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", disk.join("Applications"))?;
    let name = format!("PhotoMagic-{VERSION}-macos-{}.dmg", processor("arm64", "x86_64")?);
    let image = parts.out.join(name);
    let mut make = Command::new("hdiutil");
    make.args(["create", "-quiet", "-ov", "-format", "ULMO", "-volname", "PhotoMagic"]);
    run(make.arg("-srcfolder").arg(&disk).arg(&image))?;
    Ok(vec![image])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_can_read_the_description() {
        let text = info();
        assert_eq!(text.matches("<key>").count(), 13 + 5 + 1);
        for place in ["NSDocumentsFolderUsage", "NSRemovableVolumesUsage"] {
            assert!(text.contains(place), "{place}");
        }
        if cfg!(target_os = "macos") {
            let file = std::env::temp_dir().join(format!("pm-pack-{}.plist", std::process::id()));
            std::fs::write(&file, text).unwrap();
            let result = run(Command::new("plutil").args(["-lint", "-s"]).arg(&file));
            std::fs::remove_file(&file).unwrap();
            result.unwrap();
        }
    }
}
