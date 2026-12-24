//! Writing the directories that TIFF, DNG and EXIF have in common.

pub enum Entry {
    Bytes(Vec<u8>),
    /// Bytes whose meaning the tag defines.
    Raw(Vec<u8>),
    Text(String),
    Short(Vec<u16>),
    Long(Vec<u32>),
    Ratio(Vec<(u32, u32)>),
    SignedRatio(Vec<(i32, i32)>),
}

impl Entry {
    /// The TIFF type, the number of values and their bytes.
    fn encode(&self) -> (u16, u32, Vec<u8>) {
        let pair = |a: [u8; 4], b: [u8; 4]| [a, b].concat();
        match self {
            Self::Bytes(v) => (1, v.len() as u32, v.clone()),
            Self::Raw(v) => (7, v.len() as u32, v.clone()),
            Self::Text(v) => (2, v.len() as u32 + 1, [v.as_bytes(), b"\0"].concat()),
            Self::Short(v) => (3, v.len() as u32, v.iter().flat_map(|n| n.to_le_bytes()).collect()),
            Self::Long(v) => (4, v.len() as u32, v.iter().flat_map(|n| n.to_le_bytes()).collect()),
            Self::Ratio(v) => {
                let bytes = v.iter().flat_map(|(n, d)| pair(n.to_le_bytes(), d.to_le_bytes()));
                (5, v.len() as u32, bytes.collect())
            }
            Self::SignedRatio(v) => {
                let bytes = v.iter().flat_map(|(n, d)| pair(n.to_le_bytes(), d.to_le_bytes()));
                (10, v.len() as u32, bytes.collect())
            }
        }
    }
}

/// Appends a directory, which has to be in order of tag. Values longer than four
/// bytes come right after it.
pub fn directory(out: &mut Vec<u8>, entries: &[(u16, Entry)]) {
    debug_assert!(entries.is_sorted_by_key(|e| e.0), "tags have to be in order");
    let mut rest_at = out.len() + 2 + entries.len() * 12 + 4;
    let mut rest = Vec::new();
    out.extend((entries.len() as u16).to_le_bytes());
    for (tag, entry) in entries {
        let (kind, count, mut bytes) = entry.encode();
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        if bytes.len() <= 4 {
            bytes.resize(4, 0);
            out.extend(bytes);
        } else {
            bytes.resize(bytes.len().next_multiple_of(2), 0);
            out.extend((rest_at as u32).to_le_bytes());
            rest_at += bytes.len();
            rest.extend(bytes);
        }
    }
    out.extend([0; 4]);
    out.extend(rest);
}
