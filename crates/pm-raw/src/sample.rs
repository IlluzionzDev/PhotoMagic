//! Small made-up RAW files (uncompressed DNG), so that tests and benchmarks do
//! not depend on anyone's photos.

use crate::tiff::{Entry, directory};

/// What to put in a made-up RAW file.
#[derive(Clone, Debug)]
pub struct Sample {
    pub width: u16,
    pub height: u16,
    /// Changes the picture, so that no two files are the same.
    pub seed: u32,
    /// `YYYY:MM:DD HH:MM:SS`
    pub taken: String,
    pub camera: (String, String),
    pub iso: u16,
    /// As in EXIF: 1 is upright, 6 and 8 are portraits.
    pub orientation: u16,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            width: 96,
            height: 64,
            seed: 1,
            taken: "2026:12:24 10:25:01".into(),
            camera: ("Sample".into(), "One".into()),
            iso: 200,
            orientation: 1,
        }
    }
}

impl Sample {
    pub fn dng(&self) -> Vec<u8> {
        let (width, height) = (usize::from(self.width), usize::from(self.height));
        let mut state = self.seed.wrapping_mul(2_654_435_761) | 1;
        let mut pixels = Vec::with_capacity(width * height * 2);
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let slope = 600 + (x * 6000 / width + y * 6000 / height) as u32;
                pixels.extend(((slope + state % 300) as u16).to_le_bytes());
            }
        }
        // The exposure goes first, as the main directory points to it.
        let mut out = b"II*\0\0\0\0\0".to_vec();
        let exif_at = out.len() as u32;
        directory(
            &mut out,
            &[
                (0x829a, Entry::Ratio(vec![(1, 250)])),
                (0x829d, Entry::Ratio(vec![(28, 10)])),
                (0x8827, Entry::Short(vec![self.iso])),
                (0x9003, Entry::Text(self.taken.clone())),
                (0x920a, Entry::Ratio(vec![(35, 1)])),
                (0xa434, Entry::Text("Sample 35mm".into())),
            ],
        );
        let main_at = out.len() as u32;
        out[4..8].copy_from_slice(&main_at.to_le_bytes());
        let matrix = [8000, -2000, -500, -4000, 12000, 2000, -800, 2400, 7000];
        let entries = |pixels_at: u32| {
            [
                (0x00fe, Entry::Long(vec![0])),
                (0x0100, Entry::Long(vec![self.width.into()])),
                (0x0101, Entry::Long(vec![self.height.into()])),
                (0x0102, Entry::Short(vec![16])),
                (0x0103, Entry::Short(vec![1])),
                (0x0106, Entry::Short(vec![32803])),
                (0x010f, Entry::Text(self.camera.0.clone())),
                (0x0110, Entry::Text(self.camera.1.clone())),
                (0x0111, Entry::Long(vec![pixels_at])),
                (0x0112, Entry::Short(vec![self.orientation])),
                (0x0115, Entry::Short(vec![1])),
                (0x0116, Entry::Long(vec![self.height.into()])),
                (0x0117, Entry::Long(vec![pixels.len() as u32])),
                (0x828d, Entry::Short(vec![2, 2])),
                (0x828e, Entry::Bytes(vec![0, 1, 1, 2])),
                (0x8769, Entry::Long(vec![exif_at])),
                (0xc612, Entry::Bytes(vec![1, 4, 0, 0])),
                (0xc61a, Entry::Short(vec![512])),
                (0xc61d, Entry::Long(vec![16000])),
                (0xc621, Entry::SignedRatio(matrix.map(|n| (n, 10_000)).to_vec())),
                (0xc628, Entry::Ratio(vec![(1, 2), (1, 1), (2, 3)])),
                (0xc65a, Entry::Short(vec![21])),
            ]
        };
        // Written twice, the second time knowing where it ends.
        let start = out.len();
        directory(&mut out, &entries(0));
        let pixels_at = out.len() as u32;
        out.truncate(start);
        directory(&mut out, &entries(pixels_at));
        out.extend(pixels);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhotoFile;

    #[test]
    fn a_sample_is_a_proper_raw_file() {
        let path = std::env::temp_dir().join(format!("pm-sample-{}.dng", std::process::id()));
        std::fs::write(&path, Sample { orientation: 6, ..Default::default() }.dng()).unwrap();
        let file = PhotoFile::open(&path).unwrap();
        let (info, size, photo) = (file.info().unwrap(), file.size().unwrap(), file.decode());
        std::fs::remove_file(&path).unwrap();
        let photo = photo.unwrap();
        assert_eq!(
            (info.camera.as_str(), info.iso, info.lens.as_str()),
            ("Sample One", Some(200), "Sample 35mm")
        );
        assert_eq!(info.capture.taken.as_deref(), Some("2026:12:24 10:25:01"));
        assert_eq!((size, photo.width, photo.height, photo.quarter_turns), ((64, 96), 96, 64, 1));
        let mosaic = photo.mosaic().unwrap();
        assert_eq!((mosaic.black, mosaic.cfa), ([512.0; 4], [0, 1, 1, 2]));
        assert_eq!(photo.wb, [2.0, 1.0, 1.5]);
    }
}
