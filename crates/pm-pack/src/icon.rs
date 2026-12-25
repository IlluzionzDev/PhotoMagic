//! Draws the icon in the sizes and files that each system wants.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use resvg::{tiny_skia, usvg};

use crate::{root, run, write};

/// The part of the drawing that is not margin. Only macOS wants the margin.
const TILE: (f32, f32) = (100.0, 824.0);
const WHOLE: (f32, f32) = (0.0, 1024.0);

pub fn drawing() -> Result<String> {
    std::fs::read_to_string(root().join("assets/icon/photomagic.svg")).context("no icon")
}

fn png((from, size): (f32, f32), pixels: u32) -> Result<Vec<u8>> {
    let tree = usvg::Tree::from_str(&drawing()?, &usvg::Options::default())?;
    let mut picture = tiny_skia::Pixmap::new(pixels, pixels).context("an icon has a size")?;
    let scale = pixels as f32 / size;
    let place = tiny_skia::Transform::from_translate(-from, -from).post_scale(scale, scale);
    resvg::render(&tree, place, &mut picture.as_mut());
    let colours = picture.pixels().iter().map(|p| p.demultiply());
    let bytes: Vec<u8> = colours.flat_map(|c| [c.red(), c.green(), c.blue(), c.alpha()]).collect();
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(&bytes, pixels, pixels, ExtendedColorType::Rgba8)?;
    Ok(out)
}

/// The icon without a margin, for Linux and Windows.
pub fn plain(pixels: u32) -> Result<Vec<u8>> {
    png(TILE, pixels)
}

/// A Windows icon: a list of sizes, then a PNG file for each.
fn ico(sizes: &[u32]) -> Result<Vec<u8>> {
    let pictures: Vec<Vec<u8>> = sizes.iter().map(|s| plain(*s)).collect::<Result<_>>()?;
    let mut out = vec![0, 0, 1, 0];
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * sizes.len();
    for (size, picture) in sizes.iter().zip(&pictures) {
        // 256 is written as 0. No palette, one plane, 32 bits.
        let side = u8::try_from(*size).unwrap_or(0);
        out.extend([side, side, 0, 0, 1, 0, 32, 0]);
        out.extend((picture.len() as u32).to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        at += picture.len();
    }
    out.extend(pictures.concat());
    Ok(out)
}

/// The files that are built into the app.
pub fn write_for_app(folder: &Path) -> Result<()> {
    write(folder.join("photomagic.ico"), ico(&[16, 20, 24, 32, 40, 48, 64, 256])?)?;
    write(folder.join("photomagic.png"), plain(256)?)
}

/// The icon of a Mac app, with the help of `iconutil`.
pub fn write_icns(work: &Path, to: &Path) -> Result<()> {
    let set = work.join("PhotoMagic.iconset");
    for size in [16, 32, 128, 256, 512] {
        write(set.join(format!("icon_{size}x{size}.png")), png(WHOLE, size)?)?;
        write(set.join(format!("icon_{size}x{size}@2x.png")), png(WHOLE, size * 2)?)?;
    }
    run(Command::new("iconutil").args(["-c", "icns", "-o"]).arg(to).arg(&set))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icons_in_the_app_are_the_ones_in_the_drawing() {
        let folder = root().join("assets/icon");
        let hint = "run `cargo run --release -p pm-pack -- icons`";
        let look = |file: &[u8]| image::load_from_memory(file).unwrap().to_rgba8();
        let near = |a: &[u8], b: &[u8]| {
            let (a, b) = (look(a), look(b));
            assert_eq!(a.dimensions(), b.dimensions(), "{hint}");
            let far = a.iter().zip(b.iter()).filter(|(a, b)| a.abs_diff(**b) > 3).count();
            // Processors round differently.
            assert!(far < a.len() / 200, "{far} values differ: {hint}");
        };
        let kept = std::fs::read(folder.join("photomagic.png")).unwrap();
        near(&kept, &plain(256).unwrap());

        let ico = std::fs::read(folder.join("photomagic.ico")).unwrap();
        assert_eq!(ico[..6], [0, 0, 1, 0, 8, 0]);
        let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
        let last = 6 + 16 * 7;
        assert_eq!(ico[last], 0);
        let (size, at) = (number(last + 8), number(last + 12));
        assert_eq!(at + size, ico.len());
        near(&ico[at..], &kept);
    }
}
