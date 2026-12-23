//! DNG camera profiles (`.dcp`), as described in Adobe's public DNG
//! specification. The container is a small TIFF file.

use anyhow::{Context, Result, ensure};

type Mat3 = [[f32; 3]; 3];

/// Changes to hue, saturation and value, looked up by hue, saturation and value.
#[derive(Clone, Debug, PartialEq)]
pub struct HsvTable {
    pub hues: usize,
    pub saturations: usize,
    pub values: usize,
    /// Look the value up as sRGB instead of linear light.
    pub encoded: bool,
    /// Degrees, scale, scale. Saturation changes fastest, then hue, then value.
    pub data: Vec<[f32; 3]>,
}

impl HsvTable {
    fn mix(&self, other: &Self, weight: f32) -> Self {
        if self.data.len() != other.data.len() {
            return if weight < 0.5 { self.clone() } else { other.clone() };
        }
        let mix =
            |(a, b): (&[f32; 3], &[f32; 3])| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * weight);
        Self { data: self.data.iter().zip(&other.data).map(mix).collect(), ..self.clone() }
    }
}

/// What a profile says about one kind of light.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub kelvin: f32,
    /// XYZ to camera colour.
    pub to_camera: Mat3,
    /// White-balanced camera colour to XYZ under D50, if given.
    pub forward: Option<Mat3>,
    pub table: Option<HsvTable>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraProfile {
    pub name: String,
    pub camera: String,
    pub copyright: String,
    /// One or two, coolest numbers first.
    pub lights: Vec<Light>,
    pub look: Option<HsvTable>,
    /// From linear light to linear light. Empty means the usual one.
    pub tone_curve: Vec<[f32; 2]>,
    /// Stops.
    pub exposure: f32,
}

impl CameraProfile {
    /// The profile for light of a certain temperature.
    pub fn at(&self, kelvin: f32) -> Light {
        let first = &self.lights[0];
        let Some(second) = self.lights.get(1) else { return first.clone() };
        // Mixed evenly along the reciprocal of temperature, as specified.
        let span = 1.0 / first.kelvin - 1.0 / second.kelvin;
        let along = (1.0 / first.kelvin - 1.0 / kelvin.max(1000.0)) / span;
        let weight = if span.abs() < 1e-9 { 0.0 } else { along.clamp(0.0, 1.0) };
        let mix = |a: &Mat3, b: &Mat3| -> Mat3 {
            std::array::from_fn(|r| std::array::from_fn(|c| a[r][c] + (b[r][c] - a[r][c]) * weight))
        };
        Light {
            kelvin,
            to_camera: mix(&first.to_camera, &second.to_camera),
            forward: match (&first.forward, &second.forward) {
                (Some(a), Some(b)) => Some(mix(a, b)),
                (a, b) => a.or(*b),
            },
            table: match (&first.table, &second.table) {
                (Some(a), Some(b)) => Some(a.mix(b, weight)),
                (a, b) => a.clone().or_else(|| b.clone()),
            },
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file = Tiff::open(bytes)?;
        let matrix = |tag| -> Option<Mat3> {
            let v: [f32; 9] = file.numbers(tag)?.try_into().ok()?;
            Some([[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]])
        };
        let table = |dimensions, data, encoding: Option<u16>| -> Option<HsvTable> {
            let size = file.numbers(dimensions)?;
            let [hues, saturations, values] = size[..] else { return None };
            let numbers = file.numbers(data)?;
            let table = HsvTable {
                hues: hues as usize,
                saturations: saturations as usize,
                values: (values as usize).max(1),
                encoded: encoding.and_then(|t| file.numbers(t)).is_some_and(|v| v[0] == 1.0),
                data: numbers.as_chunks::<3>().0.to_vec(),
            };
            let count = table.hues.checked_mul(table.saturations)?.checked_mul(table.values)?;
            let good = table.hues >= 1 && table.saturations >= 2 && count == table.data.len();
            good.then_some(table)
        };
        // Colour matrix, light source, forward matrix and table for each light.
        let light = |colour, source, forward, data| -> Option<Light> {
            let to_camera = matrix(colour)?;
            Some(Light {
                kelvin: file.numbers(source).map_or(6504.0, |v| light_source(v[0] as u32)),
                to_camera,
                forward: matrix(forward),
                table: table(50937, data, Some(51107)),
            })
        };
        let mut lights: Vec<Light> =
            [light(50721, 50778, 50964, 50938), light(50722, 50779, 50965, 50939)]
                .into_iter()
                .flatten()
                .collect();
        ensure!(!lights.is_empty(), "this profile has no colour matrix");
        lights.sort_by(|a, b| a.kelvin.total_cmp(&b.kelvin));
        let curve = file.numbers(50940).unwrap_or_default();
        let mut tone_curve = curve.as_chunks::<2>().0.to_vec();
        let rising = tone_curve.windows(2).all(|w| w[1][0] > w[0][0]);
        if !rising || tone_curve.len() < 2 {
            tone_curve.clear();
        }
        let camera = file.text(50708).unwrap_or_default();
        Ok(Self {
            name: file.text(50936).filter(|n| !n.is_empty()).unwrap_or_else(|| camera.clone()),
            camera,
            copyright: file.text(50942).unwrap_or_default(),
            lights,
            look: table(50981, 50982, Some(51108)),
            tone_curve,
            exposure: file.numbers(51109).map_or(0.0, |v| v[0].clamp(-5.0, 5.0)),
        })
    }
}

/// The temperature of an EXIF light source.
fn light_source(code: u32) -> f32 {
    match code {
        3 | 17 | 24 => 2856.0,
        2 | 14 => 4150.0,
        13 => 5000.0,
        15 => 3450.0,
        23 => 5003.0,
        1 | 4 | 9 | 18 | 20 => 5503.0,
        10 | 19 | 22 => 7504.0,
        11 => 7500.0,
        12 => 6430.0,
        _ => 6504.0,
    }
}

/// Just enough TIFF to read the first directory of a profile.
struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
    /// Tag, type, count, and where the entry's value field is.
    entries: Vec<(u16, u16, usize, usize)>,
}

impl<'a> Tiff<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self> {
        let little = match bytes.get(..2) {
            Some(b"II") => true,
            Some(b"MM") => false,
            _ => anyhow::bail!("this is not a camera profile"),
        };
        let mut file = Self { bytes, little, entries: Vec::new() };
        let magic = file.u16(2).context("the profile is empty")?;
        ensure!(magic == 0x4352 || magic == 42, "this is not a camera profile");
        let start = file.u32(4).context("the profile is cut short")? as usize;
        let count = file.u16(start).context("the profile is cut short")? as usize;
        for i in 0..count {
            let at = start + 2 + i * 12;
            let entry =
                || Some((file.u16(at)?, file.u16(at + 2)?, file.u32(at + 4)? as usize, at + 8));
            file.entries.push(entry().context("the profile is cut short")?);
        }
        Ok(file)
    }

    fn get<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.bytes.get(at..at.checked_add(N)?)?.try_into().ok()
    }

    fn u16(&self, at: usize) -> Option<u16> {
        self.get(at).map(if self.little { u16::from_le_bytes } else { u16::from_be_bytes })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        self.get(at).map(if self.little { u32::from_le_bytes } else { u32::from_be_bytes })
    }

    fn find(&self, tag: u16) -> Option<(u16, usize, usize)> {
        let (_, kind, count, field) = *self.entries.iter().find(|e| e.0 == tag)?;
        let width = match kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        let length = count.checked_mul(width)?;
        let at = if length <= 4 { field } else { self.u32(field)? as usize };
        // Checked here, so a false count cannot ask for a huge amount of memory.
        self.bytes.get(at..at.checked_add(length)?)?;
        (count > 0).then_some((kind, count, at))
    }

    fn numbers(&self, tag: u16) -> Option<Vec<f32>> {
        let (kind, count, at) = self.find(tag)?;
        let one = |i: usize| -> Option<f32> {
            Some(match kind {
                1 | 7 => f32::from(*self.bytes.get(at + i)?),
                3 => f32::from(self.u16(at + i * 2)?),
                4 => self.u32(at + i * 4)? as f32,
                9 => self.u32(at + i * 4)? as i32 as f32,
                11 => f32::from_bits(self.u32(at + i * 4)?),
                5 => self.u32(at + i * 8)? as f32 / self.u32(at + i * 8 + 4)? as f32,
                10 => {
                    let (n, d) = (self.u32(at + i * 8)? as i32, self.u32(at + i * 8 + 4)? as i32);
                    (f64::from(n) / f64::from(d)) as f32
                }
                _ => return None,
            })
        };
        let numbers: Option<Vec<f32>> = (0..count).map(one).collect();
        numbers.filter(|v| v.iter().all(|n| n.is_finite()))
    }

    fn text(&self, tag: u16) -> Option<String> {
        let (_, count, at) = self.find(tag)?;
        let bytes = self.bytes.get(at..at + count)?;
        Some(String::from_utf8_lossy(bytes).trim_end_matches('\0').trim().to_owned())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a profile file from tags of floats and text.
    pub(crate) fn file(tags: &[(u16, u16, Vec<u8>, u32)]) -> Vec<u8> {
        let mut out = b"IIRC\x08\0\0\0".to_vec();
        out.extend((tags.len() as u16).to_le_bytes());
        let mut data: Vec<u8> = Vec::new();
        let start = 8 + 2 + tags.len() * 12 + 4;
        for (tag, kind, bytes, count) in tags {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(count.to_le_bytes());
            if bytes.len() <= 4 {
                let mut small = bytes.clone();
                small.resize(4, 0);
                out.extend(small);
            } else {
                out.extend(((start + data.len()) as u32).to_le_bytes());
                data.extend(bytes);
            }
        }
        out.extend([0; 4]);
        out.extend(data);
        out
    }

    pub(crate) fn floats(tag: u16, values: &[f32]) -> (u16, u16, Vec<u8>, u32) {
        (tag, 11, values.iter().flat_map(|v| v.to_le_bytes()).collect(), values.len() as u32)
    }

    fn rationals(tag: u16, values: &[f32]) -> (u16, u16, Vec<u8>, u32) {
        let one = |v: &f32| [((v * 10000.0) as i32).to_le_bytes(), 10000i32.to_le_bytes()].concat();
        (tag, 10, values.iter().flat_map(one).collect(), values.len() as u32)
    }

    fn short(tag: u16, value: u16) -> (u16, u16, Vec<u8>, u32) {
        (tag, 3, value.to_le_bytes().to_vec(), 1)
    }

    pub(crate) fn sample() -> Vec<u8> {
        let table = |hue: f32| -> Vec<f32> { [hue, 1.0, 1.0].repeat(6 * 2) };
        file(&[
            (50708, 2, b"Canon EOS M50 Mark II\0".to_vec(), 22),
            rationals(50721, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
            rationals(50722, &[0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
            short(50778, 17),
            short(50779, 21),
            (50936, 2, b"Test\0".to_vec(), 5),
            (50937, 4, [6u32, 2, 1].iter().flat_map(|v| v.to_le_bytes()).collect(), 3),
            floats(50938, &table(10.0)),
            floats(50939, &table(30.0)),
            floats(50940, &[0.0, 0.0, 0.5, 0.7, 1.0, 1.0]),
        ])
    }

    #[test]
    fn a_profile_mixes_its_two_lights() {
        let profile = CameraProfile::parse(&sample()).unwrap();
        assert_eq!((profile.name.as_str(), profile.lights.len()), ("Test", 2));
        assert_eq!(profile.camera, "Canon EOS M50 Mark II");
        assert_eq!(profile.tone_curve.len(), 3);
        let at = |kelvin| profile.at(kelvin);
        assert_eq!(at(2000.0).table.unwrap().data[0][0], 10.0);
        assert_eq!(at(9000.0).table.unwrap().data[0][0], 30.0);
        let middle = 2.0 / (1.0 / 2856.0 + 1.0 / 6504.0);
        assert!((at(middle).table.unwrap().data[0][0] - 20.0).abs() < 0.01);
        assert!((at(middle).to_camera[0][0] - 0.75).abs() < 0.001);
    }

    #[test]
    fn damaged_profiles_are_refused_without_crashing() {
        let good = sample();
        for length in 0..good.len() {
            let _ = CameraProfile::parse(&good[..length]);
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] = 0xff;
            let _ = CameraProfile::parse(&bad);
        }
        assert!(CameraProfile::parse(b"not a profile at all").is_err());
    }
}
