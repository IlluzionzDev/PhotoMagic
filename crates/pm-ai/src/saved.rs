//! Keeps what the models have found out, as working it out again takes seconds.
//!
//! Nothing here is precious: whatever is missing or damaged is made again.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

/// Samples packed together. Pieces can be packed at the same time.
const PIECE: usize = 1 << 20;

/// A folder of results. The ones not used for longest go first when it is full.
#[derive(Clone, Debug)]
pub struct Saved {
    folder: PathBuf,
    /// Bytes.
    limit: u64,
}

/// The name of a result: what it was made from, and how. A change to any of it
/// gives another name, so nothing out of date is ever found.
pub(crate) fn name(parts: &[&[u8]]) -> String {
    let mut sum = Sha256::new();
    for part in parts {
        sum.update((part.len() as u64).to_le_bytes());
        sum.update(part);
    }
    sum.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

impl Saved {
    pub fn new(folder: PathBuf, limit: u64) -> Self {
        Self { folder, limit }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(&name[..2]).join(name)
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.path(name).is_file()
    }

    pub(crate) fn load(&self, name: &str) -> Option<Vec<u8>> {
        let path = self.path(name);
        let bytes = std::fs::read(&path).ok()?;
        // Remember that it is still of use.
        if let Ok(file) = std::fs::File::options().append(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    pub(crate) fn keep(&self, name: &str, bytes: &[u8]) -> Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = self.path(name);
        let folder = path.parent().unwrap_or(&self.folder);
        std::fs::create_dir_all(folder).context("the folder for results could not be made")?;
        // Nobody ever sees half a file, not even after a crash.
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let part = folder.join(format!("{name}-{}-{number}.part", std::process::id()));
        let written = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        written.context("a result could not be kept. Is the disk full?")?;
        self.make_room(&path);
        Ok(())
    }

    /// Deletes the oldest results until the rest fit, but never the newest one.
    fn make_room(&self, newest: &Path) {
        let mut files: Vec<_> = self.files().filter(|(path, ..)| path != newest).collect();
        let kept = std::fs::metadata(newest).map_or(0, |m| m.len());
        let mut total = kept + files.iter().map(|(_, size, _)| size).sum::<u64>();
        files.sort_by_key(|(.., used)| *used);
        for (path, size, _) in files {
            if total <= self.limit {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }

    /// Every file in here, with its size and when it was last of use.
    fn files(&self) -> impl Iterator<Item = (PathBuf, u64, SystemTime)> {
        let inside = |path: &Path| std::fs::read_dir(path).into_iter().flatten().flatten();
        inside(&self.folder).flat_map(move |folder| inside(&folder.path())).filter_map(|file| {
            let about = file.metadata().ok().filter(|m| m.is_file())?;
            Some((file.path(), about.len(), about.modified().ok()?))
        })
    }

    /// Bytes on disk.
    pub fn size(&self) -> u64 {
        self.files().map(|(_, size, _)| size).sum()
    }

    /// Forgets everything. It is made again when it is needed.
    pub fn clear(&self) {
        for (path, ..) in self.files() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Packs numbers that have nothing special about them.
pub(crate) fn pack_bytes(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut packed = DeflateEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(bytes)?;
    Ok(packed.finish()?)
}

pub(crate) fn unpack_bytes(packed: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // No result is anywhere near this large.
    DeflateDecoder::new(packed).take(1 << 28).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Packs samples without losing anything. Next to each other, samples of the same
/// colour are alike, so only their differences are written.
pub(crate) fn pack(samples: &[u16]) -> Result<Vec<u8>> {
    let pieces: Vec<Vec<u8>> = samples
        .par_chunks(PIECE)
        .map(|piece| {
            let before = |i: usize| if i < 2 { 0 } else { piece[i - 2] };
            // Small steps up and down both become small numbers.
            let steps: Vec<u16> = (0..piece.len())
                .map(|i| {
                    let step = piece[i].wrapping_sub(before(i)) as i16;
                    ((step << 1) ^ (step >> 15)) as u16
                })
                .collect();
            // The upper halves are nearly all zero, and pack best on their own.
            let mut bytes: Vec<u8> = steps.iter().map(|s| (s >> 8) as u8).collect();
            bytes.extend(steps.iter().map(|s| *s as u8));
            let mut packed = DeflateEncoder::new(Vec::new(), Compression::fast());
            packed.write_all(&bytes)?;
            packed.finish()
        })
        .collect::<std::io::Result<_>>()?;
    let mut out = (samples.len() as u64).to_le_bytes().to_vec();
    for piece in pieces {
        out.extend((piece.len() as u32).to_le_bytes());
        out.extend(piece);
    }
    Ok(out)
}

/// The samples again. `count` is how many there have to be.
pub(crate) fn unpack(bytes: &[u8], count: usize) -> Result<Vec<u16>> {
    let (length, mut rest) = bytes.split_first_chunk::<8>().context("it is too short")?;
    ensure!(u64::from_le_bytes(*length) == count as u64, "it belongs to another photo");
    let mut pieces = Vec::new();
    while !rest.is_empty() {
        let (length, more) = rest.split_first_chunk::<4>().context("it is cut off")?;
        let length = u32::from_le_bytes(*length) as usize;
        let (piece, more) = more.split_at_checked(length).context("it is cut off")?;
        pieces.push(piece);
        rest = more;
    }
    ensure!(pieces.len() == count.div_ceil(PIECE), "a piece is missing");
    let mut samples = vec![0u16; count];
    samples.par_chunks_mut(PIECE).zip(pieces).try_for_each(|(out, piece)| {
        let mut bytes = Vec::with_capacity(out.len() * 2);
        DeflateDecoder::new(piece).take(out.len() as u64 * 2 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() == out.len() * 2, "a piece has another size");
        let (high, low) = bytes.split_at(out.len());
        for i in 0..out.len() {
            let step = u16::from(high[i]) << 8 | u16::from(low[i]);
            let step = (step >> 1) ^ (step & 1).wrapping_neg();
            let before = if i < 2 { 0 } else { out[i - 2] };
            out[i] = before.wrapping_add(step);
        }
        Ok(())
    })?;
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Folder;

    #[test]
    fn samples_survive_being_packed() {
        // Smooth, with the largest steps there can be in between.
        let count = PIECE + 1001;
        let samples: Vec<u16> = (0..count)
            .map(|i| if i % 5000 < 4 { [0, 65535, 32768, 1][i % 4] } else { 900 + (i / 64) as u16 })
            .collect();
        let packed = pack(&samples).unwrap();
        assert!(packed.len() < count / 4, "{}", packed.len());
        assert!(unpack(&packed, count).unwrap() == samples);
        // Damage is noticed, whatever it is.
        assert!(unpack(&packed, count - 1).is_err());
        assert!(unpack(&packed[..packed.len() - 5], count).is_err());
        assert!(unpack(&[], count).is_err());
    }

    #[test]
    fn the_oldest_results_make_room() {
        let folder = Folder::new("saved");
        let saved = Saved::new(folder.0.clone(), 250);
        let names: Vec<String> = (0..4u8).map(|i| name(&[&[i]])).collect();
        let long_ago = |name: &str, seconds: u64| {
            let file = std::fs::File::options().append(true).open(saved.path(name)).unwrap();
            file.set_modified(SystemTime::now() - std::time::Duration::from_secs(seconds)).unwrap();
        };
        saved.keep(&names[0], &[0; 100]).unwrap();
        saved.keep(&names[1], &[1; 100]).unwrap();
        long_ago(&names[0], 100);
        long_ago(&names[1], 50);
        // Using it makes it young again.
        assert_eq!(saved.load(&names[0]).unwrap(), [0; 100]);
        saved.keep(&names[2], &[2; 100]).unwrap();
        assert_eq!([0, 1, 2].map(|i| saved.has(&names[i])), [true, false, true]);
        assert_eq!(saved.size(), 200);
        // Something too large for the limit is still kept while it is needed.
        saved.keep(&names[3], &[3; 1000]).unwrap();
        assert_eq!([0, 2, 3].map(|i| saved.has(&names[i])), [false, false, true]);
        saved.clear();
        assert!(saved.size() == 0 && saved.load(&names[3]).is_none());
    }

    #[test]
    fn names_tell_what_goes_in_apart() {
        assert_ne!(name(&[b"ab", b"c"]), name(&[b"a", b"bc"]));
        assert_eq!(name(&[b"ab"]), name(&[b"ab"]));
    }
}
