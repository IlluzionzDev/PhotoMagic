use std::io::Read;

use anyhow::{Context, Result, bail, ensure};

/// The colours a LUT's red, green and blue stand for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Primaries {
    #[default]
    Srgb,
    AdobeRgb,
    ProPhoto,
    DisplayP3,
    Rec2020,
}

/// How a LUT's inputs and outputs are encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gamma {
    Linear,
    #[default]
    Srgb,
    /// ProPhoto's own curve, near enough.
    Power18,
    Power22,
    Rec2020,
}

/// A table from colours to colours.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut {
    /// Entries along each side.
    pub size: usize,
    /// Red changes fastest, then green, then blue.
    pub data: Vec<[f32; 3]>,
    pub primaries: Primaries,
    pub gamma: Gamma,
    /// For black and white, so the interface can offer the grey mixer.
    pub monochrome: bool,
}

/// In the order that presets and our own `.cube` files number them.
const PRIMARIES: [Primaries; 5] = [
    Primaries::Srgb,
    Primaries::AdobeRgb,
    Primaries::ProPhoto,
    Primaries::DisplayP3,
    Primaries::Rec2020,
];
const GAMMAS: [Gamma; 5] =
    [Gamma::Linear, Gamma::Srgb, Gamma::Power18, Gamma::Power22, Gamma::Rec2020];

/// A comment to other apps.
const COLOURS_NOTE: &str = "#PhotoMagic colours";

/// Larger tables are only a waste of memory.
const LARGEST: usize = 65;

impl Lut {
    /// Works out a table from a function on sRGB-encoded colour.
    pub fn from_fn(size: usize, f: impl Fn([f32; 3]) -> [f32; 3]) -> Self {
        let at = |i: usize| i as f32 / (size - 1) as f32;
        let mut data = Vec::with_capacity(size.pow(3));
        for b in 0..size {
            for g in 0..size {
                data.extend((0..size).map(|r| f([at(r), at(g), at(b)]).map(|v| v.clamp(0.0, 1.0))));
            }
        }
        Self {
            size,
            data,
            primaries: Primaries::default(),
            gamma: Gamma::default(),
            monochrome: false,
        }
    }

    /// What the table holds for a colour between its entries, as the renderer
    /// reads it: from the four entries on the way from the lowest of the eight
    /// around the colour to the highest, along the direction in which the colour
    /// is furthest along first. A grey is then made of greys alone.
    pub fn sample(&self, colour: [f32; 3]) -> [f32; 3] {
        let last = self.size - 1;
        let at = colour.map(|v| v.clamp(0.0, 1.0) * last as f32);
        let low = at.map(|v| (v as usize).min(last.saturating_sub(1)));
        let part: [f32; 3] = std::array::from_fn(|axis| at[axis] - low[axis] as f32);
        let mut order = [0, 1, 2];
        order.sort_by(|a, b| part[*b].total_cmp(&part[*a]));
        let entry = |index: [usize; 3]| {
            let [r, g, b] = index.map(|i| i.min(last));
            self.data[(b * self.size + g) * self.size + r]
        };
        let mut index = low;
        let mut share = 1.0 - part[order[0]];
        let mut out = entry(index).map(|v| v * share);
        for (step, axis) in order.into_iter().enumerate() {
            index[axis] += 1;
            share = part[axis] - order.get(step + 1).map_or(0.0, |next| part[*next]);
            let colour = entry(index);
            (0..3).for_each(|c| out[c] += colour[c] * share);
        }
        out
    }

    /// Reads the colour tables inside Lightroom presets: compressed, and written
    /// as text with 85 different characters.
    pub fn from_preset(text: &str) -> Result<Self> {
        const DIGITS: &[u8; 85] = b"0123456789abcdefghijklmnopqrstuvwxyz\
            ABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?`'|()[]{}@%$#";
        let mut bytes = Vec::with_capacity(text.len() / 5 * 4 + 4);
        let text: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        for group in text.chunks(5) {
            let mut value = 0u32;
            for letter in group.iter().rev() {
                let digit = DIGITS.iter().position(|d| d == letter);
                let digit = digit.context("the colour table is damaged")? as u32;
                value = value.wrapping_mul(85).wrapping_add(digit);
            }
            bytes.extend_from_slice(&value.to_le_bytes()[..group.len() - 1]);
        }
        let packed = bytes.get(4..).context("the colour table is empty")?;
        // The largest allowed is 32 steps a side, which is 197 KB.
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(packed)
            .take(1 << 20)
            .read_to_end(&mut raw)
            .context("the colour table is damaged")?;

        let word = |at: usize| -> Result<u32> {
            let bytes = raw.get(at..at + 4).context("the colour table is cut short")?;
            Ok(u32::from_le_bytes(bytes.try_into()?))
        };
        ensure!(word(0)? == 1 && word(4)? == 1, "this kind of colour table is not known");
        let (sides, size) = (word(8)?, word(12)? as usize);
        let (count, largest) = match sides {
            1 => (size, 4096),
            3 => (size.saturating_pow(3), 32),
            _ => bail!("this kind of colour table is not known"),
        };
        ensure!((2..=largest).contains(&size), "a table of size {size} makes no sense");
        let end = 16 + count * 6;
        let entries = raw.get(16..end).context("the colour table is cut short")?;
        let mut entries = entries.as_chunks::<6>().0.iter();
        // What is stored is the difference from leaving the colour alone.
        let mut entry = |steps: [usize; 3]| -> [f32; 3] {
            let stored = entries.next().copied().unwrap_or_default();
            std::array::from_fn(|c| {
                let difference = u16::from_le_bytes([stored[c * 2], stored[c * 2 + 1]]);
                let alone = (steps[c] * 65535 + (size - 1) / 2) / (size - 1);
                f32::from(difference.wrapping_add(alone as u16)) / 65535.0
            })
        };
        let mut lut = if sides == 1 {
            let line: Vec<[f32; 3]> = (0..size).map(|i| entry([i; 3])).collect();
            Self::from_line(&line, |colour| colour)
        } else {
            // Blue changes fastest here.
            let mut data = vec![[0.0; 3]; count];
            for r in 0..size {
                for g in 0..size {
                    for b in 0..size {
                        data[(b * size + g) * size + r] = entry([r, g, b]);
                    }
                }
            }
            Self { size, data, ..Self::from_fn(2, |colour| colour) }
        };
        let primaries = PRIMARIES.get(word(end)? as usize);
        lut.primaries = *primaries.context("the colour table is for unknown colours")?;
        let gamma = GAMMAS.get(word(end + 4)? as usize);
        lut.gamma = *gamma.context("the colour table has an unknown curve")?;
        Ok(lut)
    }

    /// A table from one curve per channel.
    fn from_line(line: &[[f32; 3]], input: impl Fn([f32; 3]) -> [f32; 3]) -> Self {
        let last = line.len() - 1;
        Self::from_fn(33, |colour| {
            let x = input(colour);
            std::array::from_fn(|c| {
                let at = x[c] * last as f32;
                let i = (at as usize).min(last - 1);
                let (a, b) = (line[i][c], line[i + 1][c]);
                a + (b - a) * (at - i as f32)
            })
        })
    }

    /// Writes a `.cube` file that `from_cube` reads back. Other apps can use it
    /// too, though they will not see our note on which colours it is for.
    pub fn to_cube(&self) -> String {
        let mut text = format!(
            "# Made by PhotoMagic\n{COLOURS_NOTE} {} {}\nLUT_3D_SIZE {}\n",
            self.primaries as u8, self.gamma as u8, self.size
        );
        for [r, g, b] in &self.data {
            text += &format!("{r:.6} {g:.6} {b:.6}\n");
        }
        text
    }

    /// Reads a `.cube` file (the format Adobe published for Resolve and others).
    pub fn from_cube(text: &str) -> Result<Self> {
        let (mut low, mut high) = ([0.0f32; 3], [1.0f32; 3]);
        let (mut size, mut flat) = (None, false);
        let mut data = Vec::new();
        let (mut primaries, mut gamma) = (Primaries::default(), Gamma::default());
        for (number, line) in text.lines().enumerate() {
            if let Some(note) = line.strip_prefix(COLOURS_NOTE) {
                let mut numbers = note.split_whitespace().map(|n| n.parse::<usize>().ok());
                let mut next = || numbers.next().flatten().unwrap_or(usize::MAX);
                primaries = PRIMARIES.get(next()).copied().unwrap_or_default();
                gamma = GAMMAS.get(next()).copied().unwrap_or_default();
            }
            let line = line.split('#').next().unwrap_or_default().trim();
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else { continue };
            let mut three = || -> Result<[f32; 3]> {
                let mut next = || words.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
                next()
                    .zip(next())
                    .zip(next())
                    .map(|((a, b), c)| [a, b, c])
                    .with_context(|| format!("line {} should hold three numbers", number + 1))
            };
            match first {
                "TITLE" => {}
                "LUT_3D_SIZE" | "LUT_1D_SIZE" => {
                    flat = first == "LUT_1D_SIZE";
                    size = line.split_whitespace().nth(1).and_then(|v| v.parse::<usize>().ok());
                }
                "DOMAIN_MIN" => low = three()?,
                "DOMAIN_MAX" => high = three()?,
                "LUT_3D_INPUT_RANGE" | "LUT_1D_INPUT_RANGE" => {
                    let mut range = line.split_whitespace().skip(1).map(str::parse::<f32>);
                    if let (Some(Ok(a)), Some(Ok(b))) = (range.next(), range.next()) {
                        (low, high) = ([a; 3], [b; 3]);
                    }
                }
                word if word.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
                _ => {
                    let mut numbers = line.split_whitespace().map(str::parse::<f32>);
                    match (numbers.next(), numbers.next(), numbers.next()) {
                        (Some(Ok(r)), Some(Ok(g)), Some(Ok(b)))
                            if [r, g, b].iter().all(|v| v.is_finite()) =>
                        {
                            data.push([r, g, b]);
                        }
                        _ => bail!("line {} should hold three numbers", number + 1),
                    }
                    ensure!(data.len() <= 256usize.pow(3), "the table is too large");
                }
            }
        }
        let size = size.context("this file does not say how large its table is")?;
        ensure!((2..=65536).contains(&size), "a table of size {size} makes no sense");
        let expected = if flat { size } else { size.saturating_pow(3) };
        ensure!(data.len() == expected, "expected {expected} colours but found {}", data.len());
        ensure!((0..3).all(|c| high[c] > low[c]), "the input range is empty");

        let input = |colour: [f32; 3]| {
            std::array::from_fn::<f32, 3, _>(|c| {
                ((colour[c] - low[c]) / (high[c] - low[c])).clamp(0.0, 1.0)
            })
        };
        if flat {
            return Ok(Self::from_line(&data, input));
        }
        let whole = Self { size, data, primaries, gamma, monochrome: false };
        let plain = low == [0.0; 3] && high == [1.0; 3];
        if plain && size <= LARGEST {
            return Ok(whole);
        }
        let resized = Self::from_fn(size.min(LARGEST), |colour| whole.sample(input(colour)));
        Ok(Self { primaries, gamma, ..resized })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cube_file_is_read_with_red_changing_fastest() {
        let mut text = String::from("# made by hand\nTITLE \"Swap\"\nLUT_3D_SIZE 2\n\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text += &format!("{b} {g} {r}\n");
                }
            }
        }
        let lut = Lut::from_cube(&text).unwrap();
        let [r, g, b] = lut.sample([1.0, 0.25, 0.5]);
        assert!((r - 0.5).abs() < 1e-6 && (g - 0.25).abs() < 1e-6 && (b - 1.0).abs() < 1e-6);
    }

    #[test]
    fn flat_tables_and_input_ranges_work() {
        let text = "LUT_1D_SIZE 3\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n0 0 0\n0.5 1 0.2\n1 1 1\n";
        let [r, g, b] = Lut::from_cube(text).unwrap().sample([1.0; 3]);
        assert!((r - 0.5).abs() < 1e-5 && (g - 1.0).abs() < 1e-5 && (b - 0.2).abs() < 1e-5);
    }

    /// A table whose greys are grey, and whose every other entry has a tint.
    fn tinted_off_grey(size: usize) -> Lut {
        Lut::from_fn(size, |[r, g, b]| {
            let off = (r - g).abs() + (g - b).abs() + (b - r).abs();
            if off < 1e-6 { [r; 3] } else { [r + 0.2, g, b - 0.1] }
        })
    }

    #[test]
    fn greys_between_entries_are_made_of_greys_alone() {
        let lut = tinted_off_grey(5);
        for i in 0..=200 {
            let grey = i as f32 / 200.0;
            let [r, g, b] = lut.sample([grey; 3]);
            assert!((r - grey).abs() < 1e-5 && r == g && g == b, "{grey}: {r} {g} {b}");
        }
    }

    #[test]
    fn entries_come_out_as_they_are_and_what_lies_between_runs_evenly() {
        let lut =
            Lut::from_fn(9, |[r, g, b]| [0.7 * r + 0.2 * g, 0.5 * g + 0.1, b * 0.9 + 0.1 * r]);
        let mut seed = 7u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        // What is straight in the table stays straight wherever it is read.
        for _ in 0..500 {
            let [r, g, b] = [next(), next(), next()];
            let got = lut.sample([r, g, b]);
            let want = [0.7 * r + 0.2 * g, 0.5 * g + 0.1, b * 0.9 + 0.1 * r];
            assert!((0..3).all(|c| (got[c] - want[c]).abs() < 1e-5), "{got:?} {want:?}");
        }
        let lut = tinted_off_grey(3);
        assert_eq!(lut.sample([0.5, 0.0, 1.0]), [0.7, 0.0, 0.9]);
        assert_eq!(lut.sample([1.0, 1.0, 1.0]), [1.0; 3]);
    }

    #[test]
    fn damaged_files_are_refused() {
        for text in [
            "",
            "LUT_3D_SIZE 2\n0 0 0\n",
            "LUT_3D_SIZE 0\n",
            "LUT_3D_SIZE 99999999999\n",
            "LUT_3D_SIZE 4000000000\n0 0 0\n",
            "LUT_1D_SIZE 2\n0 0 0\n1 x 1\n",
            "LUT_1D_SIZE 2\n0 0 0\nNaN 1 1\n",
            "LUT_1D_SIZE 2\nDOMAIN_MAX 0 0 0\n0 0 0\n1 1 1\n",
        ] {
            assert!(Lut::from_cube(text).is_err(), "{text:?}");
        }
    }

    /// Packs a table the way presets do, from numbers made up here.
    fn packed(sides: u32, size: u32, entries: &[u16], primaries: u32) -> String {
        const DIGITS: &str = "0123456789abcdefghijklmnopqrstuvwxyz\
            ABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?`'|()[]{}@%$#";
        let mut raw: Vec<u8> =
            [1, 1, sides, size].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
        raw.extend(entries.iter().flat_map(|v| v.to_le_bytes()));
        raw.extend([primaries, 1, 0].iter().flat_map(|v| v.to_le_bytes()));
        raw.extend([0.0f64, 2.0].iter().flat_map(|v| v.to_le_bytes()));
        let mut bytes = (raw.len() as u32).to_le_bytes().to_vec();
        let mut encoder = flate2::write::ZlibEncoder::new(&mut bytes, Default::default());
        std::io::Write::write_all(&mut encoder, &raw).unwrap();
        encoder.finish().unwrap();
        let mut text = String::new();
        for group in bytes.chunks(4) {
            let mut four = [0; 4];
            four[..group.len()].copy_from_slice(group);
            let mut value = u32::from_le_bytes(four);
            for _ in 0..=group.len() {
                text.push(DIGITS.as_bytes()[(value % 85) as usize] as char);
                value /= 85;
            }
        }
        text
    }

    #[test]
    fn tables_from_presets_are_read() {
        // No difference anywhere means nothing changes.
        let same = Lut::from_preset(&packed(3, 3, &[0; 81], 2)).unwrap();
        assert_eq!((same.size, same.primaries), (3, Primaries::ProPhoto));
        let [r, g, b] = same.sample([0.25, 0.5, 0.9]);
        assert!((r - 0.25).abs() < 1e-4 && (g - 0.5).abs() < 1e-4 && (b - 0.9).abs() < 1e-4);

        // The second entry is a step along blue. Take its blue away.
        let mut entries = [0; 24];
        entries[5] = 1;
        let lut = Lut::from_preset(&packed(3, 2, &entries, 0)).unwrap();
        assert_eq!(lut.sample([0.0, 0.0, 1.0]), [0.0; 3]);
        assert_eq!(lut.sample([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert!(Lut::from_preset(&packed(1, 2, &[0; 6], 0)).is_ok());

        let good = packed(3, 3, &[0; 81], 0);
        for bad in ["", "~~~~~", "0000000000", &good[..good.len() / 2]] {
            assert!(Lut::from_preset(bad).is_err());
        }
        assert!(Lut::from_preset(&packed(3, 9999, &[0; 81], 0)).is_err());
        assert!(Lut::from_preset(&packed(3, 3, &[0; 81], 77)).is_err());
    }

    #[test]
    fn a_table_survives_being_written_as_a_cube_file() {
        let mut lut = Lut::from_fn(5, |[r, g, b]| [g * 0.5, b, r * r]);
        (lut.primaries, lut.gamma) = (Primaries::Rec2020, Gamma::Power22);
        let again = Lut::from_cube(&lut.to_cube()).unwrap();
        assert_eq!((again.primaries, again.gamma), (lut.primaries, lut.gamma));
        for (a, b) in again.data.iter().flatten().zip(lut.data.iter().flatten()) {
            assert!((a - b).abs() < 1e-5);
        }
    }
}
