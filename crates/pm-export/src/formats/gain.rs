//! A JPEG that is an ordinary picture everywhere, and shines on HDR screens.
//!
//! A second, small picture behind the first says how much brighter each part may
//! get. Readers look for its description in three places, so it is in all of
//! them: XMP (Adobe's gain maps and Android's Ultra HDR), an index of pictures
//! (CIPA DC-007), and the numbers of ISO 21496-1.

use anyhow::{Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use pm_engine::Still;

use super::Extras;
use super::jpeg::{self, XMP, after_headers, with_blocks};
use crate::exif::packet;
use crate::picture::Gain;

const ISO: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";

/// Added to all light before comparing, so that black needs no gain at all.
pub(crate) const OFFSET: f32 = 1.0 / 64.0;

/// Fractions are written in millionths.
const PARTS: u32 = 1_000_000;

const GAIN_NAMES: &str =
    "xmlns:hdrgm=\"http://ns.adobe.com/hdr-gain-map/1.0/\" hdrgm:Version=\"1.0\"";

const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;

pub(super) fn encode(still: &Still, gain: &Gain, quality: u8, extras: &Extras) -> Result<Vec<u8>> {
    let map = map_file(gain, quality)?;
    let xmp = with_directory(extras.xmp.as_deref(), map.len());
    let base = jpeg::encode(still, quality, &Extras { xmp: Some(xmp), ..extras.clone() })?;
    let base = marked(base)?;

    // Here this only says that there is a map. The numbers are with the map.
    let versions = [ISO, &[0; 4]].concat();
    let blocks = |sizes, place| [(APP2, versions.clone()), (APP2, index(sizes, place))];
    // Places count from the byte after "MPF" and its zero. Each block starts with
    // two bytes for its kind and two for its length.
    let counted_from = after_headers(&base)? + 4 + versions.len() + 4 + 4;
    let length = with_blocks(base.clone(), &blocks([0; 2], 0))?.len();
    let sizes = [length as u32, map.len() as u32];
    let mut out = with_blocks(base, &blocks(sizes, (length - counted_from) as u32))?;
    out.extend(map);
    Ok(out)
}

/// Apple's apps only look for a second picture if the header ends in this. Others
/// skip what they do not know there.
fn marked(jpeg: Vec<u8>) -> Result<Vec<u8>> {
    const MARK: &[u8; 4] = b"AMPF";
    let Some([0xFF, 0xE0, high, low]) = jpeg.get(2..6) else { bail!("the JPEG has no header") };
    let length = u16::from_be_bytes([*high, *low]);
    let end = 4 + usize::from(length);
    let mut out = Vec::with_capacity(jpeg.len() + MARK.len());
    out.extend(&jpeg[..4]);
    out.extend((length + MARK.len() as u16).to_be_bytes());
    out.extend(&jpeg[6..end]);
    out.extend(MARK);
    out.extend(&jpeg[end..]);
    Ok(out)
}

/// The map as a grey JPEG, with everything needed to apply it.
fn map_file(gain: &Gain, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(60, 95));
    encoder.write_image(&gain.map, gain.width, gain.height, ExtendedColorType::L8)?;
    let most = gain.most;
    let xmp = packet(
        &format!(
            "{GAIN_NAMES} hdrgm:BaseRenditionIsHDR=\"False\" hdrgm:GainMapMin=\"0\" \
             hdrgm:GainMapMax=\"{most:.6}\" hdrgm:Gamma=\"1\" hdrgm:OffsetSDR=\"{OFFSET}\" \
             hdrgm:OffsetHDR=\"{OFFSET}\" hdrgm:HDRCapacityMin=\"0\" \
             hdrgm:HDRCapacityMax=\"{most:.6}\""
        ),
        "",
    );
    with_blocks(out, &[(APP1, [XMP, xmp.as_bytes()].concat()), (APP2, numbers(most))])
}

/// The same numbers for readers that follow ISO 21496-1. All are fractions.
fn numbers(most: f32) -> Vec<u8> {
    // Version 0 twice, then: one map for all three colours, which works on the
    // colours of the picture itself.
    let mut out = [ISO, &[0; 4], &[0x40]].concat();
    let most = [(most * PARTS as f32).round() as u32, PARTS];
    let offset = [1, (1.0 / OFFSET) as u32];
    // How bright the screen can be for the plain picture and for all of the map,
    // then the least and the most gain, the curve, and both offsets.
    for [part, of] in [[0, 1], most, [0, 1], most, [1, 1], offset, offset] {
        out.extend(part.to_be_bytes());
        out.extend(of.to_be_bytes());
    }
    out
}

/// Lists both pictures in the file: how long they are, and where the second is.
fn index(sizes: [u32; 2], place: u32) -> Vec<u8> {
    const FIELDS: u16 = 3;
    let list = 8 + 2 + u32::from(FIELDS) * 12 + 4;
    let mut out = b"MPF\0MM\0\x2A\0\0\0\x08".to_vec();
    out.extend(FIELDS.to_be_bytes());
    let fields = [
        (0xB000u16, 7u16, 4u32, *b"0100"),
        (0xB001, 4, 1, 2u32.to_be_bytes()),
        (0xB002, 7, 32, list.to_be_bytes()),
    ];
    for (name, kind, count, value) in fields {
        out.extend(name.to_be_bytes());
        out.extend(kind.to_be_bytes());
        out.extend(count.to_be_bytes());
        out.extend(value);
    }
    out.extend([0; 4]);
    // The first is the main picture. Its place is always written as 0.
    for (kind, size, place) in [(0x0003_0000u32, sizes[0], 0), (0, sizes[1], place)] {
        for number in [kind, size, place, 0] {
            out.extend(number.to_be_bytes());
        }
    }
    out
}

/// Adds a list of both pictures to the XMP, or makes one with nothing else.
fn with_directory(xmp: Option<&str>, length: usize) -> String {
    const GOOGLE: &str = "http://ns.google.com/photos/1.0/container";
    let names = format!("xmlns:Container=\"{GOOGLE}/\" xmlns:Item=\"{GOOGLE}/item/\" {GAIN_NAMES}");
    let item = |what: &str| {
        format!(
            "<rdf:li rdf:parseType=\"Resource\">\
             <Container:Item Item:Mime=\"image/jpeg\" {what}/></rdf:li>\n"
        )
    };
    let list = format!(
        "<Container:Directory><rdf:Seq>\n{}{}</rdf:Seq></Container:Directory>\n",
        item("Item:Semantic=\"Primary\""),
        item(&format!("Item:Semantic=\"GainMap\" Item:Length=\"{length}\"")),
    );
    const START: &str = "<rdf:Description rdf:about=\"\"";
    const END: &str = "</rdf:Description>";
    match xmp {
        Some(xmp) => {
            let xmp = xmp.replacen(START, &format!("{START} {names}"), 1);
            xmp.replacen(END, &format!("{list}{END}"), 1)
        }
        None => packet(&names, &list),
    }
}
