//! RFC 9649 sections 3.6–3.8. A lossless image and its transform
//! subimages share the literal, copy and colour cache machinery.

use crate::{corrupt, unsupported, PErr, R};

fn bad(why: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("VP8L {why}"))
}

pub(super) struct Bits<'a> {
    data: &'a [u8],
    low: u64,
    available: u8,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, low: 0, available: 0 }
    }

    // A request never exceeds 32 bits. At most 31 bits are pending
    // when another complete word is fetched.
    fn fill(&mut self) {
        if let Some((word, tail)) = self.data.split_first_chunk::<4>() {
            self.low |= u64::from(u32::from_le_bytes(*word)) << self.available;
            self.available += 32;
            self.data = tail;
        } else {
            for &v in self.data {
                self.low |= u64::from(v) << self.available;
                self.available += 8;
            }
            self.data = &[];
        }
    }

    #[inline]
    pub(super) fn read(&mut self, n: u8) -> R<u32> {
        if n > 32 {
            return Err(bad("bit request exceeds 32 bits"));
        }
        if n > self.available {
            self.fill();
            if n > self.available { return Err(bad("truncated bit stream")); }
        }
        let value = self.low & ((1u64 << n) - 1);
        self.low >>= n;
        self.available -= n;
        Ok(value as u32)
    }

    pub(super) fn finish(self) -> R<()> {
        if self.data.is_empty() && self.available < 8 {
            Ok(())
        } else {
            Err(bad("trailing bytes after image"))
        }
    }
}

// Each child is either an internal node index or a tagged symbol.
// At most 2328 symbols are possible, leaving three bits in a tagged
// lookup result for the consumed length minus one.
const LEAF: u16 = 0x8000;

struct Code {
    root: u16,
    tree: Vec<[u16; 2]>,
    fast: Vec<u16>,
}

impl Code {
    fn build(lengths: &[u8]) -> R<Self> {
        let mut counts = [0u32; 16];
        let mut last = 0;
        for (symbol, &n) in lengths.iter().enumerate() {
            if n != 0 {
                counts[n as usize] += 1;
                last = symbol;
            }
        }
        let leaves = counts.iter().sum::<u32>() as usize;
        if leaves == 1 && counts[1] == 1 {
            return Ok(Self { root: LEAF | last as u16, tree: Vec::new(), fast: Vec::new() });
        }
        let mut next = [0u32; 16];
        for n in 1..=15 {
            next[n] = 2 * (next[n - 1] + counts[n - 1]);
            if next[n] + counts[n] > 1 << n {
                return Err(bad("oversubscribed prefix tree"));
            }
        }
        if next[15] + counts[15] != 1 << 15 {
            return Err(bad("incomplete prefix tree"));
        }

        // A complete binary tree with N leaves has exactly N-1
        // internal nodes. Zero is the root, never a child.
        let mut tree = Vec::with_capacity(leaves - 1);
        tree.push([0; 2]);
        for (symbol, &n) in lengths.iter().enumerate() {
            if n == 0 { continue; }
            let code = next[n as usize];
            next[n as usize] += 1;
            let mut node = 0;
            for shift in (1..n).rev() {
                let branch = ((code >> shift) & 1) as usize;
                if tree[node][branch] == 0 {
                    tree[node][branch] = tree.len() as u16;
                    tree.push([0; 2]);
                }
                node = tree[node][branch] as usize;
            }
            tree[node][(code & 1) as usize] = LEAF | symbol as u16;
        }
        // Short alphabets need no large table. For common codes on
        // larger alphabets, resolve the first eight bits in one lookup.
        let mut fast = Vec::new();
        if leaves >= 8 {
            fast.reserve_exact(256);
            for key in 0..256usize {
                let mut entry = 0;
                for shift in 0..8 {
                    entry = tree[entry as usize][(key >> shift) & 1];
                    if entry & LEAF != 0 {
                        entry |= shift << 12;
                        break;
                    }
                }
                fast.push(entry);
            }
        }
        Ok(Self { root: 0, tree, fast })
    }

    #[inline]
    fn get(&self, bits: &mut Bits<'_>) -> R<usize> {
        let mut entry = self.root;
        if !self.fast.is_empty() {
            if bits.available < 8 { bits.fill(); }
            entry = self.fast[bits.low as u8 as usize];
            if entry & LEAF != 0 {
                // The final symbol can end with fewer than eight bits
                // buffered. Only its actual length must be available.
                bits.read(1 + ((entry >> 12) & 7) as u8)?;
                return Ok((entry & 0xfff) as usize);
            }
            bits.read(8)?;
        }
        while entry & LEAF == 0 {
            entry = self.tree[entry as usize][bits.read(1)? as usize];
        }
        Ok((entry & !LEAF) as usize)
    }

    fn read(bits: &mut Bits<'_>, alphabet: usize) -> R<Self> {
        let mut lengths = vec![0; alphabet];
        if bits.read(1)? != 0 {
            let count = 1 + bits.read(1)?;
            let first = 1 + 7 * bits.read(1)? as u8;
            for i in 0..count {
                let symbol = bits.read(if i == 0 { first } else { 8 })? as usize;
                if symbol >= alphabet { return Err(bad("simple symbol outside alphabet")); }
                // Section 3.7.2.1.1 explicitly permits duplicates.
                lengths[symbol] = 1;
            }
        } else {
            read_lengths(bits, &mut lengths)?;
        }
        Self::build(&lengths)
    }
}

fn read_lengths(bits: &mut Bits<'_>, lengths: &mut [u8]) -> R<()> {
    const ORDER: [usize; 19] = [17,18,0,1,2,3,4,5,16,6,7,8,9,10,11,12,13,14,15];
    let mut lens = [0; 19];
    let count = 4 + bits.read(4)? as usize;
    for &symbol in &ORDER[..count] {
        lens[symbol] = bits.read(3)? as u8;
    }
    let tree = Code::build(&lens)?;
    let limit = if bits.read(1)? == 0 {
        lengths.len()
    } else {
        let width = 2 + 2 * bits.read(3)? as u8;
        2 + bits.read(width)? as usize
    };
    if limit > lengths.len() { return Err(bad("code length count exceeds alphabet")); }
    let mut previous = 8;
    let mut at = 0;
    // The count limits coded symbols. A run is one symbol but can
    // describe many entries, bounded separately by the alphabet.
    for _ in 0..limit {
        if at == lengths.len() { break; }
        let (value, run) = match tree.get(bits)? {
            16 => (previous, 3 + bits.read(2)? as usize),
            17 => (0, 3 + bits.read(3)? as usize),
            18 => (0, 11 + bits.read(7)? as usize),
            v => (v as u8, 1),
        };
        if run > lengths.len() - at { return Err(bad("code length run exceeds alphabet")); }
        if value != 0 { previous = value; }
        lengths[at..at+run].fill(value);
        at += run;
    }
    Ok(())
}

fn expanded(bits: &mut Bits<'_>, prefix: usize) -> R<usize> {
    if prefix < 4 { return Ok(prefix + 1); }
    let extra = ((prefix - 2) >> 1) as u8;
    Ok(((2 + (prefix & 1)) << extra) + bits.read(extra)? as usize + 1)
}

// Figure 20, in distance-code order.
const NEAR: [(i8, i8); 120] = [
    ( 0,1), ( 1,0), ( 1,1), (-1,1), ( 0,2), ( 2,0), ( 1,2), (-1,2),
    ( 2,1), (-2,1), ( 2,2), (-2,2), ( 0,3), ( 3,0), ( 1,3), (-1,3),
    ( 3,1), (-3,1), ( 2,3), (-2,3), ( 3,2), (-3,2), ( 0,4), ( 4,0),
    ( 1,4), (-1,4), ( 4,1), (-4,1), ( 3,3), (-3,3), ( 2,4), (-2,4),
    ( 4,2), (-4,2), ( 0,5), ( 3,4), (-3,4), ( 4,3), (-4,3), ( 5,0),
    ( 1,5), (-1,5), ( 5,1), (-5,1), ( 2,5), (-2,5), ( 5,2), (-5,2),
    ( 4,4), (-4,4), ( 3,5), (-3,5), ( 5,3), (-5,3), ( 0,6), ( 6,0),
    ( 1,6), (-1,6), ( 6,1), (-6,1), ( 2,6), (-2,6), ( 6,2), (-6,2),
    ( 4,5), (-4,5), ( 5,4), (-5,4), ( 3,6), (-3,6), ( 6,3), (-6,3),
    ( 0,7), ( 7,0), ( 1,7), (-1,7), ( 5,5), (-5,5), ( 7,1), (-7,1),
    ( 4,6), (-4,6), ( 6,4), (-6,4), ( 2,7), (-2,7), ( 7,2), (-7,2),
    ( 3,7), (-3,7), ( 7,3), (-7,3), ( 5,6), (-5,6), ( 6,5), (-6,5),
    ( 8,0), ( 4,7), (-4,7), ( 7,4), (-7,4), ( 8,1), ( 8,2), ( 6,6),
    (-6,6), ( 8,3), ( 5,7), (-5,7), ( 7,5), (-7,5), ( 8,4), ( 6,7),
    (-6,7), ( 7,6), (-7,6), ( 8,5), ( 7,7), (-7,7), ( 8,6), ( 8,7),
];

fn distance(code: usize, w: usize) -> usize {
    if code > 120 { return code - 120; }
    let (x, y) = NEAR[code - 1];
    (i32::from(x) + i32::from(y) * w as i32).max(1) as usize
}

fn groups(bits: &mut Bits<'_>, count: usize, cache: usize) -> R<Vec<[Code; 5]>> {
    let mut groups = Vec::new();
    let mut entries = 0;
    for _ in 0..count {
        let group = [
            Code::read(bits, 280 + cache)?,
            Code::read(bits, 256)?,
            Code::read(bits, 256)?,
            Code::read(bits, 256)?,
            Code::read(bits, 40)?,
        ];
        for code in &group {
            entries += 2 * code.tree.len() + code.fast.len();
        }
        if entries > 1 << 23 {
            return Err(unsupported("unsupported_format", "VP8L prefix tables exceed 2^23 entries"));
        }
        groups.push(group);
    }
    Ok(groups)
}

pub(super) fn image(bits: &mut Bits<'_>, w: usize, h: usize, main: bool) -> R<Vec<u32>> {
    if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
        return Err(bad("invalid image dimensions"));
    }
    let size = w * h;
    if size > 1 << 26 {
        return Err(unsupported("unsupported_format", "VP8L image exceeds 2^26 pixels"));
    }
    let cache_bits = if bits.read(1)? == 0 {
        0
    } else {
        let n = bits.read(4)?;
        if !(1..=11).contains(&n) { return Err(bad("colour cache width outside 1..11")); }
        n
    };
    let cache_size = if cache_bits == 0 { 0 } else { 1 << cache_bits };
    let mut cache = vec![0u32; cache_size];

    // Only the final ARGB image has the meta-prefix flag. This bounds
    // recursion at one entropy image and avoids consuming a subimage bit.
    let mut meta = Vec::new();
    let mut shift = 0;
    let mut stride = 0;
    let mut count = 1;
    if main && bits.read(1)? != 0 {
        shift = bits.read(3)? + 2;
        stride = w.div_ceil(1 << shift);
        meta = image(bits, stride, h.div_ceil(1 << shift), false)?;
        for p in &mut meta {
            *p = (*p >> 8) & 0xffff;
            count = count.max(*p as usize + 1);
        }
    }
    let groups = groups(bits, count, cache_size)?;
    let mut pixels = Vec::with_capacity(size.min(65536));
    while pixels.len() < size {
        let start = pixels.len();
        let index = if meta.is_empty() {
            0
        } else {
            let cell = ((start / w) >> shift) * stride + ((start % w) >> shift);
            meta[cell] as usize
        };
        let [green, red, blue, alpha, dist] = &groups[index];
        let symbol = green.get(bits)?;
        let mut cache_start = start;
        match symbol {
            0..=255 => {
                let r = red.get(bits)? as u32;
                let b = blue.get(bits)? as u32;
                let a = alpha.get(bits)? as u32;
                pixels.push((a << 24) | (r << 16) | ((symbol as u32) << 8) | b);
            }
            256..=279 => {
                let length = expanded(bits, symbol - 256)?;
                let prefix = dist.get(bits)?;
                let back = distance(expanded(bits, prefix)?, w);
                if back > start || length > size - start {
                    return Err(bad("backward reference outside image"));
                }
                // For an overlapping reference the source repeats with
                // period back. Each copy can use all earlier repetitions.
                if back == 1 {
                    pixels.resize(start + length, pixels[start - 1]);
                } else {
                    let from = start - back;
                    let target = start + length;
                    while pixels.len() < target {
                        let n = (pixels.len() - from).min(target - pixels.len());
                        pixels.extend_from_within(from..from+n);
                    }
                }
                // No cache lookup occurs inside the copy. Earlier periods
                // are overwritten by the final full period, even on a
                // hash collision. Visit that suffix in scan-line order.
                cache_start = pixels.len() - length.min(back);
            }
            _ => pixels.push(cache[symbol - 280]),
        }
        if cache_bits != 0 {
            for &p in &pixels[cache_start..] {
                let key = p.wrapping_mul(0x1e35_a7bd) >> (32 - cache_bits);
                cache[key as usize] = p;
            }
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fields(Vec<bool>);

    impl Fields {
        fn put(&mut self, value: u32, n: u8) {
            for bit in 0..n { self.0.push((value >> bit) & 1 != 0); }
        }

        fn single(&mut self, symbol: u32) {
            self.put(5, 3);
            self.put(symbol, 8);
        }

        fn bytes(&self) -> Vec<u8> {
            let mut data = vec![0u8; self.0.len().div_ceil(8)];
            for (i, &value) in self.0.iter().enumerate() {
                data[i / 8] |= u8::from(value) << (i % 8);
            }
            data
        }

        // A normal prefix tree with leaves 0 and 1 + sum(zeros).
        // Only code-length symbols 1 and 18 have codes.
        fn green(&mut self, zeros: &[u32]) {
            self.put(0, 1);
            self.put(0, 4);
            for length in [0,1,0,1] { self.put(length, 3); }
            self.put(1, 1);
            self.put(0, 3);
            self.put(zeros.len() as u32, 2);
            self.put(0, 1);
            for &run in zeros {
                self.put(1, 1);
                self.put(run - 11, 7);
            }
            self.put(0, 1);
        }
    }

    #[test]
    fn overlap_and_invalid_copy() {
        let mut f = Fields::default();
        f.put(0, 2);
        f.green(&[138,120]); // symbol 259, length four
        for s in [12,34,255,1] { f.single(s); }
        f.put(0, 1);
        f.put(1, 1);
        let bytes = f.bytes();
        let mut b = Bits::new(&bytes);
        assert_eq!(image(&mut b, 5, 1, true).unwrap(), [0xff0c0022; 5]);
        b.finish().unwrap();
        assert!(image(&mut Bits::new(&bytes), 4, 1, true).is_err());
        *f.0.iter_mut().rev().nth(1).unwrap() = true;
        assert!(image(&mut Bits::new(&f.bytes()), 5, 1, true).is_err());
    }

    #[test]
    fn cache_from_literal() {
        for (blue, slot) in [(0,0), (3,1)] {
            let mut f = Fields::default();
            f.put(1, 1);
            f.put(1, 4);
            f.put(0, 1);
            f.green(&[93,93,93+slot]); // symbol 280 + cache slot
            for s in [0,blue,255,0] { f.single(s); }
            f.put(0, 1);
            f.put(1, 1);
            let expected = 0xff000000 | blue;
            assert_eq!(image(&mut Bits::new(&f.bytes()), 2, 1, true).unwrap(), [expected; 2]);
        }
        for width in [0,12,15] {
            assert!(image(&mut Bits::new(&[1 | (width << 1)]), 1, 1, true).is_err());
        }
    }

    #[test]
    fn spatial_prefix_groups() {
        let mut f = Fields::default();
        f.put(2, 2); // no cache, meta image present
        f.put(0, 3); // four pixels per block
        f.put(0, 1); // subimage has no cache and no meta flag
        f.put(3, 3); // green simple tree, two leaves
        f.put(0, 1);
        f.put(1, 8);
        for s in [0,0,255,0] { f.single(s); }
        f.put(1, 1);
        f.put(0, 1);
        for s in [3,4,5,6,0, 7,8,9,10,0] { f.single(s); }
        let bytes = f.bytes();
        let mut bits = Bits::new(&bytes);
        let pixels = image(&mut bits, 8, 1, true).unwrap();
        assert_eq!(pixels[..4], [0x0a080709; 4]);
        assert_eq!(pixels[4..], [0x06040305; 4]);
        bits.finish().unwrap();
        for n in 0..bytes.len() {
            assert!(image(&mut Bits::new(&bytes[..n]), 8, 1, true).is_err());
        }
    }

    #[test]
    fn complete_prefixes_and_edge_distances() {
        for bad in [&[0u8,0][..], &[2], &[1,1,1], &[1,2]] {
            assert!(Code::build(bad).is_err());
        }
        let tree = Code::build(&[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,15]).unwrap();
        assert_eq!(tree.get(&mut Bits::new(&[255,255])).unwrap(), 15);
        assert!(tree.get(&mut Bits::new(&[255])).is_err());
        assert_eq!(distance(1, 100), 100);
        assert_eq!(distance(4, 1), 1);
        assert_eq!(distance(120, 100), 708);
        assert_eq!(distance(121, 100), 1);
        assert_eq!(expanded(&mut Bits::new(&[255;3]), 39).unwrap(), 1 << 20);
        assert!(Bits::new(&[0]).finish().is_err());
    }
}
