//! Writes the small block of capture information that goes inside a JPEG.
//! It is a TIFF file with two lists of tags: general ones, then camera ones.

use pm_raw::PhotoInfo;

enum Value {
    Text(String),
    Short(u16),
    Long(u32),
    Ratio(u32, u32),
    SignedRatio(i32, i32),
    Version([u8; 4]),
}

impl Value {
    /// The TIFF type number, the count, and the bytes.
    fn encode(&self) -> (u16, u32, Vec<u8>) {
        match self {
            Self::Text(text) => {
                // The format allows only ASCII, ending in a zero.
                let mut bytes: Vec<u8> =
                    text.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect();
                bytes.push(0);
                (2, bytes.len() as u32, bytes)
            }
            Self::Short(v) => (3, 1, v.to_le_bytes().to_vec()),
            Self::Long(v) => (4, 1, v.to_le_bytes().to_vec()),
            Self::Ratio(n, d) => (5, 1, [n.to_le_bytes(), d.to_le_bytes()].concat()),
            Self::SignedRatio(n, d) => (10, 1, [n.to_le_bytes(), d.to_le_bytes()].concat()),
            Self::Version(v) => (7, 4, v.to_vec()),
        }
    }
}

/// Lays out one list of tags starting at `start`. Values longer than four bytes
/// follow the list.
fn directory(tags: &[(u16, Value)], start: usize) -> Vec<u8> {
    let mut entries = (tags.len() as u16).to_le_bytes().to_vec();
    let mut data = Vec::new();
    let data_start = start + 2 + tags.len() * 12 + 4;
    for (tag, value) in tags {
        let (kind, count, mut bytes) = value.encode();
        entries.extend(tag.to_le_bytes());
        entries.extend(kind.to_le_bytes());
        entries.extend(count.to_le_bytes());
        if bytes.len() <= 4 {
            bytes.resize(4, 0);
            entries.extend(bytes);
        } else {
            entries.extend(((data_start + data.len()) as u32).to_le_bytes());
            data.extend(&bytes);
            // Values start on even positions.
            data.resize(data.len().next_multiple_of(2), 0);
        }
    }
    entries.extend([0; 4]);
    entries.extend(data);
    entries
}

pub fn encode(info: &PhotoInfo, size: (u32, u32), is_srgb: bool) -> Vec<u8> {
    let capture = &info.capture;
    let text = |v: &str| (!v.trim().is_empty()).then(|| Value::Text(v.trim().to_owned()));
    let optional = |v: &Option<String>| v.as_deref().and_then(text);
    // Tags must be in rising order within each list.
    let general: Vec<(u16, Option<Value>)> = vec![
        (0x010F, text(&capture.make)),
        (0x0110, text(&capture.model)),
        (0x0112, Some(Value::Short(1))), // The picture is already upright.
        (0x0131, Some(Value::Text("PhotoMagic".into()))),
        (0x013B, optional(&capture.artist)),
        (0x8298, optional(&capture.copyright)),
        (0x8769, Some(Value::Long(0))), // Where the camera list is, filled in below.
    ];
    let camera: Vec<(u16, Option<Value>)> = vec![
        (0x829A, capture.exposure_time.map(|(n, d)| Value::Ratio(n, d))),
        (0x829D, capture.aperture.map(|(n, d)| Value::Ratio(n, d))),
        (0x8827, info.iso.map(|v| Value::Short(v.min(65535) as u16))),
        (0x9000, Some(Value::Version(*b"0232"))),
        (0x9003, optional(&capture.taken)),
        (0x9011, optional(&capture.utc_offset)),
        (0x9204, capture.exposure_bias.map(|(n, d)| Value::SignedRatio(n, d))),
        (0x920A, capture.focal_length.map(|(n, d)| Value::Ratio(n, d))),
        (0xA001, Some(Value::Short(if is_srgb { 1 } else { 0xFFFF }))),
        (0xA002, Some(Value::Long(size.0))),
        (0xA003, Some(Value::Long(size.1))),
        (0xA434, text(&info.lens)),
    ];
    let present = |tags: Vec<(u16, Option<Value>)>| -> Vec<(u16, Value)> {
        tags.into_iter().filter_map(|(tag, value)| Some((tag, value?))).collect()
    };
    let (mut general, camera) = (present(general), present(camera));

    const HEADER: usize = 8;
    let camera_start = HEADER + directory(&general, HEADER).len();
    if let Some((_, pointer)) = general.last_mut() {
        *pointer = Value::Long(camera_start as u32);
    }
    let mut out = b"II\x2A\0\x08\0\0\0".to_vec();
    out.extend(directory(&general, HEADER));
    out.extend(directory(&camera, camera_start));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_raw::Capture;

    fn u16_at(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }
    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// Finds a tag the way any reader would: (type, count, value or position).
    fn find(b: &[u8], list: usize, tag: u16) -> Option<(u16, u32, u32)> {
        (0..u16_at(b, list) as usize).map(|i| list + 2 + i * 12).find_map(|at| {
            (u16_at(b, at) == tag)
                .then(|| (u16_at(b, at + 2), u32_at(b, at + 4), u32_at(b, at + 8)))
        })
    }

    #[test]
    fn a_reader_finds_what_was_written() {
        let info = PhotoInfo {
            lens: "EF-M 55-200mm".into(),
            iso: Some(400),
            capture: Capture {
                make: "Canon".into(),
                model: "EOS M50 Mark II".into(),
                exposure_time: Some((1, 1600)),
                exposure_bias: Some((-1, 3)),
                ..Default::default()
            },
            ..Default::default()
        };
        let b = encode(&info, (6000, 4000), true);
        let text = |(_, count, at): (u16, u32, u32)| {
            String::from_utf8(b[at as usize..at as usize + count as usize - 1].to_vec()).unwrap()
        };
        assert_eq!(text(find(&b, 8, 0x010F).unwrap()), "Canon");
        assert_eq!(text(find(&b, 8, 0x0110).unwrap()), "EOS M50 Mark II");
        assert_eq!(find(&b, 8, 0x8298), None);
        let camera = find(&b, 8, 0x8769).unwrap().2 as usize;
        let (kind, _, at) = find(&b, camera, 0x829A).unwrap();
        assert_eq!((kind, u32_at(&b, at as usize), u32_at(&b, at as usize + 4)), (5, 1, 1600));
        assert_eq!(find(&b, camera, 0x8827).unwrap().2, 400);
        assert_eq!(find(&b, camera, 0xA002).unwrap().2, 6000);
        assert_eq!(text(find(&b, camera, 0xA434).unwrap()), "EF-M 55-200mm");
    }
}
