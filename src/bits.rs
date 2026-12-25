//! Reading and writing a bitstream, from the most significant bit of each byte on.

use crate::{corrupt, R};

#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    /// The position and the end, in bits.
    at: usize,
    end: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, at: 0, end: data.len() * 8 }
    }

    /// The next `count` bits, as a reader of their own.
    pub fn part(&mut self, count: usize) -> R<BitReader<'a>> {
        let at = self.at;
        self.skip(count)?;
        Ok(BitReader { data: self.data, at, end: self.at })
    }

    pub fn position(&self) -> usize {
        self.at
    }

    pub fn remaining(&self) -> usize {
        self.end.saturating_sub(self.at)
    }

    /// The next `count` bits, at most 32. Behind the end, their values have no
    /// meaning.
    pub fn peek(&self, count: u32) -> u32 {
        let byte = self.at / 8;
        let bytes = match self.data.get(byte..byte + 8) {
            Some(bytes) => bytes.try_into().unwrap_or_default(),
            None => {
                let mut bytes = [0; 8];
                let rest = self.data.get(byte..).unwrap_or_default();
                bytes[..rest.len()].copy_from_slice(rest);
                bytes
            }
        };
        (u64::from_be_bytes(bytes) << (self.at % 8) >> 32 >> (32 - count)) as u32
    }

    pub fn skip(&mut self, count: usize) -> R<()> {
        if self.remaining() < count {
            return Err(corrupt("truncated", "bitstream overrun"));
        }
        self.at += count;
        Ok(())
    }

    /// Read `count` bits, at most 32.
    pub fn read(&mut self, count: u32) -> R<u32> {
        let value = self.peek(count);
        self.skip(count as usize)?;
        Ok(value)
    }

    pub fn flag(&mut self) -> R<bool> {
        Ok(self.read(1)? == 1)
    }
}

#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    /// The bits that do not fill a byte yet, at the lower end.
    held: u64,
    count: u32,
}

impl BitWriter {
    /// Write the lowest `count` bits of a value, at most 32. The others have to be 0.
    pub fn put(&mut self, value: u32, count: u32) {
        self.held = self.held << count | value as u64;
        self.count += count;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.held >> self.count) as u8);
        }
    }

    pub fn flag(&mut self, value: bool) {
        self.put(value as u32, 1);
    }

    /// How many bits were written.
    pub fn position(&self) -> usize {
        8 * self.bytes.len() + self.count as usize
    }

    /// The bits, filled up to a whole number of bytes with zeros.
    pub fn finish(mut self) -> Vec<u8> {
        self.put(0, (8 - self.count) % 8);
        self.bytes
    }
}

/// How many bits are looked up in a table. Longer codes are searched.
const SHORT: u32 = 9;

/// A complete prefix code: every sequence of bits begins with one of its codes.
pub struct PrefixCode {
    longest: u32,
    /// The symbol and the length of the code that begins with these bits. The
    /// length is 0 if there are several.
    short: Vec<(u16, u8)>,
    /// The longer codes, in the order of their bits: the code, followed by
    /// zeros up to `longest` bits, then symbol and length.
    long: Vec<(u32, u16, u8)>,
}

impl PrefixCode {
    /// The code with the given bits and lengths. The symbols are the positions.
    pub fn new(codes: impl IntoIterator<Item = (u32, u8)> + Clone) -> PrefixCode {
        let longest = codes.clone().into_iter().map(|c| c.1 as u32).max().unwrap_or(0).max(SHORT);
        let (mut short, mut long) = (vec![(0, 0); 1 << SHORT], Vec::new());
        for (symbol, (code, length)) in codes.into_iter().enumerate() {
            match SHORT.checked_sub(length as u32) {
                Some(_) if length == 0 => {}
                Some(free) => short[(code << free) as usize..][..1 << free].fill((symbol as u16, length)),
                None => long.push((code << (longest - length as u32), symbol as u16, length)),
            }
        }
        long.sort_unstable();
        PrefixCode { longest, short, long }
    }

    /// Read a symbol.
    pub fn read(&self, bits: &mut BitReader) -> R<usize> {
        let next = bits.peek(self.longest);
        let (symbol, length) = match self.short[(next >> (self.longest - SHORT)) as usize] {
            (_, 0) => {
                let behind = self.long.partition_point(|code| code.0 <= next);
                self.long.get(behind.wrapping_sub(1)).map_or((0, 0), |&(_, symbol, length)| (symbol, length))
            }
            found => found,
        };
        bits.skip(length as usize)?;
        Ok(symbol as usize)
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Whatever is held back, at most 7 bits: the bytes and the bits that are
    /// held back afterwards are those from before, followed by the value.
    #[kani::proof]
    #[kani::unwind(7)]
    fn bits_are_written_in_order() {
        let (held, count, value, width): (u64, u32, u32, u32) = kani::any();
        kani::assume(count < 8 && width <= 32 && (width == 32 || value >> width == 0));
        let mut writer = BitWriter { bytes: Vec::with_capacity(8), held, count };
        writer.put(value, width);
        assert!(writer.count < 8 && writer.position() == (count + width) as usize);
        let before = held & ((1 << count) - 1);
        let bytes = writer.bytes.iter().fold(0u64, |all, &byte| all << 8 | byte as u64);
        let rest = writer.held & ((1 << writer.count) - 1);
        assert!(bytes << writer.count | rest == before << width | value as u64);
    }

    /// Data of up to 10 bytes, of which 8 are read at once.
    #[kani::proof]
    #[kani::unwind(33)]
    fn bits_are_read_in_order() {
        let data: [u8; 10] = kani::any();
        let (length, at, end, count): (usize, usize, usize, u32) = kani::any();
        kani::assume(length <= data.len() && at <= end && end <= 8 * length && count <= 32);
        let mut bits = BitReader { data: &data[..length], at, end };
        match bits.read(count) {
            Ok(value) => {
                let bit = |i: usize| (data[i / 8] >> (7 - i % 8) & 1) as u32;
                let expected = (0..count as usize).fold(0, |value, i| value << 1 | bit(at + i));
                assert!(value == expected && bits.position() == at + count as usize);
            }
            Err(e) => {
                assert!(bits.remaining() < count as usize && bits.position() == at);
                std::mem::forget(e);
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Values of the given widths, one after the other, and zeros up to the next
    /// byte.
    pub fn pack(values: &[(u32, u32)]) -> Vec<u8> {
        let bits: Vec<u8> = values.iter().flat_map(|&(v, n)| (0..n).rev().map(move |i| (v >> i & 1) as u8)).collect();
        bits.chunks(8).map(|bits| bits.iter().enumerate().fold(0, |byte, (i, bit)| byte | bit << (7 - i))).collect()
    }

    #[test]
    fn what_is_written_is_read_again() {
        let values: Vec<(u32, u32)> = (0..200u32).map(|i| (i.wrapping_mul(0x9E37_79B9) >> (31 - i % 32), i % 32 + 1)).collect();
        let mut writer = BitWriter::default();
        values.iter().for_each(|&(value, count)| writer.put(value, count));
        assert_eq!(writer.position(), values.iter().map(|value| value.1 as usize).sum());
        assert_eq!(writer.finish(), pack(&values));
    }

    /// Whether each sequence of bits begins with exactly one of the codes, and
    /// is read as that one.
    pub fn is_complete(codes: &[(u32, u8)]) -> bool {
        let code = PrefixCode::new(codes.iter().copied());
        (0..1u32 << code.longest).all(|bits| {
            let bytes = (bits << (32 - code.longest)).to_be_bytes();
            let mut reader = BitReader::new(&bytes);
            let symbol = code.read(&mut reader).unwrap();
            let (expected, length) = codes[symbol];
            reader.position() == length as usize && length > 0 && bits >> (code.longest - length as u32) == expected
        })
    }

    #[test]
    fn bits_are_read_in_order() {
        let mut bits = BitReader::new(&[0b1010_0000, 0xFF, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0]);
        assert_eq!((bits.read(3).unwrap(), bits.read(5).unwrap(), bits.position()), (0b101, 0, 8));
        assert_eq!((bits.read(0).unwrap(), bits.read(12).unwrap(), bits.read(32).unwrap()), (0, 0xFF1, 0x2345_6789));
        assert_eq!((bits.read(24).unwrap(), bits.remaining()), (0xABC_DEF, 4));
        assert_eq!((bits.read(5).unwrap_err().code.as_str(), bits.read(4).unwrap()), ("truncated", 0));
        assert!(bits.flag().is_err());
        let mut bits = BitReader::new(&[0, 0xFF, 0]);
        bits.skip(8).unwrap();
        let mut part = bits.part(4).unwrap();
        assert_eq!((part.read(4).unwrap(), part.read(1).is_err()), (15, true));
    }

    #[test]
    fn codes_of_all_lengths_are_found() {
        // 0, 10, 110, … and at last a pair of codes with 14 bits.
        let mut codes: Vec<(u32, u8)> = (1..14).map(|n| ((1 << n) - 2, n as u8)).collect();
        codes.extend([((1 << 14) - 2, 14), ((1 << 14) - 1, 14)]);
        assert!(is_complete(&codes));
        codes[3].0 -= 1;
        assert!(!is_complete(&codes));
    }
}
