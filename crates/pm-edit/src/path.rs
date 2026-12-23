//! Lines drawn by hand, for brushes and healing. Undo keeps hundreds of copies
//! of an edit, so a line is small and shared between them.

use std::sync::Arc;

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One place the brush passed. Coordinates are fractions of the photo as it was
/// taken, and may lie a little outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dab {
    x: u16,
    y: u16,
    pressure: u8,
}

/// How far outside the photo a line can go.
const OUTSIDE: f32 = 0.25;
const SPAN: f32 = 1.0 + 2.0 * OUTSIDE;

impl Dab {
    pub fn new([x, y]: [f32; 2], pressure: f32) -> Self {
        let fine = |v: f32| ((v + OUTSIDE) / SPAN * 65535.0).round().clamp(0.0, 65535.0) as u16;
        Self { x: fine(x), y: fine(y), pressure: (pressure * 255.0).round() as u8 }
    }

    pub fn at(self) -> [f32; 2] {
        [self.x, self.y].map(|v| f32::from(v) / 65535.0 * SPAN - OUTSIDE)
    }

    /// From 0 to 1. A mouse always presses fully.
    pub fn pressure(self) -> f32 {
        f32::from(self.pressure) / 255.0
    }
}

/// A line through a number of places, or a single one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path(Arc<[Dab]>);

impl Default for Path {
    fn default() -> Self {
        Self(Arc::from([]))
    }
}

impl FromIterator<Dab> for Path {
    fn from_iter<T: IntoIterator<Item = Dab>>(dabs: T) -> Self {
        Self(dabs.into_iter().collect())
    }
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

impl Path {
    pub fn point(at: [f32; 2]) -> Self {
        [Dab::new(at, 1.0)].into_iter().collect()
    }

    pub fn dabs(&self) -> &[Dab] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The same line moved elsewhere.
    pub fn moved(&self, [x, y]: [f32; 2]) -> Self {
        let moved = |d: &Dab| Dab::new([d.at()[0] + x, d.at()[1] + y], d.pressure());
        self.0.iter().map(moved).collect()
    }

    /// The middle of the box around the line.
    pub fn middle(&self) -> [f32; 2] {
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        for at in self.0.iter().map(|d| d.at()) {
            low = std::array::from_fn(|i| low[i].min(at[i]));
            high = std::array::from_fn(|i| high[i].max(at[i]));
        }
        if self.is_empty() { [0.5; 2] } else { [0, 1].map(|i| (low[i] + high[i]) / 2.0) }
    }

    /// Leaves out places that hardly change the line (Ramer, 1972; Douglas and
    /// Peucker, 1973). `unit` turns fractions of the photo into lengths, which
    /// `tolerance` is one of.
    pub fn simplified(&self, unit: [f32; 2], tolerance: f32) -> Self {
        let dabs = &self.0;
        if dabs.len() < 3 {
            return self.clone();
        }
        // A change in pressure counts like a bend in the line.
        let press = tolerance / 0.04;
        let place = |d: Dab| [d.at()[0] * unit[0], d.at()[1] * unit[1], d.pressure() * press];
        let mut keep = vec![false; dabs.len()];
        keep[0] = true;
        keep[dabs.len() - 1] = true;
        let mut left = vec![(0, dabs.len() - 1)];
        while let Some((from, to)) = left.pop() {
            let (a, b) = (place(dabs[from]), place(dabs[to]));
            let off = |i: &usize| distance(place(dabs[*i]), a, b);
            let furthest = (from + 1..to).max_by(|i, j| off(i).total_cmp(&off(j)));
            if let Some(middle) = furthest.filter(|i| off(i) > tolerance) {
                keep[middle] = true;
                left.extend([(from, middle), (middle, to)]);
            }
        }
        dabs.iter().zip(keep).filter(|(_, keep)| *keep).map(|(d, _)| *d).collect()
    }

    /// Short text: each number is the difference from the one before, five bits
    /// to a letter.
    fn write(&self) -> String {
        let mut text = String::with_capacity(self.0.len() * 6);
        let mut before = [0i32; 3];
        for dab in self.0.iter() {
            let now = [i32::from(dab.x), i32::from(dab.y), i32::from(dab.pressure)];
            for (now, before) in now.iter().zip(before) {
                let change = now - before;
                let mut left = ((change << 1) ^ (change >> 31)) as u32;
                while left >= 32 {
                    text.push(char::from(DIGITS[(left & 31 | 32) as usize]));
                    left >>= 5;
                }
                text.push(char::from(DIGITS[left as usize]));
            }
            before = now;
        }
        text
    }

    fn read(text: &str) -> Option<Self> {
        let mut numbers = Vec::new();
        let (mut number, mut shift) = (0u32, 0);
        for letter in text.bytes() {
            let digit = DIGITS.iter().position(|d| *d == letter)? as u32;
            number |= (digit & 31).checked_shl(shift)?;
            shift += 5;
            if digit < 32 {
                numbers.push((number >> 1) as i32 ^ -((number & 1) as i32));
                (number, shift) = (0, 0);
            }
        }
        let (dabs, rest) = numbers.as_chunks::<3>();
        if shift != 0 || !rest.is_empty() {
            return None;
        }
        let mut now = [0i32; 3];
        let read = dabs.iter().map(|change| {
            for (now, change) in now.iter_mut().zip(change) {
                *now = now.checked_add(*change)?;
            }
            let [x, y, pressure] = now;
            Some(Dab {
                x: x.try_into().ok()?,
                y: y.try_into().ok()?,
                pressure: pressure.try_into().ok()?,
            })
        });
        read.collect()
    }
}

/// From a point to the line between two others.
fn distance(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> f32 {
    let along: [f32; 3] = std::array::from_fn(|i| b[i] - a[i]);
    let from: [f32; 3] = std::array::from_fn(|i| p[i] - a[i]);
    let dot = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| a[i] * b[i]).sum::<f32>();
    let length = dot(along, along);
    let t = if length > 0.0 { (dot(from, along) / length).clamp(0.0, 1.0) } else { 0.0 };
    let off: [f32; 3] = std::array::from_fn(|i| from[i] - along[i] * t);
    dot(off, off).sqrt()
}

impl Serialize for Path {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.write())
    }
}

impl<'de> Deserialize<'de> for Path {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Self::read(&text).ok_or_else(|| D::Error::custom("this is not a path"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_survives_a_file_and_stays_small() {
        let circle: Path = (0..200)
            .map(|i| {
                let (sin, cos) = (i as f32 * 0.03).sin_cos();
                Dab::new([0.5 + 0.7 * cos, 0.5 + 0.2 * sin], i as f32 / 200.0)
            })
            .collect();
        let text = serde_json::to_string(&circle).unwrap();
        assert_eq!(serde_json::from_str::<Path>(&text).unwrap(), circle);
        assert!(text.len() < 200 * 8, "{}", text.len());
        for bad in ["\"A\"", "\"g\"", "\"é\"", "\"________\"", "7", "\"BAA\""] {
            assert!(serde_json::from_str::<Path>(bad).is_err(), "{bad}");
        }
        assert_eq!(serde_json::from_str::<Path>("\"\"").unwrap(), Path::default());
    }

    #[test]
    fn places_are_kept_closely() {
        for at in [[0.0, 1.0], [-0.2, 1.2], [0.123_456, 0.654_321]] {
            let kept = Dab::new(at, 0.5).at();
            assert!((0..2).all(|i| (kept[i] - at[i]).abs() < 2e-5), "{at:?} {kept:?}");
        }
        let far = Dab::new([9.0, f32::NAN], 7.0);
        assert_eq!((far.at()[0], far.pressure()), (1.25, 1.0));
    }

    #[test]
    fn simplifying_keeps_corners_and_changes_of_pressure() {
        let dab = |x: f32, y: f32, p: f32| Dab::new([x, y], p);
        let mut dabs: Vec<Dab> = (0..=50).map(|i| dab(i as f32 / 100.0, 0.5, 1.0)).collect();
        dabs.extend((1..=50).map(|i| dab(0.5, 0.5 + i as f32 / 200.0, 1.0)));
        let line: Path = dabs.into_iter().collect();
        let simple = line.simplified([1.0, 1.0], 0.001);
        assert_eq!(simple.dabs().len(), 3, "{simple:?}");
        assert_eq!(simple.dabs()[1], dab(0.5, 0.5, 1.0));

        let press = |i: i32| 1.0 - (i as f32 - 20.0).abs() / 20.0;
        let line: Path = (0..=40).map(|i| dab(i as f32 / 40.0, 0.5, press(i))).collect();
        assert_eq!(line.simplified([1.0, 1.0], 0.001).dabs().len(), 3);
    }
}
