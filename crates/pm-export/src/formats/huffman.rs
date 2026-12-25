//! Packs bytes the way zlib does, with nothing but a code that is shorter for
//! the bytes that come up more often.
//!
//! What goes into a picture file is the difference between each sample and the
//! one before. To anything that looks for repeats that is noise, so looking for
//! them takes most of the time and finds nothing: a code alone makes files of
//! 16 bits as small, and files of 8 bits smaller, in a quarter of the time.

/// The longest stretch that can be written as it is.
const PLAIN: usize = 65535;
/// Bytes that share a code. Each block begins with its code, of a hundred bytes
/// or so. A whole number of stretches, so that bytes which no code makes smaller
/// take no more of them than they must.
const BLOCK: usize = 4 * PLAIN;
/// The longest code for a byte. Four of them fit in 64 bits next to the seven
/// that may be left over.
const LONGEST: usize = 14;

/// A stream of bits, the lowest first.
struct Bits {
    out: Vec<u8>,
    at: usize,
    held: u64,
    count: u32,
}

impl Bits {
    #[inline(always)]
    fn put(&mut self, code: u32, length: u32) {
        self.held |= u64::from(code) << self.count;
        self.count += length;
    }

    /// Moves whole bytes out, which leaves fewer than eight bits.
    #[inline(always)]
    fn settle(&mut self) {
        self.out[self.at..self.at + 8].copy_from_slice(&self.held.to_le_bytes());
        self.at += (self.count / 8) as usize;
        self.held >>= self.count & !7;
        self.count &= 7;
    }

    /// Makes sure that this many bytes more can be written.
    fn room(&mut self, bytes: usize) {
        if self.out.len() < self.at + bytes + 16 {
            self.out.resize(self.at + bytes + 16, 0);
        }
    }

    /// Fills up the last byte.
    fn fill_byte(&mut self) {
        self.settle();
        if self.count > 0 {
            self.out[self.at] = self.held as u8;
            self.at += 1;
            (self.held, self.count) = (0, 0);
        }
    }
}

/// The length of the code for each symbol, none longer than `longest`, from how
/// often each occurs. Symbols that do not occur get none. The lengths are those
/// of a code that leaves nothing unused, as readers insist on.
fn lengths(counts: &[u32], longest: usize) -> Vec<u8> {
    let mut used: Vec<usize> = (0..counts.len()).filter(|s| counts[*s] > 0).collect();
    let mut out = vec![0u8; counts.len()];
    // One symbol alone would leave half of the codes unused.
    if used.len() < 2 {
        let others = (0..counts.len()).filter(|s| !used.contains(s)).take(2 - used.len());
        used.extend(others.collect::<Vec<_>>());
        used.iter().for_each(|s| out[*s] = 1);
        return out;
    }
    // The two rarest are joined into one, again and again, and each time
    // everything below them gets a bit longer. Symbols wait in one row and joined
    // ones behind them in another, both in rising order.
    used.sort_by_key(|s| (counts[*s], *s));
    let n = used.len();
    let mut weight: Vec<u64> = used.iter().map(|s| u64::from(counts[*s])).collect();
    let mut parent = vec![0usize; 2 * n - 1];
    let (mut single, mut joined) = (0, n);
    for next in n..2 * n - 1 {
        let mut take = || {
            let is_single =
                single < n && (joined >= weight.len() || weight[single] <= weight[joined]);
            let from = if is_single { &mut single } else { &mut joined };
            *from += 1;
            *from - 1
        };
        let (a, b) = (take(), take());
        weight.push(weight[a] + weight[b]);
        (parent[a], parent[b]) = (next, next);
    }
    let mut depth = vec![0usize; 2 * n - 1];
    for node in (0..2 * n - 2).rev() {
        depth[node] = depth[parent[node]] + 1;
    }
    // How many codes there are of each length. Those that are too long are cut
    // short, which takes more codes than there are: each turn gives one back, by
    // making one of the longest that are not at the limit a bit longer.
    let mut of_length = vec![0u32; longest + 1];
    depth[..n].iter().for_each(|d| of_length[(*d).min(longest)] += 1);
    let taken = |of_length: &[u32]| -> u64 {
        (1..=longest).map(|l| u64::from(of_length[l]) << (longest - l)).sum()
    };
    let mut over = taken(&of_length) - (1 << longest);
    while over > 0 {
        let shorter = (1..longest).rev().find(|l| of_length[*l] > 0);
        let shorter = shorter.expect("fewer symbols than codes of the longest kind");
        of_length[longest] -= 1;
        of_length[shorter] -= 1;
        of_length[shorter + 1] += 2;
        over -= 1;
    }
    // The rarest get the longest.
    let mut length = longest;
    for symbol in used {
        while of_length[length] == 0 {
            length -= 1;
        }
        of_length[length] -= 1;
        out[symbol] = length as u8;
    }
    out
}

/// The code for each symbol as it goes into the stream, which is back to front.
fn codes(lengths: &[u8]) -> Vec<u32> {
    let mut next = [0u32; 16];
    let mut code = 0;
    for (length, first) in next.iter_mut().enumerate().skip(1) {
        *first = code;
        let count = lengths.iter().filter(|l| usize::from(**l) == length).count();
        code = (code + count as u32) << 1;
    }
    let one = |length: &u8| {
        let length = u32::from(*length);
        if length == 0 {
            return 0;
        }
        let code = next[length as usize];
        next[length as usize] += 1;
        code.reverse_bits() >> (32 - length)
    };
    lengths.iter().map(one).collect()
}

/// How often each byte occurs.
fn counted(bytes: &[u8]) -> [u32; 256] {
    // Four counts at a time, so that one does not wait for the one before when
    // the same byte comes twice.
    let mut counts = [[0u32; 256]; 4];
    let (fours, rest) = bytes.as_chunks::<4>();
    for (i, byte) in rest.iter().enumerate() {
        counts[i][usize::from(*byte)] += 1;
    }
    for four in fours {
        for (count, byte) in counts.iter_mut().zip(four) {
            count[usize::from(*byte)] += 1;
        }
    }
    std::array::from_fn(|i| counts.iter().map(|c| c[i]).sum())
}

/// In which order the lengths of the code for lengths are written.
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn block(bits: &mut Bits, bytes: &[u8], last: bool) {
    let mut counts = [0u32; 257];
    counts[..256].copy_from_slice(&counted(bytes));
    // The end of the block.
    counts[256] = 1;
    let for_bytes = lengths(&counts, LONGEST);
    // Nothing is copied from further back, but every reader takes a code for how
    // far back, and not every reader takes none.
    let mut every = for_bytes.clone();
    every.extend([1, 1]);
    let mut seen = [0u32; 19];
    every.iter().for_each(|l| seen[usize::from(*l)] += 1);
    let for_lengths = lengths(&seen, 7);

    let cost = |count: &u32, length: &u8| u64::from(*count) * u64::from(*length);
    let body: u64 = counts.iter().zip(&for_bytes).map(|(c, l)| cost(c, l)).sum();
    let code: u64 = every.iter().map(|l| u64::from(for_lengths[usize::from(*l)])).sum();
    let packed = (17 + 19 * 3 + code + body).div_ceil(8) as usize;
    if packed >= bytes.len() + bytes.len().div_ceil(PLAIN) * 5 {
        return plain(bits, bytes, last);
    }
    bits.room(packed);
    // Last or not, a code of its own, 257 lengths for bytes and the end, two for
    // how far back, and all 19 of the code they are written in.
    for (value, length) in [(u32::from(last), 1), (2, 2), (0, 5), (1, 5), (15, 4)] {
        bits.put(value, length);
    }
    bits.settle();
    for symbol in ORDER {
        bits.put(u32::from(for_lengths[symbol]), 3);
        bits.settle();
    }
    let code = codes(&for_lengths);
    for length in &every {
        let symbol = usize::from(*length);
        bits.put(code[symbol], u32::from(for_lengths[symbol]));
        bits.settle();
    }

    let code = codes(&for_bytes);
    let mut table = [0u32; 256];
    for (entry, (code, length)) in table.iter_mut().zip(code.iter().zip(&for_bytes)) {
        *entry = code | u32::from(*length) << 16;
    }
    let (fours, rest) = bytes.as_chunks::<4>();
    for four in fours {
        for byte in four {
            let entry = table[usize::from(*byte)];
            bits.put(entry & 0xffff, entry >> 16);
        }
        bits.settle();
    }
    for byte in rest {
        let entry = table[usize::from(*byte)];
        bits.put(entry & 0xffff, entry >> 16);
    }
    bits.settle();
    bits.put(code[256], u32::from(for_bytes[256]));
    bits.settle();
}

/// Bytes that no code makes smaller, as they are.
fn plain(bits: &mut Bits, bytes: &[u8], last: bool) {
    // Nothing at all still takes a block, for the stream to end in.
    let count = bytes.len().div_ceil(PLAIN).max(1);
    for i in 0..count {
        let piece = &bytes[i * PLAIN..bytes.len().min((i + 1) * PLAIN)];
        bits.room(piece.len() + 8);
        bits.put(u32::from(last && i + 1 == count), 1);
        bits.put(0, 2);
        bits.fill_byte();
        let length = piece.len() as u16;
        let at = bits.at;
        bits.out[at..at + 2].copy_from_slice(&length.to_le_bytes());
        bits.out[at + 2..at + 4].copy_from_slice(&(!length).to_le_bytes());
        bits.out[at + 4..at + 4 + piece.len()].copy_from_slice(piece);
        bits.at += 4 + piece.len();
    }
}

/// Deflate, with all of the window, made the quickest way.
const HEAD: [u8; 2] = [0x78, 0x01];

/// Never more than the bytes as they are, with what goes around them.
fn at_most(bytes: &[u8]) -> usize {
    bytes.len() + bytes.len().div_ceil(PLAIN).max(1) * 5 + 64
}

/// The sum that a zlib stream ends on.
fn sum_of(bytes: &[u8]) -> u32 {
    let mut sum = simd_adler32::Adler32::new();
    sum.write(bytes);
    sum.finish()
}

/// A zlib stream that every reader unpacks to these bytes.
pub(super) fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut bits = Bits { out: vec![0; at_most(bytes)], at: 2, held: 0, count: 0 };
    bits.out[..2].copy_from_slice(&HEAD);
    let blocks = bytes.chunks(BLOCK);
    let count = blocks.len();
    for (i, piece) in blocks.enumerate() {
        block(&mut bits, piece, i + 1 == count);
    }
    if count == 0 {
        block(&mut bits, &[], true);
    }
    bits.fill_byte();
    bits.room(4);
    let at = bits.at;
    bits.out[at..at + 4].copy_from_slice(&sum_of(bytes).to_be_bytes());
    bits.out.truncate(at + 4);
    bits.out
}

/// A stretch of bytes, packed to go into a stream with others. Each can be made
/// on a processor core of its own.
pub(super) struct Part {
    packed: Vec<u8>,
    sum: u32,
    length: usize,
}

pub(super) fn part(bytes: &[u8]) -> Part {
    let mut bits = Bits { out: vec![0; at_most(bytes) + 5], at: 0, held: 0, count: 0 };
    for piece in bytes.chunks(BLOCK) {
        block(&mut bits, piece, false);
    }
    // A stretch of nothing fills up the last byte, so that the next part can
    // follow as it is.
    plain(&mut bits, &[], false);
    bits.out.truncate(bits.at);
    Part { packed: bits.out, sum: sum_of(bytes), length: bytes.len() }
}

/// The sum of two stretches of bytes in a row, from the sum of each.
fn joined(first: u32, second: u32, length: usize) -> u32 {
    const BASE: u64 = 65521;
    let halves = |sum: u32| (u64::from(sum & 0xffff), u64::from(sum >> 16));
    let ((a, b), (a_next, b_next)) = (halves(first), halves(second));
    // The second began at one, and at the first's end it would have begun there.
    let carried = (a + BASE - 1) % BASE;
    let low = (carried + a_next) % BASE;
    let high = (b + b_next + length as u64 % BASE * carried) % BASE;
    (high << 16 | low) as u32
}

/// A zlib stream that every reader unpacks to the bytes of all parts in a row.
pub(super) fn stream(parts: &[Part]) -> Vec<u8> {
    let size: usize = parts.iter().map(|p| p.packed.len()).sum();
    let mut out = Vec::with_capacity(size + 11);
    out.extend(HEAD);
    let mut sum = 1;
    for part in parts {
        out.extend(&part.packed);
        sum = joined(sum, part.sum, part.length);
    }
    // The last stretch of all, also of nothing.
    out.extend([1, 0, 0, 0xff, 0xff]);
    out.extend(sum.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn unpacked(packed: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        flate2::read::ZlibDecoder::new(packed).read_to_end(&mut bytes).expect("a zlib stream");
        bytes
    }

    /// Numbers that look random, and are the same every time.
    fn noise(seed: u32) -> impl FnMut() -> u32 {
        let mut state = seed;
        move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 8
        }
    }

    /// Bytes like the differences between the samples of a photo: small steps up
    /// and down, in two bytes each.
    fn steps(count: usize, spread: u32, seed: u32) -> Vec<u8> {
        let mut next = noise(seed);
        let mut one = || {
            let sum: u32 = (0..4).map(|_| next() % (spread + 1)).sum();
            (sum as i32 - 2 * spread as i32) as i16
        };
        (0..count).flat_map(|_| one().to_le_bytes()).collect()
    }

    #[test]
    fn whatever_goes_in_comes_out() {
        let mut next = noise(5);
        let random: Vec<u8> = (0..400_000).map(|_| next() as u8).collect();
        let mut mixed = steps(200_000, 300, 1);
        mixed.extend(&random[..70_000]);
        mixed.extend(vec![7; 100_000]);
        mixed.extend(steps(150_000, 3, 2));
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            vec![0],
            vec![200; 3],
            vec![0; BLOCK],
            vec![9; BLOCK + 1],
            random[..BLOCK + PLAIN + 1].to_vec(),
            (0..=255).collect(),
            steps(BLOCK * 2 + 77, 40, 3),
            steps(1001, 20_000, 4),
            random,
            mixed,
        ];
        for (i, bytes) in cases.iter().enumerate() {
            let packed = zlib(bytes);
            assert!(unpacked(&packed) == *bytes, "case {i}");
            // Also by the reader that opens TIFF files here.
            let mut reader = fdeflate::Decompressor::new();
            let mut out = vec![0; bytes.len()];
            let (read, written) = reader.read(&packed, &mut out, 0, true).expect("a zlib stream");
            assert!(reader.is_done() && read == packed.len() && written == bytes.len(), "case {i}");
            assert!(out == *bytes, "case {i}");
        }
    }

    #[test]
    fn parts_join_into_one_stream() {
        let mut next = noise(11);
        let random: Vec<u8> = (0..150_000).map(|_| next() as u8).collect();
        let pieces: Vec<Vec<u8>> = vec![
            steps(100_000, 50, 1),
            Vec::new(),
            vec![3],
            random,
            steps(BLOCK, 400, 2),
            vec![255; 70_000],
        ];
        for count in 0..=pieces.len() {
            let parts: Vec<Part> = pieces[..count].iter().map(|p| part(p)).collect();
            let packed = stream(&parts);
            let whole = pieces[..count].concat();
            assert!(unpacked(&packed) == whole, "{count}");
            // The sum at the end is that of all the bytes together.
            assert_eq!(packed[packed.len() - 4..], sum_of(&whole).to_be_bytes(), "{count}");
        }
        assert_eq!(joined(sum_of(b"left "), sum_of(b"and right"), 9), sum_of(b"left and right"));
        let long = vec![250u8; 1 << 20];
        assert_eq!(joined(sum_of(&long), sum_of(&long[..70_000]), 70_000), {
            let mut both = long.clone();
            both.extend(&long[..70_000]);
            sum_of(&both)
        });
    }

    #[test]
    fn steps_between_samples_become_smaller_and_noise_no_larger() {
        let small = steps(500_000, 3, 6);
        assert!(zlib(&small).len() < small.len() * 45 / 100, "{}", zlib(&small).len());
        let photo = steps(500_000, 200, 7);
        let packed = zlib(&photo).len();
        assert!(packed < photo.len() * 70 / 100, "{packed}");
        // At least as small as looking for repeats makes them.
        let mut usual = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut usual, &photo).unwrap();
        assert!(packed <= usual.finish().unwrap().len() * 101 / 100);
        let mut next = noise(8);
        let random: Vec<u8> = (0..500_000).map(|_| next() as u8).collect();
        let most = random.len() + random.len().div_ceil(PLAIN) * 5 + 6;
        assert_eq!(zlib(&random).len(), most);
        assert_eq!(zlib(&[]).len(), 5 + 6);
    }

    /// Every code is used, which readers check, and none is longer than allowed.
    #[test]
    fn a_code_leaves_nothing_unused_and_keeps_to_its_longest() {
        let mut next = noise(9);
        let mut cases: Vec<Vec<u32>> = vec![
            vec![1, 1],
            vec![0, 5, 0, 0],
            vec![0; 19],
            vec![1; 257],
            // Each as often as all before it together, which makes codes as long as
            // there are symbols.
            (0..40).map(|i| 1 << (i * 3 / 4)).collect(),
            (0..257).map(|i| if i < 30 { 1 << i } else { 1 }).collect(),
        ];
        for _ in 0..200 {
            let size = 2 + next() as usize % 256;
            let wide = 1 + next() % 24;
            cases.push((0..size).map(|_| (next() >> (24 - wide)) * (next() % 3)).collect());
        }
        for counts in &cases {
            for longest in [7usize, 9, LONGEST, 15] {
                if counts.len() > 1 << longest {
                    continue;
                }
                let found = lengths(counts, longest);
                let used: u64 = found.iter().filter(|l| **l > 0).map(|l| 1 << (15 - l)).sum();
                assert_eq!(used, 1 << 15, "{counts:?} {longest}");
                assert!(found.iter().all(|l| usize::from(*l) <= longest));
                // Whatever occurs has a code.
                assert!(counts.iter().zip(&found).all(|(c, l)| *c == 0 || *l > 0));
                // And nothing that occurs more often has a longer one.
                let mut by_count: Vec<(u32, u8)> =
                    counts.iter().copied().zip(found.iter().copied()).filter(|p| p.0 > 0).collect();
                by_count.sort();
                assert!(by_count.windows(2).all(|w| w[0].0 == w[1].0 || w[0].1 >= w[1].1));
            }
        }
    }

    #[test]
    fn codes_are_told_apart_from_their_beginnings() {
        let found = codes(&[2, 1, 3, 3]);
        // Read from the lowest bit: 0, then 10, then 110 and 111.
        assert_eq!(found, [0b01, 0b0, 0b011, 0b111]);
        assert_eq!(codes(&[0, 0, 1, 1]), [0, 0, 0, 1]);
    }
}
