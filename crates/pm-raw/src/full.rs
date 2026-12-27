//! Where a sensor is full.
//!
//! A file says how much its sensor can hold, the white level, and that number
//! is what "white" means for the brightness of the photo. It is not where the
//! pixels stop counting. Many cameras write a cautious number and go on
//! measuring well above it: at some settings by half a stop. A few stop below
//! it. And the kinds of pixel of one sensor may stop at different numbers.
//!
//! Treating light above the white level as lost throws away highlights that
//! were recorded. Believing a pixel that has stopped counting gives highlights
//! a colour they never had. So the photo itself is asked: where pixels are
//! full, a great many of them have the very same number, far more than have the
//! numbers just below it. Nothing that a sensor still measures does that, since
//! light is never that even.

use rayon::prelude::*;

/// Where to start looking, in parts of what the file says the sensor can hold.
const FROM: f32 = 0.6;
/// Where to start counting, to know what is usual below the first place looked
/// at.
const COUNT_FROM: f32 = 0.5;
/// How many pixels are looked at together.
const RUN: usize = 64;
/// How many pixels must share a number for it to be where the sensor is full.
const ENOUGH: u32 = 32;
/// How many times more than usual just below it.
const OVER_USUAL: u32 = 8;
/// And how many times more than each of the three numbers before it.
const OVER_BEFORE: u32 = 4;

/// The number at which each of the four kinds of pixel of a mosaic is full.
/// Where the photo does not show it, that is the lowest that it shows for
/// another kind; and if nothing in the photo is full, the highest number that
/// is in it, or what the file says if that is more.
pub fn measure(samples: &[u16], width: usize, black: [f32; 4], white: [f32; 4]) -> [f32; 4] {
    let range = |kind: usize| (white[kind] - black[kind]).max(1.0);
    let at = |kind: usize, part: f32| (black[kind] + part * range(kind)).clamp(0.0, 65535.0) as u16;
    let from: [u16; 4] = std::array::from_fn(|kind| at(kind, FROM));
    let counted: [u16; 4] = std::array::from_fn(|kind| at(kind, COUNT_FROM));
    let lowest = *counted.iter().min().unwrap_or(&0);
    let counts = histograms(samples, width, lowest);
    let count = |kind: usize, value: usize| counts[kind][value - lowest as usize];
    let highest = u16::MAX as usize;

    let found: [Option<f32>; 4] = std::array::from_fn(|kind| {
        // Numbers that no pixel has say nothing about how many usually have
        // one: some cameras use only every second or fourth number.
        let mut before: Vec<(usize, u32)> = Vec::new();
        let mut full = None;
        for value in counted[kind] as usize..=highest {
            let here = count(kind, value);
            if here == 0 {
                continue;
            }
            let looked_at = value >= from[kind] as usize;
            if looked_at && here >= ENOUGH && stands_out(&before, value, here, black[kind]) {
                full = Some(value as f32);
                break;
            }
            before.push((value, here));
        }
        full
    });

    // As parts of what the file says, so that kinds with other levels compare.
    let part = |kind: usize, value: f32| (value - black[kind]) / range(kind);
    let least = (0..4).filter_map(|kind| found[kind].map(|value| part(kind, value)));
    let least = least.fold(f32::MAX, f32::min);
    std::array::from_fn(|kind| match found[kind] {
        Some(value) => value,
        None if least < f32::MAX => black[kind] + least * range(kind),
        None => {
            // A few stuck pixels are not the photo.
            let mut left = 4;
            let top = (from[kind] as usize..=highest).rev().find(|&value| {
                left -= count(kind, value).min(left);
                left == 0
            });
            white[kind].max(top.unwrap_or(0) as f32)
        }
    })
}

/// Whether so many pixels have one number that the sensor must be full there.
/// `before` are the numbers below it that pixels have, and how many.
fn stands_out(before: &[(usize, u32)], value: usize, here: u32, black: f32) -> bool {
    let near = before.iter().rev().take(3);
    if near.clone().any(|&(_, count)| here < OVER_BEFORE * count) {
        return false;
    }
    // From half a hundredth to two hundredths of the light below it.
    let above_black = (value as f32 - black).max(1.0);
    let (far, close) = (value as f32 - 0.02 * above_black, value as f32 - 0.005 * above_black);
    let mut usual: Vec<u32> = before
        .iter()
        .rev()
        .take_while(|&&(at, _)| at as f32 >= far)
        .filter(|&&(at, _)| at as f32 <= close)
        .map(|&(_, count)| count)
        .collect();
    usual.sort_unstable();
    let usual = usual.get(usual.len() / 2).copied().unwrap_or(0);
    here >= OVER_USUAL * usual.max(1)
}

/// How many pixels of each kind have each number from `lowest` up.
fn histograms(samples: &[u16], width: usize, lowest: u16) -> [Vec<u32>; 4] {
    let bins = usize::from(u16::MAX - lowest) + 1;
    let empty = || [(); 4].map(|()| vec![0u32; bins]);
    // A few large parts, as each needs counts of its own: of an even number of
    // rows, so that the kinds are in step.
    let rows = (samples.len() / width.max(1)).div_ceil(rayon::current_num_threads().max(1));
    samples
        .par_chunks(width.max(1) * rows.next_multiple_of(2).max(2))
        .fold(empty, |mut counts, rows| {
            for (y, row) in rows.chunks_exact(width).enumerate() {
                // Most of a photo is darker than this: runs of it are passed
                // over many pixels at once.
                for (run, values) in row.chunks(RUN).enumerate() {
                    if values.iter().fold(0, |most, &value| most.max(value)) < lowest {
                        continue;
                    }
                    for (x, &value) in values.iter().enumerate() {
                        if value >= lowest {
                            let kind = (y & 1) * 2 + ((run * RUN + x) & 1);
                            counts[kind][usize::from(value - lowest)] += 1;
                        }
                    }
                }
            }
            counts
        })
        .reduce(empty, |mut a, b| {
            for (a, b) in a.iter_mut().zip(&b) {
                for (a, b) in a.iter_mut().zip(b) {
                    *a += b;
                }
            }
            a
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 400;
    const HEIGHT: usize = 300;
    const BLACK: [f32; 4] = [512.0; 4];
    const WHITE: [f32; 4] = [14338.0; 4];

    /// Numbers that look random and are the same every time.
    struct Chance(u64);

    impl Chance {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        fn bell(&mut self) -> f32 {
            let (a, b) = (self.next().max(1e-7), self.next());
            (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
        }
    }

    /// A sensor's view of light that grows from left to right up to `most`
    /// times what the file calls white, each kind of pixel stopping at its own
    /// number.
    fn sensor(most: f32, full: [u16; 4], step: u16) -> Vec<u16> {
        let mut chance = Chance(0x9e37_79b9_7f4a_7c15);
        (0..WIDTH * HEIGHT)
            .map(|i| {
                let (x, y) = (i % WIDTH, i / WIDTH);
                let level = most * x as f32 / WIDTH as f32 * (WHITE[0] - BLACK[0]);
                let noisy = BLACK[0] + level + chance.bell() * (16.0 + level * 0.5).sqrt();
                let value = (noisy.clamp(0.0, 65535.0) as u16).min(full[(y & 1) * 2 + (x & 1)]);
                value / step * step
            })
            .collect()
    }

    #[test]
    fn each_kind_of_pixel_is_full_where_its_numbers_pile_up() {
        // Above what the file says, below it, and not the same for each kind.
        for full in [[16383; 4], [13416; 4], [16383, 15718, 15701, 16353], [13900; 4]] {
            let samples = sensor(1.6, full, 1);
            assert_eq!(measure(&samples, WIDTH, BLACK, WHITE), full.map(f32::from), "{full:?}");
        }
    }

    #[test]
    fn a_great_deal_of_light_just_where_looking_starts_is_not_a_full_sensor() {
        // Most of the photo is as bright as the first number that is looked
        // at: thousands of pixels have each number around there.
        let mut chance = Chance(5);
        let mut samples = sensor(1.6, [16383, 15718, 15701, 16353], 1);
        for (i, sample) in samples.iter_mut().enumerate() {
            if i % WIDTH < WIDTH * 3 / 5 {
                *sample = (512.0 + 0.6 * 13826.0 + chance.bell() * 20.0) as u16;
            }
        }
        assert_eq!(measure(&samples, WIDTH, BLACK, WHITE), [16383.0, 15718.0, 15701.0, 16353.0]);
    }

    #[test]
    fn a_sensor_that_uses_every_fourth_number_is_measured_too() {
        let samples = sensor(1.6, [16000; 4], 4);
        assert_eq!(measure(&samples, WIDTH, BLACK, WHITE), [16000.0; 4]);
    }

    #[test]
    fn a_kind_that_is_never_full_is_as_full_as_the_least_of_the_others() {
        // Red and blue never get there: a green light.
        let mut samples = sensor(1.6, [16383, 15718, 15701, 16383], 1);
        for (i, sample) in samples.iter_mut().enumerate() {
            let (x, y) = (i % WIDTH, i / WIDTH);
            if (x + y) % 2 == 0 {
                *sample = 512 + sample.saturating_sub(512) * 2 / 5;
            }
        }
        let full = measure(&samples, WIDTH, BLACK, WHITE);
        assert_eq!(full[1..3], [15718.0, 15701.0]);
        // The same part of what the file calls white as the lower green.
        let part = (15701.0 - 512.0) / (14338.0 - 512.0);
        for kind in [0, 3] {
            assert!((full[kind] - (512.0 + part * 13826.0)).abs() < 1.0, "{full:?}");
        }
    }

    #[test]
    fn a_photo_in_which_nothing_is_full_keeps_all_that_it_holds() {
        // Brighter than white, and not full: all of it is light.
        let samples = sensor(1.1, [u16::MAX; 4], 1);
        let full = measure(&samples, WIDTH, BLACK, WHITE);
        let top = f32::from(*samples.iter().max().unwrap());
        for kind in 0..4 {
            assert!(full[kind] > 15000.0 && full[kind] <= top, "{full:?}, top {top}");
        }
        // Darker than white: what the file says stands.
        let samples = sensor(0.5, [u16::MAX; 4], 1);
        assert_eq!(measure(&samples, WIDTH, BLACK, WHITE), WHITE);
        // A few stuck pixels do not make it brighter.
        let mut samples = samples;
        samples[5000] = 16383;
        samples[9001] = 16383;
        assert_eq!(measure(&samples, WIDTH, BLACK, WHITE), WHITE);
    }

    #[test]
    fn an_even_bright_wall_is_not_a_full_sensor() {
        // One level everywhere, with only the noise of light to spread it.
        let mut chance = Chance(77);
        for level in [9000.0f32, 12000.0, 15000.0] {
            let samples: Vec<u16> = (0..WIDTH * HEIGHT)
                .map(|_| (512.0 + level + chance.bell() * (level * 0.5).sqrt()) as u16)
                .collect();
            let full = measure(&samples, WIDTH, BLACK, WHITE);
            let top = f32::from(*samples.iter().max().unwrap());
            for kind in 0..4 {
                assert!(full[kind] >= WHITE[kind].min(top - 4.0), "{level}: {full:?}");
            }
        }
    }
}
