//! PNG's zlib stream (RFC 1950) and DEFLATE blocks (RFC 1951).
use crate::{corrupt, PErr, R};
use std::sync::OnceLock;

fn bad(why: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("PNG zlib stream: {why}"))
}

// RFC 1951 §3.1.1. Unconsumed bits start at the low end of word. A refill
// only happens with fewer than 15 bits left, so four bytes always fit.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    word: u64,
    left: u8,
}

impl Bits<'_> {
    fn fill(&mut self) {
        if let Some(b) = self.data[self.pos..].first_chunk::<4>() {
            self.word |= u64::from(u32::from_le_bytes(*b)) << self.left;
            self.pos += 4;
            self.left += 32;
        } else {
            for &v in &self.data[self.pos..] {
                self.word |= u64::from(v) << self.left;
                self.left += 8;
            }
            self.pos = self.data.len();
        }
    }

    fn take(&mut self, n: u8) -> R<usize> {
        if self.left < n { self.fill(); }
        if self.left < n { return Err(bad("truncated DEFLATE field")); }
        let v = (self.word as usize) & ((1 << n) - 1);
        self.word >>= n;
        self.left -= n;
        Ok(v)
    }

    // Discard just the partial byte, returning any prefetched whole bytes.
    fn align(&mut self) {
        self.pos -= usize::from(self.left / 8);
        self.left = 0;
        self.word = 0;
    }
}

const FAST: usize = 9;

struct Tree {
    // The low 9 bits hold the symbol and the rest give the code length.
    prefix: [u16; 1 << FAST],
    first: [u16; 16],
    count: [u16; 16],
    base: [u16; 16],
    symbols: [u16; 288],
}

#[derive(PartialEq)]
enum Kind { Literal, Distance, Lengths }

impl Tree {
    fn new(lengths: &[u8], kind: Kind) -> R<Self> {
        let mut t = Self {
            prefix: [0; 1 << FAST], first: [0; 16], count: [0; 16],
            base: [0; 16], symbols: [0; 288],
        };
        for &len in lengths {
            if len != 0 { t.count[len as usize] += 1; }
        }
        // Canonical codes in increasing length and then symbol order (§3.2.2).
        let mut code = 0;
        let mut used = 0;
        for len in 1..=15 {
            code <<= 1;
            t.first[len] = code;
            t.base[len] = used;
            code += t.count[len];
            used += t.count[len];
            if code > 1 << len { return Err(bad("oversubscribed DEFLATE code lengths")); }
        }
        // A lone symbol needs one bit. A literal-only block can have a
        // single zero-length distance entry (§3.2.7).
        let single = kind != Kind::Lengths && used == 1 && t.count[1] == 1;
        let empty = kind == Kind::Distance && lengths == [0];
        if code != 1 << 15 && !single && !empty {
            return Err(bad("incomplete DEFLATE code lengths"));
        }
        let mut next = t.base;
        for (symbol, &len) in lengths.iter().enumerate() {
            if len == 0 { continue; }
            let n = len as usize;
            let index = next[n];
            next[n] += 1;
            t.symbols[index as usize] = symbol as u16;
            if n <= FAST {
                let c = t.first[n] + (index - t.base[n]);
                // Unlike integer fields, Huffman codes arrive MSB first.
                let key = usize::from(c.reverse_bits() >> (16-n));
                let value = (u16::from(len) << FAST) | symbol as u16;
                for i in (key..t.prefix.len()).step_by(1 << n) {
                    t.prefix[i] = value;
                }
            }
        }
        Ok(t)
    }

    fn symbol(&self, bits: &mut Bits<'_>) -> R<usize> {
        if bits.left < 15 { bits.fill(); }
        let entry = self.prefix[bits.word as usize & ((1 << FAST) - 1)];
        if entry != 0 {
            let n = (entry >> FAST) as u8;
            if n > bits.left { return Err(bad("truncated Huffman code")); }
            bits.word >>= n;
            bits.left -= n;
            return Ok(usize::from(entry & 511));
        }
        let word = (bits.word as u16).reverse_bits();
        for n in FAST+1..=15.min(bits.left as usize) {
            let code = word >> (16-n);
            if code >= self.first[n] {
                let index = code - self.first[n];
                if index < self.count[n] {
                    bits.word >>= n;
                    bits.left -= n as u8;
                    return Ok(self.symbols[(self.base[n] + index) as usize] as usize);
                }
            }
        }
        Err(bad("invalid or truncated Huffman code"))
    }
}

fn fixed() -> R<(Tree, Tree)> {
    let mut lengths = [8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    Ok((Tree::new(&lengths, Kind::Literal)?, Tree::new(&[5; 32], Kind::Distance)?))
}

fn dynamic(bits: &mut Bits<'_>) -> R<(Tree, Tree)> {
    const ORDER: [usize; 19] = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];
    let literals = 257 + bits.take(5)?;
    let distances = 1 + bits.take(5)?;
    let count = 4 + bits.take(4)?;
    if literals > 286 { return Err(bad("too many literal/length codes")); }
    let mut sizes = [0; 19];
    for &i in &ORDER[..count] {
        sizes[i] = bits.take(3)? as u8;
    }
    let alphabet = Tree::new(&sizes, Kind::Lengths)?;
    // Repetitions can span the literal and distance alphabets.
    let mut lengths = [0; 286+32];
    let total = literals + distances;
    let mut pos = 0;
    while pos < total {
        let (v, n) = match alphabet.symbol(bits)? {
            k @ 0..=15 => (k as u8, 1),
            16 if pos != 0 => (lengths[pos-1], 3 + bits.take(2)?),
            17 => (0, 3 + bits.take(3)?),
            18 => (0, 11 + bits.take(7)?),
            _ => return Err(bad("no preceding DEFLATE code length to repeat")),
        };
        if n > total-pos { return Err(bad("DEFLATE code length repeat exceeds alphabet")); }
        lengths[pos..pos+n].fill(v);
        pos += n;
    }
    if lengths[256] == 0 { return Err(bad("no DEFLATE end-of-block code")); }
    Ok((Tree::new(&lengths[..literals], Kind::Literal)?,
        Tree::new(&lengths[literals..total], Kind::Distance)?))
}

struct Output {
    bytes: Vec<u8>,
    exact: usize,
    window: usize,
}

impl Output {
    fn room(&mut self, n: usize) -> R<()> {
        if n > self.exact - self.bytes.len() { return Err(bad("too many inflated bytes")); }
        if n > self.bytes.capacity() - self.bytes.len() {
            self.bytes.try_reserve(n).map_err(|_| bad("cannot allocate inflated bytes"))?;
        }
        Ok(())
    }

    fn stored(&mut self, bits: &mut Bits<'_>) -> R<()> {
        bits.align();
        let input = &bits.data[bits.pos..];
        let &[a,b,c,d] = input.first_chunk::<4>().ok_or_else(|| bad("missing stored DEFLATE length"))?;
        let len = u16::from_le_bytes([a,b]);
        if !len != u16::from_le_bytes([c,d]) { return Err(bad("incorrect stored length complement")); }
        let end = 4 + usize::from(len);
        let raw = input.get(4..end).ok_or_else(|| bad("truncated stored DEFLATE block"))?;
        self.room(raw.len())?;
        self.bytes.extend_from_slice(raw);
        bits.pos += end;
        Ok(())
    }

    fn compressed(&mut self, bits: &mut Bits<'_>, (literal, distance): &(Tree, Tree)) -> R<()> {
        // RFC 1951 §3.2.5. Four successive length codes share each extra-bit
        // count, with the final code 285 representing exactly 258 bytes.
        const LENGTH: [usize; 29] = [
            3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,
            35,43,51,59,67,83,99,115,131,163,195,227,258,
        ];
        loop {
            let index = match literal.symbol(bits)? {
                b @ 0..=255 => {
                    self.room(1)?;
                    self.bytes.push(b as u8);
                    continue;
                }
                256 => return Ok(()),
                s @ 257..=285 => s - 257,
                _ => return Err(bad("reserved DEFLATE length code")),
            };
            let extra = if index == 28 { 0 } else { (index/4).saturating_sub(1) };
            let len = LENGTH[index] + bits.take(extra as u8)?;
            if index == 27 && len > 257 { return Err(bad("length outside code 284 range")); }
            let d = distance.symbol(bits)?;
            let back = match d {
                0..=3 => d + 1,
                4..=29 => {
                    let extra = d/2 - 1;
                    1 + ((2 + (d & 1)) << extra) + bits.take(extra as u8)?
                }
                _ => return Err(bad("reserved DEFLATE distance code")),
            };
            if back > self.window || back > self.bytes.len() {
                return Err(bad("DEFLATE distance exceeds available window"));
            }
            self.room(len)?;
            let start = self.bytes.len() - back;
            let end = self.bytes.len() + len;
            if back == 1 {
                self.bytes.resize(end, self.bytes[start]);
            } else {
                // Overlapping copies may reuse the bytes just appended.
                while self.bytes.len() < end {
                    let n = (end - self.bytes.len()).min(self.bytes.len() - start);
                    self.bytes.extend_from_within(start..start+n);
                }
            }
        }
    }
}

pub(super) fn decompress(data: &[u8], exact: usize) -> R<Vec<u8>> {
    static FIXED: OnceLock<R<(Tree, Tree)>> = OnceLock::new();
    if data.len() < 6 { return Err(bad("missing zlib header or checksum")); }
    let (cmf, flg) = (data[0], data[1]);
    if cmf & 15 != 8 || cmf >> 4 > 7 || !u16::from_be_bytes([cmf,flg]).is_multiple_of(31) {
        return Err(bad("invalid CMF or FLG"));
    }
    if flg & 32 != 0 { return Err(bad("preset dictionary in PNG")); }
    let (body, checksum) = data.split_at(data.len()-4);
    let mut bits = Bits { data: &body[2..], pos: 0, word: 0, left: 0 };
    let mut out = Output { bytes: Vec::new(), exact, window: 1 << (8 + (cmf >> 4)) };
    loop {
        let last = bits.take(1)?;
        match bits.take(2)? {
            0 => out.stored(&mut bits)?,
            1 => out.compressed(&mut bits, FIXED.get_or_init(fixed).as_ref().map_err(Clone::clone)?)?,
            2 => {
                let trees = dynamic(&mut bits)?;
                out.compressed(&mut bits, &trees)?;
            }
            _ => return Err(bad("reserved DEFLATE block type")),
        }
        if last == 1 { break; }
    }
    bits.align();
    if bits.pos != bits.data.len() { return Err(bad("bytes after final DEFLATE block")); }
    if out.bytes.len() != exact { return Err(bad("too few inflated bytes")); }
    if super::adler(&out.bytes).to_be_bytes() != checksum { return Err(bad("Adler-32 mismatch")); }
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Write field values and explicit RFC codes without using the compressor.
    #[derive(Default)]
    struct Stream(Vec<u8>, u8);

    impl Stream {
        fn field(&mut self, value: u16, n: u8) {
            for i in 0..n {
                if self.1 == 0 { self.0.push(0); }
                *self.0.last_mut().unwrap() |= (((value >> i) & 1) as u8) << self.1;
                self.1 = (self.1 + 1) & 7;
            }
        }

        fn code(&mut self, value: u16, n: u8) {
            for i in (0..n).rev() { self.field(value >> i, 1); }
        }
    }

    fn wrap(body: &[u8], expected: &[u8]) -> Vec<u8> {
        let mut z = vec![0x78,0x01];
        z.extend_from_slice(body);
        z.extend_from_slice(&super::super::adler(expected).to_be_bytes());
        z
    }

    #[test]
    fn stored_length_header_checksum_and_exact_output() -> R<()> {
        let z = [0x78,1,0xf9,3,0,252,255,b'a',b'b',b'c',2,77,1,39];
        assert_eq!(decompress(&z, 3)?, b"abc");
        for n in [0,2,4,usize::MAX] { assert!(decompress(&z, n).is_err()); }
        for i in 0..z.len() { assert!(decompress(&z[..i], 3).is_err()); }
        for i in [0,1,3,5,7,10,13] {
            let mut bad = z;
            bad[i] ^= 1;
            assert!(decompress(&bad, 3).is_err());
        }
        let mut dict = z;
        dict[1] = 0x20; // Valid FCHECK but FDICT is set.
        assert!(decompress(&dict, 3).is_err());
        assert!(decompress(&wrap(&[7], &[]), 0).is_err());
        assert!(decompress(&wrap(&[3,0,0], &[]), 0).is_err());
        Ok(())
    }

    #[test]
    fn fixed_literals_and_overlapping_copies() -> R<()> {
        let mut s = Stream::default();
        s.field(3, 3);
        s.code(48+65, 8);
        s.code(48+66, 8);
        s.code(4, 7); // 260, six bytes.
        s.code(1, 5);
        s.code(197, 8); // 285, 258 bytes.
        s.code(0, 5);
        s.code(0, 7);
        let mut raw = b"ABABABAB".to_vec();
        raw.extend([b'B'; 258]);
        let z = wrap(&s.0, &raw);
        assert_eq!(decompress(&z, raw.len())?, raw);
        assert!(decompress(&z, raw.len()-1).is_err());
        Ok(())
    }

    #[test]
    fn distance_can_cross_blocks_but_not_the_advertised_window() -> R<()> {
        let mut s = Stream(vec![0,1,1,254,254], 0);
        s.0.extend([b'q'; 257]);
        s.field(3, 3);
        s.code(1, 7);
        s.code(16, 5);
        s.field(0, 7); // Distance 257.
        s.code(0, 7);
        let mut z = wrap(&s.0, &[b'q'; 260]);
        assert_eq!(decompress(&z, 260)?, [b'q'; 260]);
        z[..2].copy_from_slice(&[8,29]); // Valid FCHECK, 256-byte window.
        assert!(decompress(&z, 260).is_err());
        Ok(())
    }

    #[test]
    fn dynamic_repeat_crosses_into_the_distance_alphabet() -> R<()> {
        let mut s = Stream::default();
        s.field(5, 3);
        s.field(0, 5);
        s.field(1, 5);
        s.field(14, 4);
        // The length alphabet consists of 1, 16, 17 and 18 in canonical order.
        for i in 0..18 { s.field(if i < 3 || i == 17 { 2 } else { 0 }, 3); }
        let prefix = s.0.clone();
        let offset = s.1;
        s.code(2, 2);
        s.field(7, 3); // 10 zeros.
        s.code(3, 2);
        s.field(127, 7); // 138 zeros.
        s.code(3, 2);
        s.field(96, 7); // 107 zeros.
        s.code(0, 2); // Symbol 255 has length one.
        s.code(1, 2);
        s.field(0, 2); // Repeat for 256 and both distance codes.
        s.code(0, 1);
        s.code(1, 1);
        assert_eq!(decompress(&wrap(&s.0, &[255]), 1)?, [255]);
        let mut invalid = Stream(prefix, offset);
        invalid.code(1, 2); // No previous length.
        invalid.field(0, 2);
        assert!(decompress(&wrap(&invalid.0, &[]), 0).is_err());
        Ok(())
    }

    #[test]
    fn dynamic_literal_only_block_has_no_distance_codes() -> R<()> {
        let mut s = Stream::default();
        s.field(5, 3);
        s.field(0, 5);
        s.field(0, 5);
        s.field(14, 4);
        // Only 0, 1, 17 and 18 occur in the length alphabet.
        for i in 0..18 { s.field(if matches!(i,1..=3|17) { 2 } else { 0 }, 3); }
        s.code(3, 2);
        s.field(54, 7);
        s.code(1, 2); // Literal A.
        s.code(3, 2);
        s.field(127, 7);
        s.code(3, 2);
        s.field(41, 7);
        s.code(1, 2); // EOB.
        s.code(0, 2); // Empty distance alphabet.
        s.field(8, 4);
        assert_eq!(decompress(&wrap(&s.0, b"AAA"), 3)?, b"AAA");
        Ok(())
    }

    #[test]
    fn long_codes_and_malformed_trees() -> R<()> {
        let t = Tree::new(&[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,15], Kind::Literal)?;
        let mut b = Bits { data: &[255,255], pos: 0, word: 0, left: 0 };
        assert_eq!(t.symbol(&mut b)?, 15);
        assert!(t.symbol(&mut b).is_err());
        assert!(Tree::new(&[1,1,1], Kind::Literal).is_err());
        assert!(Tree::new(&[2,2], Kind::Distance).is_err());
        assert!(Tree::new(&[1], Kind::Lengths).is_err());
        assert!(Tree::new(&[0], Kind::Literal).is_err());
        Ok(())
    }

    #[test]
    fn reserved_codes_and_impossible_history() {
        for (code, n, distance) in [(198,8,0),(199,8,0),(1,7,30),(1,7,31),(1,7,0)] {
            let mut s = Stream::default();
            s.field(3, 3);
            s.code(code, n);
            s.code(distance, 5);
            s.code(0, 7);
            assert!(decompress(&wrap(&s.0, &[0;3]), 3).is_err());
        }
    }
}
