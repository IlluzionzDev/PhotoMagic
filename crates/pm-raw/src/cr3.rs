//! Finds the medium-size preview in Canon CR3 files.
//!
//! CR3 is an ISO media container. A top-level `uuid` box holds a `PRVW` box
//! with a JPEG of about 1620×1080, far quicker to decode than the full-size
//! one. Layout: <https://github.com/lclevy/canon_cr3>.

const PREVIEW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

/// Returns the JPEG bytes, or `None` if this is not a CR3 with a preview.
pub fn medium_preview(file: &[u8]) -> Option<&[u8]> {
    if file.get(4..12)? != b"ftypcrx " {
        return None;
    }
    let mut at = 0usize;
    loop {
        let header = file.get(at..at + 16)?;
        let short = u32::from_be_bytes(header[0..4].try_into().ok()?) as u64;
        let (size, body) = match short {
            1 => (u64::from_be_bytes(header[8..16].try_into().ok()?), 16),
            _ => (short, 8),
        };
        if size < body {
            return None;
        }
        let end = at.checked_add(usize::try_from(size).ok()?)?;
        let content = file.get(at + body as usize..end)?;
        if &header[4..8] == b"uuid" && content.starts_with(&PREVIEW_UUID) {
            return jpeg_in_prvw(&content[16..]);
        }
        at = end;
    }
}

fn jpeg_in_prvw(content: &[u8]) -> Option<&[u8]> {
    // The PRVW box sits a few bytes in, and its JPEG follows a short header.
    let start = content.get(..64)?.windows(4).position(|w| w == b"PRVW")?;
    let header = content.get(start + 4..start + 20)?;
    let length = u32::from_be_bytes(header[12..16].try_into().ok()?) as usize;
    let jpeg = content.get(start + 20..(start + 20).checked_add(length)?)?;
    jpeg.starts_with(&[0xff, 0xd8]).then_some(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut out = ((content.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(content);
        out
    }

    fn sample() -> Vec<u8> {
        let jpeg = [0xff, 0xd8, 1, 2, 3];
        let mut prvw = vec![0u8; 12];
        prvw.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
        prvw.extend_from_slice(&jpeg);
        let mut uuid = PREVIEW_UUID.to_vec();
        uuid.extend_from_slice(&[0; 8]);
        uuid.extend_from_slice(&boxed(b"PRVW", &prvw));
        uuid.extend_from_slice(&[0; 64]);
        let mut file = boxed(b"ftyp", b"crx \0\0\0\x01crx isom");
        file.extend_from_slice(&boxed(b"moov", &[0; 40]));
        file.extend_from_slice(&boxed(b"uuid", &uuid));
        file
    }

    #[test]
    fn finds_the_jpeg() {
        assert_eq!(medium_preview(&sample()), Some(&[0xff, 0xd8, 1, 2, 3][..]));
    }

    #[test]
    fn truncated_files_are_handled() {
        let file = sample();
        for end in 0..file.len() {
            medium_preview(&file[..end]);
        }
        assert_eq!(medium_preview(b"not a raw file at all"), None);
    }
}
