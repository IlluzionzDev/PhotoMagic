//! A name or logo on top of exported photos.

use std::path::Path;

use anyhow::{Context, Result, bail};
use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};
use moxcms::{ColorProfile, Layout as Pixel, TransformOptions};
use parley::{
    FontContext, FontFamily, FontWeight, LayoutContext, PositionedLayoutItem, StyleProperty,
};
use rayon::prelude::*;
use swash::FontRef;
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::{Format, Vector};

use crate::picture::{Picture, decode, encode};
use crate::{ColourSpace, MarkKind, Watermark};

/// Draws the mark. `space` is what the picture's numbers mean at this point, and
/// `peak` how much brighter than white the largest is.
pub(crate) fn apply(
    picture: &mut Picture,
    mark: &Watermark,
    space: &ColourSpace,
    peak: f32,
) -> Result<()> {
    let short = picture.width.min(picture.height) as f32;
    let width = (short * mark.size.clamp(1.0, 100.0) / 100.0).max(8.0);
    let mut drawn = match &mark.kind {
        MarkKind::Text(text) if text.trim().is_empty() => return Ok(()),
        MarkKind::Text(text) => lettering(text.trim(), width, mark.dark)?,
        MarkKind::Image(path) => logo(path, width)?,
    };
    if *space != ColourSpace::Srgb {
        let (from, to) = (ColorProfile::new_srgb(), ColorProfile::new_display_p3());
        let options = TransformOptions::default();
        let transform = from.create_transform_8bit(Pixel::Rgba, &to, Pixel::Rgba, options)?;
        let before = drawn.clone();
        transform.transform(&before, &mut drawn)?;
    }
    let inset = short * mark.inset.clamp(0.0, 50.0) / 100.0;
    let place = |step: u8, room: u32, size: u32| {
        let free = room as f32 - size as f32;
        match step {
            0 => inset.min(free.max(0.0)),
            1 => free / 2.0,
            _ => free - inset.min(free.max(0.0)),
        }
        .round() as i64
    };
    let position = mark.position.min(8);
    let left = place(position % 3, picture.width, drawn.width());
    let top = place(position / 3, picture.height, drawn.height());
    let opacity = mark.opacity.clamp(0.0, 100.0) / 100.0;

    let levels: Vec<f32> = (0..=255u8)
        .map(|v| match peak {
            1.0 => f32::from(v) * 257.0,
            _ => encode(decode(f32::from(v) / 255.0) / peak) * 65535.0,
        })
        .collect();
    let row = picture.width as usize * 3;
    picture.rgb.par_chunks_exact_mut(row).enumerate().for_each(|(y, line)| {
        let Ok(from_y) = u32::try_from(y as i64 - top) else { return };
        if from_y >= drawn.height() {
            return;
        }
        for (x, p) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let Ok(from_x) = u32::try_from(x as i64 - left) else { continue };
            if from_x >= drawn.width() {
                break;
            }
            let Rgba([r, g, b, a]) = *drawn.get_pixel(from_x, from_y);
            let cover = f32::from(a) / 255.0 * opacity;
            for (v, m) in p.iter_mut().zip([r, g, b]) {
                let mixed = f32::from(*v) * (1.0 - cover) + levels[usize::from(m)] * cover;
                *v = mixed.round() as u16;
            }
        }
    });
    Ok(())
}

fn logo(path: &Path, width: f32) -> Result<RgbaImage> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let image =
        image::open(path).with_context(|| format!("the watermark {name} cannot be used"))?;
    let mut image = image.into_rgba8();
    let height = width * image.height() as f32 / image.width().max(1) as f32;
    // Colours count by how much they cover, or edges would pick up what is hidden.
    for p in image.pixels_mut() {
        let a = u32::from(p.0[3]);
        p.0[..3].iter_mut().for_each(|v| *v = (u32::from(*v) * a / 255) as u8);
    }
    let size = (width.round() as u32, (height.round() as u32).max(1));
    let mut small = imageops::resize(&image, size.0, size.1, FilterType::Lanczos3);
    for p in small.pixels_mut() {
        let a = u32::from(p.0[3]).max(1);
        p.0[..3].iter_mut().for_each(|v| *v = (u32::from(*v) * 255 / a).min(255) as u8);
    }
    Ok(small)
}

struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    cover: Vec<u8>,
}

/// Every letter at its place, and the size of them all together.
fn glyphs(text: &str, size: f32) -> (Vec<Glyph>, f32, f32) {
    let (mut fonts, mut layouts) = (FontContext::new(), LayoutContext::<()>::new());
    let mut builder = layouts.ranged_builder(&mut fonts, text, 1.0, false);
    builder.push_default(StyleProperty::FontSize(size));
    builder.push_default(StyleProperty::FontWeight(FontWeight::MEDIUM));
    builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
        "system-ui, sans-serif".into(),
    )));
    let mut layout = builder.build(text);
    layout.break_all_lines(None);
    let mut scaling = ScaleContext::new();
    let mut found = Vec::new();
    for item in layout.lines().flat_map(|l| l.items().collect::<Vec<_>>()) {
        let PositionedLayoutItem::GlyphRun(run) = item else { continue };
        let font = run.run().font();
        let Some(face) = FontRef::from_index(font.data.as_ref(), font.index as usize) else {
            continue;
        };
        let mut scaler = scaling
            .builder(face)
            .size(run.run().font_size())
            .normalized_coords(run.run().normalized_coords().iter().map(|c| c.to_bits()))
            .build();
        for glyph in run.positioned_glyphs() {
            let offset = Vector::new(glyph.x.fract(), 0.0);
            let drawn = Render::new(&[Source::Outline])
                .format(Format::Alpha)
                .offset(offset)
                .render(&mut scaler, glyph.id as u16);
            let Some(drawn) = drawn.filter(|d| d.placement.width > 0) else { continue };
            found.push(Glyph {
                left: glyph.x.floor() as i32 + drawn.placement.left,
                top: glyph.y.round() as i32 - drawn.placement.top,
                width: drawn.placement.width as usize,
                cover: drawn.data,
            });
        }
    }
    (found, layout.width(), layout.height())
}

/// Text with a soft shadow, so that it can be read on anything.
fn lettering(text: &str, width: f32, dark: bool) -> Result<RgbaImage> {
    const TRIED: f32 = 100.0;
    let (_, natural, _) = glyphs(text, TRIED);
    if natural <= 0.0 {
        bail!("there is no font for the watermark");
    }
    let size = (TRIED * width / natural).clamp(6.0, 2000.0);
    let (letters, across, down) = glyphs(text, size);
    if letters.is_empty() {
        bail!("there is no font for the watermark");
    }
    let soft = (size / 14.0).max(1.0);
    let margin = (soft * 2.0).ceil() as i32;
    let whole = (across.ceil() as u32 + 2 * margin as u32, down.ceil() as u32 + 2 * margin as u32);
    let mut cover = image::GrayImage::new(whole.0, whole.1);
    for letter in &letters {
        for (i, value) in letter.cover.iter().enumerate() {
            let x = letter.left + margin + (i % letter.width) as i32;
            let y = letter.top + margin + (i / letter.width) as i32;
            if let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y))
                && let Some(p) = cover.get_pixel_mut_checked(x, y)
            {
                p.0[0] = p.0[0].max(*value);
            }
        }
    }
    let shadow = imageops::fast_blur(&cover, soft);
    let (ink, behind) = if dark { (20.0, 255.0) } else { (255.0, 0.0) };
    Ok(RgbaImage::from_fn(whole.0, whole.1, |x, y| {
        let a = f32::from(cover.get_pixel(x, y).0[0]) / 255.0;
        let s = f32::from(shadow.get_pixel(x, y).0[0]) / 255.0 * 0.55 * (1.0 - a);
        let all = a + s;
        let level = if all > 0.0 { (ink * a + behind * s) / all } else { ink };
        let level = level.round() as u8;
        Rgba([level, level, level, (all * 255.0).round() as u8])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey() -> Picture {
        Picture { width: 600, height: 400, rgb: vec![30_000; 600 * 400 * 3] }
    }

    /// The box around everything that changed.
    fn changed(picture: &Picture) -> [usize; 4] {
        let mut area = [usize::MAX, usize::MAX, 0, 0];
        for (i, p) in picture.rgb.as_chunks::<3>().0.iter().enumerate() {
            if p.iter().any(|v| v.abs_diff(30_000) > 600) {
                let (x, y) = (i % 600, i / 600);
                area = [area[0].min(x), area[1].min(y), area[2].max(x), area[3].max(y)];
            }
        }
        area
    }

    #[test]
    fn text_lands_in_its_corner_at_its_size() {
        let mark = Watermark {
            kind: MarkKind::Text("Sample name".into()),
            size: 50.0,
            inset: 5.0,
            ..Default::default()
        };
        let mut picture = grey();
        // A computer without any font has nothing to draw with.
        if apply(&mut picture, &mark, &ColourSpace::Srgb, 1.0).is_err() {
            return;
        }
        let [left, top, right, bottom] = changed(&picture);
        assert!((160..=215).contains(&(right - left)), "{left} {right}");
        assert!((555..=585).contains(&right) && (350..=385).contains(&bottom), "{right} {bottom}");
        assert!(top > 300, "{top}");
        assert!(picture.rgb.iter().any(|v| *v > 45_000), "light letters");

        let mut picture = grey();
        apply(
            &mut picture,
            &Watermark { position: 0, dark: true, ..mark },
            &ColourSpace::Srgb,
            1.0,
        )
        .unwrap();
        let [left, top, ..] = changed(&picture);
        assert!(left < 40 && top < 60, "{left} {top}");
    }

    #[test]
    fn a_logo_keeps_its_shape_and_what_is_see_through() {
        let path = std::env::temp_dir().join(format!("pm-logo-{}.png", std::process::id()));
        // Red on the left, nothing on the right.
        let logo =
            RgbaImage::from_fn(80, 40, |x, _| Rgba([255, 0, 0, if x < 40 { 255 } else { 0 }]));
        logo.save(&path).unwrap();
        let mark = Watermark {
            kind: MarkKind::Image(path.clone()),
            position: 4,
            size: 40.0,
            opacity: 100.0,
            ..Default::default()
        };
        let mut picture = grey();
        let result = apply(&mut picture, &mark, &ColourSpace::Srgb, 1.0);
        std::fs::remove_file(&path).unwrap();
        result.unwrap();
        let [left, top, right, bottom] = changed(&picture);
        assert!(left.abs_diff(220) <= 2 && top.abs_diff(160) <= 2, "{left} {top}");
        assert!(right.abs_diff(300) <= 3 && bottom.abs_diff(239) <= 2, "{right} {bottom}");
        let at = (200 * 600 + 250) * 3;
        assert_eq!(picture.rgb[at..at + 3], [65535, 0, 0]);

        let gone = Watermark { kind: MarkKind::Image("/no/such.png".into()), ..mark };
        let error = apply(&mut picture, &gone, &ColourSpace::Srgb, 1.0).unwrap_err();
        assert!(error.to_string().contains("such.png"));
    }
}
