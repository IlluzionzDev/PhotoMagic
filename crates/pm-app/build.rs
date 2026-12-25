use std::path::Path;

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("the interface must compile");

    let icon = "../../assets/icon/photomagic.ico";
    println!("cargo:rerun-if-changed={icon}");
    let is = |name: &str, value: &str| std::env::var(name).is_ok_and(|v| v == value);
    if is("CARGO_CFG_TARGET_OS", "windows") && is("CARGO_CFG_TARGET_ENV", "msvc") {
        let icon = std::fs::read(icon).expect("the icon is in the repository");
        let folder = std::env::var_os("OUT_DIR").expect("cargo names a folder");
        let file = Path::new(&folder).join("icon.res");
        std::fs::write(&file, resources(&icon)).expect("the folder can be written to");
        println!("cargo:rustc-link-arg-bins={}", file.display());
    }
}

/// Puts an icon into the kind of file that the linker for Windows adds to a program.
/// Microsoft's own tool for it is not on every computer that builds PhotoMagic.
fn resources(icon: &[u8]) -> Vec<u8> {
    const ICON: u16 = 3;
    const GROUP: u16 = 14;
    let mut out = Vec::new();
    let mut add = |kind: u16, id: u16, data: &[u8]| {
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(32u32.to_le_bytes());
        for number in [0xffff, kind, 0xffff, id] {
            out.extend(number.to_le_bytes());
        }
        // No version. May be moved and dropped from memory. In US English, as usual.
        out.extend([0, 0, 0, 0, 0x10, 0x10, 0x09, 0x04]);
        out.extend([0; 8]);
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    };
    // Every such file starts with an empty one.
    add(0, 0, &[]);
    let count = u16::from_le_bytes([icon[4], icon[5]]);
    let mut group = icon[..6].to_vec();
    for (entry, id) in icon[6..].as_chunks::<16>().0.iter().zip(1..=count) {
        let number = |at: usize| {
            u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]) as usize
        };
        add(ICON, id, &icon[number(12)..][..number(8)]);
        // The same as in the file, but with the number of the picture for its place.
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    add(GROUP, 1, &group);
    out
}
