//! FFV1 binary and scalar range coding, RFC 9043 section 3.8.1.

use crate::{corrupt, R};

// Figure 24. For a zero, reverse both the state index and the resulting
// probability about 128 (Figure 23).
pub(super) const DEFAULT: [u8; 256] = [
      0,   0,   0,   0,   0,   0,   0,   0,  20,  21,  22,  23,  24,  25,  26,  27,
     28,  29,  30,  31,  32,  33,  34,  35,  36,  37,  37,  38,  39,  40,  41,  42,
     43,  44,  45,  46,  47,  48,  49,  50,  51,  52,  53,  54,  55,  56,  56,  57,
     58,  59,  60,  61,  62,  63,  64,  65,  66,  67,  68,  69,  70,  71,  72,  73,
     74,  75,  75,  76,  77,  78,  79,  80,  81,  82,  83,  84,  85,  86,  87,  88,
     89,  90,  91,  92,  93,  94,  94,  95,  96,  97,  98,  99, 100, 101, 102, 103,
    104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 114, 115, 116, 117, 118,
    119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 133,
    134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149,
    150, 151, 152, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164,
    165, 166, 167, 168, 169, 170, 171, 171, 172, 173, 174, 175, 176, 177, 178, 179,
    180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 190, 191, 192, 194, 194,
    195, 196, 197, 198, 199, 200, 201, 202, 202, 204, 205, 206, 207, 208, 209, 209,
    210, 211, 212, 213, 215, 215, 216, 217, 218, 219, 220, 220, 222, 223, 224, 225,
    226, 227, 227, 229, 229, 230, 231, 232, 234, 234, 235, 236, 237, 238, 239, 240,
    241, 242, 243, 244, 245, 246, 247, 248, 248,   0,   0,   0,   0,   0,   0,   0,
];

const INITIAL: u32 = 0xff00;

#[inline]
fn transition(one: &[u8; 256], state: u8, value: bool) -> u8 {
    if value {
        one[state as usize]
    } else {
        one[state.wrapping_neg() as usize].wrapping_neg()
    }
}

pub(super) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    low: u32,
    range: u32,
    one: [u8; 256],
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> R<Self> {
        let Some(&first) = data.first() else {
            return Err(corrupt("invalid_bitstream", "empty FFV1 range stream"));
        };
        let low = u32::from(u16::from_be_bytes([first, data.get(1).copied().unwrap_or(0)]));
        // Figure 18 sets the end flag at the upper endpoint. In closed
        // mode all subsequent refills then supply zeros.
        let data = if low >= INITIAL { &data[..data.len().min(2)] } else { data };
        Ok(Self { data, at: 2, low: low.min(INITIAL), range: INITIAL, one: DEFAULT })
    }

    pub(super) fn set_table(&mut self, table: &[u8; 256]) {
        self.one = *table;
    }

    /// Logical byte position j, including lookahead and closed-mode padding.
    pub(super) fn offset(&self) -> usize {
        self.at
    }

    #[inline]
    pub(super) fn bit(&mut self, state: &mut u8) -> R<bool> {
        if *state == 0 {
            return Err(corrupt("invalid_bitstream", "zero FFV1 range probability state"));
        }
        let ones = (self.range * u32::from(*state)) >> 8;
        self.range -= ones;
        let value = self.low >= self.range;
        if value {
            self.low -= self.range;
            self.range = ones;
        }
        *state = transition(&self.one, *state, value);
        if self.range < 256 {
            self.range <<= 8;
            // Allow the two-byte register's closed-mode padding, but
            // never let a truncated packet supply unbounded symbols.
            if self.at >= self.data.len() + 2 {
                return Err(corrupt("invalid_bitstream", "FFV1 range decoder exhausted closed padding"));
            }
            self.low = (self.low << 8) | u32::from(self.data.get(self.at).copied().unwrap_or(0));
            self.at += 1;
        }
        Ok(value)
    }

    pub(super) fn symbol(&mut self, state: &mut [u8; 32], signed: bool) -> R<i32> {
        if self.bit(&mut state[0])? {
            return Ok(0);
        }
        let mut exponent = 0;
        while self.bit(&mut state[1 + exponent.min(9)])? {
            exponent += 1;
            if exponent > 31 {
                return Err(corrupt("invalid_bitstream", "FFV1 range symbol exponent exceeds 31"));
            }
        }
        let mut magnitude = 1i64;
        for bit in (0..exponent).rev() {
            magnitude = (magnitude << 1) | i64::from(self.bit(&mut state[22 + bit.min(9)])?);
        }
        if signed && self.bit(&mut state[11 + exponent.min(10)])? {
            magnitude = -magnitude;
        }
        i32::try_from(magnitude)
            .map_err(|_| corrupt("invalid_bitstream", "FFV1 range symbol outside signed 32-bit range"))
    }

    pub(super) fn sentinel(&mut self) -> R<usize> {
        // The byte after the range stream can change this decision, so
        // consume it without interpreting its value (section 3.8.1.1.1).
        self.bit(&mut 129)?;
        let boundary = self.offset() - 1;
        if boundary > self.data.len() {
            return Err(corrupt("invalid_bitstream", "truncated FFV1 range stream before sentinel"));
        }
        Ok(boundary)
    }
}

pub(super) struct Writer {
    bytes: Vec<u8>,
    low: u32,
    range: u32,
    one: [u8; 256],
}

impl Writer {
    pub(super) fn new() -> Self {
        Self { bytes: Vec::new(), low: 0, range: INITIAL, one: DEFAULT }
    }

    #[cfg(test)]
    pub(super) fn set_table(&mut self, table: &[u8; 256]) {
        self.one = *table;
    }

    fn emit(&mut self) {
        // A subdivision can carry out of the two-byte low register.
        // The prefix is still private, so propagate directly in place.
        if self.low >= 1 << 16 {
            for byte in self.bytes.iter_mut().rev() {
                *byte = byte.wrapping_add(1);
                if *byte != 0 {
                    break;
                }
            }
        }
        self.bytes.push((self.low >> 8) as u8);
        self.low = (self.low & 255) << 8;
    }

    #[inline]
    pub(super) fn bit(&mut self, state: &mut u8, value: bool) {
        let ones = (self.range * u32::from(*state)) >> 8;
        self.range -= ones;
        if value {
            self.low += self.range;
            self.range = ones;
        }
        *state = transition(&self.one, *state, value);
        if self.range < 256 {
            self.range <<= 8;
            self.emit();
        }
    }

    pub(super) fn symbol(&mut self, state: &mut [u8; 32], signed: bool, value: i32) {
        self.bit(&mut state[0], value == 0);
        if value == 0 {
            return;
        }
        let magnitude = value.unsigned_abs();
        let exponent = magnitude.ilog2() as usize;
        for i in 0..=exponent {
            self.bit(&mut state[1 + i.min(9)], i < exponent);
        }
        for bit in (0..exponent).rev() {
            self.bit(&mut state[22 + bit.min(9)], magnitude & (1 << bit) != 0);
        }
        if signed {
            self.bit(&mut state[11 + exponent.min(10)], value < 0);
        }
    }

    pub(super) fn finish(mut self, sentinel: bool) -> Vec<u8> {
        if sentinel {
            self.bit(&mut 129, false);
        }
        // The normalized interval is at least 256 units wide. Round the
        // lower bound up to the next multiple of 256 within it, leaving
        // the decoder to supply the last zero byte. In sentinel mode
        // only the discarded decision can depend on that byte.
        self.low = (self.low + 255) & !255;
        self.emit();
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_and_default_transitions() {
        assert_eq!(DEFAULT.iter().map(|&v| u32::from(v)).sum::<u32>(), 32394);
        // Figures 14 and 15 split a fresh interval at 0x7f80.
        for (input, expected, next) in [([0x7f,0x7f], false, 122), ([0x7f,0x80], true, 134)] {
            let mut r = Reader::new(&input).unwrap();
            let mut state = 128;
            assert_eq!(r.bit(&mut state).unwrap(), expected);
            assert_eq!(state, next);
        }
        assert_eq!(transition(&DEFAULT, 100, false), 95);
        // Figure 18 at the upper endpoint: subsequent bytes are ignored.
        let mut r = Reader::new(&[0xff,0xff,1,2,3]).unwrap();
        for _ in 0..16 {
            assert!(r.bit(&mut 128).unwrap());
        }
    }

    #[test]
    fn scalar_minus_two() {
        // Figure 21 codes -2 as 0, 10, 0, 1 using five distinct states.
        // The interval starts at 9 * (65280 / 32) = 18360. The first
        // multiple of 256 in it is 0x4800.
        let mut writer = Writer::new();
        let mut state = [128; 32];
        writer.symbol(&mut state, true, -2);
        assert_eq!(writer.finish(false), [0x48]);
        assert_eq!((state[0], state[1], state[2], state[22], state[12]), (122,134,122,122,134));
        let mut reader = Reader::new(&[0x48]).unwrap();
        assert_eq!(reader.symbol(&mut [128; 32], true).unwrap(), -2);
    }

    #[test]
    fn scalar_extremes_and_custom_table() {
        let mut one = DEFAULT;
        one[128] = 165;
        let mut w = Writer::new();
        w.set_table(&one);
        let values = [0, -1, 1, 511, -512, 1024, -65536, 1 << 24, i32::MIN, i32::MAX];
        let mut model = [128; 32];
        for value in values {
            w.symbol(&mut model, true, value);
        }
        let bytes = w.finish(false);
        let mut r = Reader::new(&bytes).unwrap();
        r.set_table(&one);
        let mut decoded = [128; 32];
        for value in values {
            assert_eq!(r.symbol(&mut decoded, true).unwrap(), value);
        }
        assert_eq!(model, decoded);
        assert_eq!(r.offset(), bytes.len() + 1);
    }

    #[test]
    fn sentinel_renormalizes_at_513() {
        // The first two one decisions leave a range of 513. At this
        // split state 129 needs a refill for zero, whereas 128 does not.
        let mut w = Writer::new();
        w.bit(&mut 3, true);
        w.bit(&mut 172, true);
        assert_eq!(w.range, 513);
        assert_eq!(w.finish(true), [0xfc, 0xff]);
        let mut r = Reader::new(&[0xfc, 0xff, 0xa5]).unwrap();
        assert!(r.bit(&mut 3).unwrap());
        assert!(r.bit(&mut 172).unwrap());
        assert_eq!(r.sentinel().unwrap(), 2);
    }

    #[test]
    fn sentinel_locates_every_possible_following_byte() {
        for count in 1..=32 {
            let mut w = Writer::new();
            let mut model = [128; 32];
            for i in 0..count {
                w.symbol(&mut model, false, i * i);
            }
            let mut bytes = w.finish(true);
            let end = bytes.len();
            let mut closed = Reader::new(&bytes).unwrap();
            let mut decoded = [128; 32];
            for i in 0..count {
                assert_eq!(closed.symbol(&mut decoded, false).unwrap(), i * i);
            }
            assert!(!closed.bit(&mut 129).unwrap());
            bytes.push(0);
            for next in 0..=255 {
                bytes[end] = next;
                let mut r = Reader::new(&bytes).unwrap();
                let mut decoded = [128; 32];
                for i in 0..count {
                    assert_eq!(r.symbol(&mut decoded, false).unwrap(), i * i);
                }
                assert_eq!(r.sentinel().unwrap(), end);
            }
        }
    }

    #[test]
    fn malformed_values_are_bounded() {
        assert!(Reader::new(&[]).is_err());
        assert!(Reader::new(&[0]).unwrap().bit(&mut 0).is_err());
        let mut w = Writer::new();
        let mut model = [128; 32];
        w.bit(&mut model[0], false);
        for i in 0..32 {
            w.bit(&mut model[1 + i.min(9)], true);
        }
        let bytes = w.finish(false);
        let mut r = Reader::new(&bytes).unwrap();
        assert!(r.symbol(&mut [128; 32], true).is_err());
        let mut r = Reader::new(&[0]).unwrap();
        for _ in 0..8 {
            r.bit(&mut 128).unwrap();
        }
        assert!(r.sentinel().is_err());
        let mut r = Reader::new(&[0]).unwrap();
        assert!((0..16).any(|_| r.bit(&mut 128).is_err()));
        assert_eq!(r.offset(), 3);
    }
}
