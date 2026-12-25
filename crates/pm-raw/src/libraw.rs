//! A second decoder for RAW files that the first one cannot read. LibRaw is
//! written in C++, so it is only built in when asked for: see `Cargo.toml`.

use std::ffi::{CStr, c_char, c_int};
use std::ops::Deref;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, TimeZone};
use rayon::prelude::*;
use rsraw_sys as c;

use crate::{Capture, Mosaic, PhotoInfo, Pixels, Place, Preview, RawPhoto, shutter_text};

/// An opened file. LibRaw keeps looking at the bytes, so they have to stay.
struct Opened<'a> {
    data: *mut c::libraw_data_t,
    _bytes: &'a [u8],
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        // SAFETY: it came from `libraw_init` and is closed only here.
        unsafe { c::libraw_close(self.data) }
    }
}

impl Deref for Opened<'_> {
    type Target = c::libraw_data_t;

    fn deref(&self) -> &Self::Target {
        // SAFETY: never null, and nothing else holds on to it.
        unsafe { &*self.data }
    }
}

fn check(code: c_int) -> Result<()> {
    if code == 0 {
        return Ok(());
    }
    // SAFETY: LibRaw returns a fixed text for every number.
    let why = unsafe { CStr::from_ptr(c::libraw_strerror(code)) };
    bail!("LibRaw: {}", why.to_string_lossy())
}

fn open(bytes: &[u8]) -> Result<Opened<'_>> {
    // SAFETY: takes no pointers.
    let data = unsafe { c::libraw_init(0) };
    ensure!(!data.is_null(), "LibRaw could not start");
    let opened = Opened { data, _bytes: bytes };
    // SAFETY: the bytes outlive `opened`, which borrows them.
    check(unsafe { c::libraw_open_buffer(data, bytes.as_ptr().cast(), bytes.len()) })?;
    Ok(opened)
}

fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// The part of the sensor that makes the picture: left, top, width and height.
fn area(sizes: &c::libraw_image_sizes_t) -> [usize; 4] {
    let whole = [usize::from(sizes.raw_width), usize::from(sizes.raw_height)];
    let seen = [sizes.left_margin, sizes.top_margin, sizes.width, sizes.height].map(usize::from);
    let crop = &sizes.raw_inset_crops[0];
    let crop = [crop.cleft, crop.ctop, crop.cwidth, crop.cheight].map(usize::from);
    // Many files do not say what the camera itself would show.
    let is_sound = crop[2] >= 16
        && crop[3] >= 16
        && crop[0] >= seen[0]
        && crop[1] >= seen[1]
        && crop[0] + crop[2] <= whole[0]
        && crop[1] + crop[3] <= whole[1];
    if is_sound { crop } else { seen }
}

fn turns(flip: c_int) -> u32 {
    match flip {
        6 => 1,
        3 => 2,
        5 => 3,
        _ => 0,
    }
}

fn info(file: &Opened<'_>) -> PhotoInfo {
    let (id, other) = (&file.idata, &file.other);
    let known = |v: f32| (v.is_finite() && v > 0.0).then_some(v);
    let ratio = |v: f32| ((f64::from(v) * 100.0).round() as u32, 100);
    let seconds = known(other.shutter).map(|s| {
        if s < 0.4 { (1, (1.0 / s).round() as u32) } else { ((s * 10.0).round() as u32, 10) }
    });
    let (make, model) = (text(&id.make), text(&id.model));
    // It takes the camera's clock for that of this computer. This undoes it.
    let taken = Some(other.timestamp).filter(|t| *t > 0);
    let taken = taken.and_then(|t| Local.timestamp_opt(t, 0).single());
    let gps = &other.parsed_gps;
    let three = |v: &[f32; 3]| v.map(f64::from);
    let letter = |v: c_char| (v as u8 as char).to_string();
    let place = (gps.gpsparsed != 0).then(|| {
        let below = if gps.altref == 1 { -1.0 } else { 1.0 };
        Place::new(
            (three(&gps.latitude), &letter(gps.latref)),
            (three(&gps.longitude), &letter(gps.longref)),
            Some(f64::from(gps.altitude) * below).filter(|a| *a != 0.0),
        )
    });
    PhotoInfo {
        camera: format!("{make} {model}").trim().to_owned(),
        lens: text(&file.lens.Lens),
        iso: known(other.iso_speed).map(|v| v.round() as u32),
        shutter: known(other.shutter).map(shutter_text),
        aperture: known(other.aperture),
        focal_length: known(other.focal_len),
        capture: Capture {
            make,
            model,
            taken: taken.map(|t| t.format("%Y:%m:%d %H:%M:%S").to_string()),
            exposure_time: seconds,
            aperture: known(other.aperture).map(ratio),
            focal_length: known(other.focal_len).map(ratio),
            artist: Some(text(&other.artist)).filter(|a| !a.is_empty()),
            ..Default::default()
        },
        place: place.flatten(),
    }
}

/// What a file says about itself.
pub struct Outline {
    pub info: PhotoInfo,
    /// Before turning.
    pub size: (u32, u32),
    pub quarter_turns: u32,
}

pub fn outline(bytes: &[u8]) -> Result<Outline> {
    let file = open(bytes)?;
    let [.., width, height] = area(&file.sizes);
    ensure!(width >= 16 && height >= 16, "the file reports an impossible image area");
    Ok(Outline {
        info: info(&file),
        size: (width as u32, height as u32),
        quarter_turns: turns(file.sizes.flip),
    })
}

/// The camera's own picture, if there is a JPEG inside.
pub fn preview(bytes: &[u8]) -> Result<Option<Preview>> {
    let file = open(bytes)?;
    // SAFETY: the file is open.
    if unsafe { c::libraw_unpack_thumb(file.data) } != 0 {
        return Ok(None);
    }
    let thumb = &file.thumbnail;
    if thumb.thumb.is_null() || thumb.tlength < 4 {
        return Ok(None);
    }
    // SAFETY: LibRaw has just filled in both, and they stay until it is closed.
    let jpeg =
        unsafe { std::slice::from_raw_parts(thumb.thumb.cast::<u8>(), thumb.tlength as usize) };
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return Ok(None);
    }
    let rgba = image::load_from_memory(jpeg)?.into_rgba8();
    Ok(Some(Preview { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }))
}

pub fn decode(bytes: &[u8]) -> Result<RawPhoto> {
    let file = open(bytes)?;
    // 9 stands for Fuji's X-Trans, and small numbers for other arrangements.
    let is_bayer = file.idata.filters >= 1000 && file.idata.colors == 3;
    ensure!(is_bayer, "only 2×2 RGB Bayer sensors are supported so far");
    // SAFETY: the file is open.
    check(unsafe { c::libraw_unpack(file.data) })?;

    let raw = &file.rawdata;
    let (stride, rows) = (raw.sizes.raw_pitch as usize / 2, usize::from(raw.sizes.raw_height));
    let [left, top, width, height] = area(&raw.sizes);
    let fits = width >= 16 && height >= 16 && left + width <= stride && top + height <= rows;
    ensure!(!raw.raw_image.is_null() && fits, "the file reports an impossible image area");
    // SAFETY: after unpacking, there are this many rows of this length.
    let sensor = unsafe { std::slice::from_raw_parts(raw.raw_image.cast_const(), stride * rows) };
    let mut samples = vec![0u16; width * height];
    samples.par_chunks_exact_mut(width).enumerate().for_each(|(row, out)| {
        let start = (top + row) * stride + left;
        out.copy_from_slice(&sensor[start..start + width]);
    });

    // LibRaw counts places from the corner of the visible part.
    let (x, y) = (
        left.wrapping_sub(usize::from(raw.sizes.left_margin)) % 2,
        top.wrapping_sub(usize::from(raw.sizes.top_margin)) % 2,
    );
    let place = |i: usize| (y + i / 2, x + i % 2);
    let colour = |i: usize| {
        let (row, column) = place(i);
        // SAFETY: the file is open, and any place is allowed.
        unsafe { c::libraw_COLOR(file.data, row as c_int, column as c_int) }.clamp(0, 3) as usize
    };
    let levels = &raw.color;
    let black = |i: usize| {
        let (row, column) = place(i);
        let (down, across) = (levels.cblack[4] as usize, levels.cblack[5] as usize);
        let tile = if down * across > 0 {
            levels.cblack.get(6 + (row % down) * across + column % across).copied().unwrap_or(0)
        } else {
            0
        };
        (levels.black + levels.cblack[colour(i)] + tile) as f32
    };
    let white = |i: usize| match levels.linear_max[colour(i)] {
        most if most > 0 => most as f32,
        _ => levels.maximum as f32,
    };
    let (black, white) = (std::array::from_fn(black), std::array::from_fn(white));
    let full = crate::full::measure(&samples, width, black, white);
    let mosaic = Mosaic {
        samples,
        cfa: std::array::from_fn(|i| [0, 1, 2, 1][colour(i)]),
        black,
        white,
        full,
    };

    let gains = levels.cam_mul;
    let known = gains[..3].iter().all(|g| g.is_finite() && *g > 0.0);
    let wb = if known { [gains[0] / gains[1], 1.0, gains[2] / gains[1]] } else { [2.0, 1.0, 1.5] };
    // DNG files bring their own, for one or two kinds of light. 21 is daylight.
    let [first, second] = &levels.dng_color;
    let own = if first.illuminant == 21 { [first, second] } else { [second, first] };
    let tables = [&levels.cam_xyz, &own[0].colormatrix, &own[1].colormatrix];
    let xyz_to_cam = tables
        .into_iter()
        .find(|m| m[..3].iter().flatten().any(|v| *v != 0.0))
        .map(|m| [m[0], m[1], m[2]])
        .context("no colour matrix is known for this camera")?;
    Ok(RawPhoto {
        width: width as u32,
        height: height as u32,
        pixels: Pixels::Mosaic(mosaic),
        wb,
        xyz_to_cam,
        quarter_turns: turns(raw.sizes.flip),
        reduced: 1.0,
        info: info(&file),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhotoFile;
    use crate::sample::Sample;

    fn mosaic(photo: &RawPhoto) -> &Mosaic {
        let Pixels::Mosaic(mosaic) = &photo.pixels else { panic!("not from a sensor") };
        mosaic
    }

    fn compare(ours: &RawPhoto, theirs: &RawPhoto) {
        assert_eq!((ours.width, ours.height), (theirs.width, theirs.height));
        assert_eq!(ours.quarter_turns, theirs.quarter_turns);
        let (a, b) = (mosaic(ours), mosaic(theirs));
        assert_eq!(a.cfa, b.cfa);
        assert!(a.samples == b.samples, "the pixels differ");
        println!("black {:?} and {:?}, white {:?} and {:?}", a.black, b.black, a.white, b.white);
        println!("white balance {:?} and {:?}", ours.wb, theirs.wb);
        println!("matrix {:?}\n   and {:?}", ours.xyz_to_cam, theirs.xyz_to_cam);
        for i in 0..4 {
            assert!((a.black[i] - b.black[i]).abs() < 3.0);
        }
        for i in 0..3 {
            assert!((ours.wb[i] - theirs.wb[i]).abs() < 0.01);
        }
        let (a, b) = (&ours.info, &theirs.info);
        assert_eq!((a.iso, a.focal_length), (b.iso, b.focal_length));
        assert_eq!(a.capture.taken, b.capture.taken);
    }

    #[test]
    fn both_decoders_agree_about_a_made_up_photo() {
        let bytes = Sample { orientation: 6, ..Default::default() }.dng();
        let path = std::env::temp_dir().join(format!("pm-libraw-{}.dng", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let ours = PhotoFile::open(&path).unwrap().decode().unwrap();
        std::fs::remove_file(path).unwrap();
        compare(&ours, &decode(&bytes).unwrap());
        let outline = outline(&bytes).unwrap();
        assert_eq!((outline.size, outline.quarter_turns), ((96, 64), 1));
        assert!(preview(&bytes).unwrap().is_none());
    }

    #[test]
    fn damaged_files_are_errors() {
        let bytes = Sample::default().dng();
        for bytes in [&b""[..], b"II*\0 and nothing more", &bytes[..bytes.len() / 3]] {
            assert!(decode(bytes).is_err());
        }
    }

    /// Run by hand with a file from a real camera in `PHOTOMAGIC_RAW`.
    #[test]
    #[ignore]
    fn both_decoders_agree_about_a_real_photo() {
        let path = std::env::var_os("PHOTOMAGIC_RAW").expect("name a RAW file");
        let bytes = std::fs::read(&path).unwrap();
        let file = PhotoFile::open(path.as_ref()).unwrap();
        compare(&file.decode().unwrap(), &decode(&bytes).unwrap());
        let (size, preview) = (outline(&bytes).unwrap().size, preview(&bytes).unwrap().unwrap());
        println!("{size:?}, with a preview of {} by {}", preview.width, preview.height);
    }
}
