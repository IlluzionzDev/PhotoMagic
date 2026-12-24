//! Numbers that stand for things in the catalog, and a fingerprint for files.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::scan::is_finished;

macro_rules! ids {
    ($($(#[$about:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$about])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        pub struct $name(pub i64);
    )+};
}

ids! {
    FolderId,
    /// A RAW file on disk.
    FileId,
    /// One version of a file: the original or a virtual copy.
    PhotoId,
    CollectionId,
    KeywordId,
    StackId,
}

/// Identifies a file by its contents, so it is recognised after being renamed,
/// moved or copied to another drive.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentId(pub [u8; 16]);

impl ContentId {
    /// Reads only the end of the file. That is sensor data, whose noise makes
    /// it unique, and other apps leave it alone when they change metadata.
    ///
    /// Finished pictures do change, anywhere in them, when other apps work on them.
    /// Samples from all over the file show that.
    pub fn of(path: &Path) -> Result<Self> {
        const TAIL: u64 = 256 * 1024;
        const SAMPLES: u64 = 256;
        const SAMPLE: u64 = 1024;
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = File::open(path)?;
            let size = file.metadata()?.len();
            let mut found = Vec::with_capacity((TAIL + SAMPLES * SAMPLE + 8) as usize);
            if is_finished(path) && size > TAIL {
                found.extend(size.to_le_bytes());
                for i in 0..SAMPLES {
                    file.seek(SeekFrom::Start((size - TAIL) * i / SAMPLES))?;
                    file.by_ref().take(SAMPLE).read_to_end(&mut found)?;
                }
            }
            file.seek(SeekFrom::Start(size.saturating_sub(TAIL)))?;
            file.take(TAIL).read_to_end(&mut found)?;
            Ok(found)
        };
        let tail = read().with_context(|| format!("cannot read {}", path.display()))?;
        if tail.is_empty() {
            bail!("{} is empty", path.display());
        }
        Ok(Self(digest(&tail)))
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let digits = text.as_bytes();
        if digits.len() != 32 || !text.is_ascii() {
            return None;
        }
        let mut id = [0; 16];
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(id))
    }
}

impl std::fmt::Display for ContentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl std::fmt::Debug for ContentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

fn digest(bytes: &[u8]) -> [u8; 16] {
    let mut id = [0; 16];
    id.copy_from_slice(&Sha256::digest(bytes)[..16]);
    id
}

/// A short fingerprint that stays the same from one version of the app to the
/// next. Never 0, which stands for "nothing".
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    let id = digest(bytes);
    u64::from_le_bytes(id[..8].try_into().expect("eight bytes")).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn a_file_is_recognised_after_moving_or_a_change_to_its_header() {
        let scratch = Scratch::new("content");
        let sensor: Vec<u8> = (0..400_000u32).map(|i| ((i * 7919) >> 5) as u8).collect();
        let first = scratch.file("a.cr3", &[b"header".as_slice(), &sensor].concat());
        let moved = scratch.file("b.cr3", &[b"rated 5 stars".as_slice(), &sensor].concat());
        let other = scratch.file("c.cr3", &[b"header".as_slice(), &sensor[..399_999]].concat());
        let id = ContentId::of(&first).unwrap();
        assert_eq!(ContentId::of(&moved).unwrap(), id);
        assert_ne!(ContentId::of(&other).unwrap(), id);
        assert_eq!(ContentId::from_text(&id.to_string()), Some(id));
        for wrong in ["", "abc", &"é".repeat(16), &"zz".repeat(16)] {
            assert_eq!(ContentId::from_text(wrong), None);
        }
    }
}
