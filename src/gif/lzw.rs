//! GIF89a Appendix F. The caller handles image data sub-blocks.

use crate::{corrupt, R};

const LIMIT: usize = 4096;

struct Codes {
    bytes: Vec<u8>,
    bits: u32,
    pending: u8,
}

impl Codes {
    fn put(&mut self, code: u16, width: u8) {
        self.bits |= u32::from(code) << self.pending;
        self.pending += width;
        while self.pending >= 8 {
            self.bytes.push(self.bits as u8);
            self.bits >>= 8;
            self.pending -= 8;
        }
    }
}

pub(super) fn encode(indices: &[u8], min_bits: u8) -> Vec<u8> {
    let clear = 1u16 << min_bits;
    let first = clear + 2;
    let mut next = first;
    let mut width = min_bits + 1;
    let mut out = Codes { bytes: Vec::new(), bits: 0, pending: 0 };
    out.put(clear, width);
    if let Some((&head, rest)) = indices.split_first() {
        // Up to 4090 live phrases. A packed slot holds the 12-bit
        // prefix and 8-bit suffix, followed by its 12-bit code.
        // No phrase has code zero, so zero is always a free slot.
        let mut phrases = vec![0u32; 2 * LIMIT];
        let mut prefix = u16::from(head);
        for &value in rest {
            let key = (u32::from(prefix) << 8) | u32::from(value);
            let hash = key.wrapping_mul(0x9e37_79b1);
            let mut slot = (hash >> 19) as usize;
            // The odd step visits every slot in a power-of-two table.
            while phrases[slot] != 0 && phrases[slot] >> 12 != key {
                slot = (slot + ((hash as usize & 8191) | 1)) & (phrases.len() - 1);
            }
            if phrases[slot] != 0 {
                prefix = (phrases[slot] & 0xfff) as u16;
                continue;
            }
            out.put(prefix, width);
            // The decoder adds a phrase one code later than the encoder.
            // The wider code is needed only after this output.
            if next == 1 << width && width < 12 {
                width += 1;
            }
            if next < LIMIT as u16 {
                phrases[slot] = (key << 12) | u32::from(next);
                next += 1;
            } else {
                out.put(clear, width);
                phrases.fill(0);
                width = min_bits + 1;
                next = first;
            }
            prefix = u16::from(value);
        }
        out.put(prefix, width);
        if next == 1 << width && width < 12 {
            width += 1;
        }
    }
    out.put(clear + 1, width);
    if out.pending != 0 { out.bytes.push(out.bits as u8); }
    out.bytes
}

struct Input<'a> {
    bytes: &'a [u8],
    bits: u32,
    pending: u8,
}

impl Input<'_> {
    fn code(&mut self, width: u8) -> R<usize> {
        while self.pending < width {
            let (&b, rest) = self.bytes.split_first().ok_or_else(||
                corrupt("invalid_bitstream", "GIF LZW stream ended before the last pixel"))?;
            self.bytes = rest;
            self.bits |= u32::from(b) << self.pending;
            self.pending += 8;
        }
        let code = self.bits & ((1 << width) - 1);
        self.bits >>= width;
        self.pending -= width;
        Ok(code as usize)
    }
}

pub(super) fn decode(data: &[u8], min_bits: u8, n: usize) -> R<Vec<u8>> {
    if !(2..=8).contains(&min_bits) || n > 1 << 26 {
        return Err(corrupt("invalid_bitstream", "GIF LZW code size or pixel count outside bounds"));
    }
    let clear = 1usize << min_bits;
    let first = clear + 2;
    let mut next = first;
    let mut width = min_bits + 1;
    let mut input = Input { bytes: data, bits: 0, pending: 0 };
    let mut out = Vec::with_capacity(n.min(65536));
    // A phrase is the previous output string plus the first byte of
    // the following one. Both are contiguous in the decoded raster.
    let mut phrases = [(0u32, 0u16); LIMIT];
    let mut previous = None;
    // What follows the last pixel cannot change the picture. Some encoders write no End of
    // Information, or write it with another number of bits than the decoder expects.
    while out.len() < n {
        let code = input.code(width)?;
        if code == clear {
            next = first;
            width = min_bits + 1;
            previous = None;
            continue;
        }
        if code == clear + 1 {
            return Err(corrupt("invalid_bitstream", "GIF LZW End of Information before the last pixel"));
        }
        if code > next || (code == next && previous.is_none()) {
            return Err(corrupt("invalid_bitstream", "undefined GIF LZW phrase"));
        }
        let start = out.len();
        let (from, length) = if code < clear {
            (0, 1)
        } else if code == next {
            let old = previous.unwrap();
            (old, start - old + 1)
        } else {
            let (from, count) = phrases[code];
            (from as usize, count as usize)
        };
        if length > n - start {
            return Err(corrupt("invalid_bitstream", "GIF LZW phrase exceeds image dimensions"));
        }
        if code < clear {
            out.push(code as u8);
        } else if code == next {
            // The extra first byte is not in the raster yet.
            out.extend_from_within(from..start);
            out.push(out[from]);
        } else {
            out.extend_from_within(from..from + length);
        }
        // GIF89a cover sheet: when Clear is deferred a full table
        // remains readable at 12 bits and no entries are overwritten.
        if let Some(old) = previous {
            if next < LIMIT {
                phrases[next] = (old as u32, (start - old + 1) as u16);
                next += 1;
                if next == 1 << width && width < 12 {
                    width += 1;
                }
            }
        }
        previous = Some(start);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_increases_for_end_marker() {
        // Codes 4,0,1,2 in three bits each, then 5 in four bits.
        assert_eq!(encode(&[0,1,2],2), [0x44,0x54]);
        assert_eq!(decode(&[0x44,0x54],2,3).unwrap(), [0,1,2]);
        // The first two new codes (6,7) each refer to the entry
        // being constructed. Their strings have lengths two and three.
        assert_eq!(encode(&[1;6],2), [0x8c,0x5f]);
        assert_eq!(decode(&[0x8c,0x5f],2,6).unwrap(), [1;6]);
    }

    #[test]
    fn deferred_clear_keeps_last_entry() {
        let mut codes = Codes { bytes: Vec::new(), bits: 0, pending: 0 };
        codes.put(256,9);
        let mut expected = Vec::new();
        for (count,width) in [(255,9),(512,10),(1024,11),(2048,12)] {
            for _ in 0..count {
                let v = expected.len() as u8;
                codes.put(u16::from(v),width);
                expected.push(v);
            }
        }
        for index in [4095,258,4095,256] {
            codes.put(index,12);
        }
        for index in [256,127,257] {
            codes.put(index,9);
        }
        expected.extend([253,254,0,1,253,254,127]);
        if codes.pending != 0 { codes.bytes.push(codes.bits as u8); }
        assert_eq!(decode(&codes.bytes,8,expected.len()).unwrap(), expected);
    }

    #[test]
    fn all_minimum_sizes_and_table_resets() {
        let mut seed = 0x12345678u32;
        for m in 2..=8 {
            let data: Vec<_> = (0..50000).map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> (32-m)) as u8
            }).collect();
            let compressed = encode(&data,m);
            assert_eq!(decode(&compressed,m,data.len()).unwrap(), data);
        }
    }

    #[test]
    fn reject_malformed_and_wrong_sized_output() {
        // The initial clear is recommended, but is not mandatory.
        assert_eq!(decode(&[0x2a],2,1).unwrap(), [2]);
        assert!(decode(&[0x34],2,1).is_err()); // clear then undefined 6
        assert!(decode(&[0x44],2,3).is_err());
        assert_eq!(decode(&[0x44,0x54,0],2,3).unwrap(), [0,1,2]);
        // All pixels are there, whatever follows them.
        for rest in [&[1][..], &[0,0], &[0xff; 9]] {
            assert_eq!(decode(&[&[0x44,0x54],rest].concat(),2,3).unwrap(), [0,1,2]);
        }
        assert_eq!(decode(&[0x44],2,1).unwrap(), [0]);
        assert!(decode(&[0x2a],2,2).is_err()); // End of Information too early
        assert!(decode(&[0x44,0x54],2,4).is_err());
        assert!(decode(&[0x8c,0x5f],2,5).is_err());
        assert!(decode(&[],1,0).is_err());
        assert!(decode(&[],8,usize::MAX).is_err());
    }
}
