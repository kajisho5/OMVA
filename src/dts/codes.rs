//! DTS core entropy and scalar quantization indexes (ETSI TS 102 114).
use super::Bits;
use crate::{corrupt, R};

#[path = "tables.rs"]
mod tables;
use tables::*;

type Book = &'static [[i16; 2]];
const EMPTY: i16 = 127;
const BRANCH: i16 = 128;

// The printed codebooks are not canonical. Build prefix trees at compile
// time, checking that no word is a prefix of another in either direction.
// Leaf values are in -64..=64, so larger values can name internal nodes.
const fn tree<const N: usize>(data: [(i16, u8, u16); N]) -> [[i16; 2]; N] {
    let mut nodes = [[EMPTY; 2]; N];
    let mut next = 1;
    let mut i = 0;
    while i < N {
        let (value, mut size, code) = data[i];
        assert!(value >= -64 && value <= 64);
        assert!(size > 0 && size <= 16 && (code as u32) < 1 << size);
        let mut node = 0;
        while size > 0 {
            size -= 1;
            let bit = (code as usize >> size) & 1;
            let child = nodes[node][bit];
            if size == 0 {
                assert!(child == EMPTY);
                nodes[node][bit] = value;
            } else if child == EMPTY {
                nodes[node][bit] = BRANCH + next as i16;
                node = next;
                next += 1;
            } else {
                assert!(child >= BRANCH);
                node = (child - BRANCH) as usize;
            }
        }
        i += 1;
    }
    assert!(next + 1 == N);
    nodes
}

fn group(levels: usize) -> &'static [Book] {
    match levels {
        3 => &[A3],
        4 => &[A4, B4, C4, D4],
        5 => &[A5, B5, C5],
        7 => &[A7, B7, C7],
        9 => &[A9, B9, C9],
        12 => &[A12, B12, C12, D12, E12],
        13 => &[A13, B13, C13],
        17 => &[A17, B17, C17, D17, E17, F17, G17],
        25 => &[A25, B25, C25, D25, E25, F25, G25],
        33 => &[A33, B33, C33, D33, E33, F33, G33],
        65 => &[A65, B65, C65, D65, E65, F65, G65],
        129 => &[A129, B129, C129, D129, E129, F129, G129],
        _ => &[],
    }
}

const SCALE: &[Book] = &[SA129, SB129, SC129, SD129, SE129];

fn symbol(bits: &mut Bits<'_>, book: Book) -> R<i32> {
    let mut node = 0;
    for _ in 0..16 {
        let child = book[node][bits.read(1)?];
        if child == EMPTY { break; }
        if child < BRANCH { return Ok(i32::from(child)); }
        node = (child - BRANCH) as usize;
    }
    Err(corrupt("invalid_bitstream", "DTS Huffman code absent from codebook"))
}

// Side information uses TMODE 0..=3, ABITS 1..=12, and signed scale
// differences. The 129-level AUDIO codebooks are a separate group.
pub(super) fn huff(bits: &mut Bits<'_>, levels: usize, book: usize) -> R<i32> {
    let books = if levels == 129 { SCALE } else { group(levels) };
    let table = books.get(book)
        .ok_or_else(|| corrupt("invalid_bitstream", "invalid DTS Huffman selector"))?;
    symbol(bits, table)
}

pub(super) fn audio(bits: &mut Bits<'_>, abits: usize, sel: usize) -> R<[i32; 8]> {
    // Table 5-26 assigns the final selector to either block codes (V)
    // or two's-complement samples (NFE). No selector above ABITS 10.
    const LEVELS: [usize; 11] = [0, 3, 5, 7, 9, 13, 17, 25, 33, 65, 129];
    const WIDTH: [usize; 8] = [0, 7, 10, 12, 13, 15, 17, 19];
    let mut samples = [0; 8];
    if abits == 0 { return Ok(samples); }
    if abits > 26 {
        return Err(corrupt("invalid_bitstream", "DTS bit allocation exceeds 26"));
    }
    if let Some(&levels) = LEVELS.get(abits) {
        let books = group(levels);
        if let Some(&book) = books.get(sel) {
            for x in &mut samples {
                *x = symbol(bits, book)?;
            }
            return Ok(samples);
        }
        if sel != books.len() {
            return Err(corrupt("invalid_bitstream", "invalid DTS sample selector"));
        }
        if abits <= 7 {
            // Annex C.3.2 / D.6. The earliest sample is the least
            // significant of four digits in the quantizer's radix.
            for block in samples.as_chunks_mut::<4>().0 {
                let mut value = bits.read(WIDTH[abits])?;
                for x in block {
                    *x = (value % levels) as i32 - (levels / 2) as i32;
                    value /= levels;
                }
                if value != 0 {
                    return Err(corrupt("invalid_bitstream", "DTS block code exceeds four indexes"));
                }
            }
            return Ok(samples);
        }
    }
    let width = abits - 3;
    let sign = 1 << (width - 1);
    for x in &mut samples {
        *x = (bits.read(width)? as i32 ^ sign) - sign;
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_codebook_covers_its_alphabet_once() {
        let mut count = 0;
        for n in [3, 4, 5, 7, 9, 12, 13, 17, 25, 33, 65, 129] {
            let first = match n { 4 => 0, 12 => 1, _ => -(n as i32 / 2) };
            let expected: Vec<i32> = (first..first + n as i32).collect();
            let scales = if n == 129 { SCALE } else { &[] };
            for &book in group(n).iter().chain(scales) {
                // A word of length L covers 2^(16-L) consecutive prefixes.
                let mut prefix = 0u32;
                let mut results = Vec::new();
                while prefix < 65536 {
                    let data = (prefix as u16).to_be_bytes();
                    let mut bits = Bits::new(&data);
                    results.push(symbol(&mut bits, book).unwrap());
                    prefix += 1 << (16 - bits.pos);
                }
                results.sort_unstable();
                assert_eq!(results, expected);
                count += 1;
            }
        }
        assert_eq!(count, 62);
    }

    #[test]
    fn signed_and_unsigned_books() {
        // C4 assigns 0 to mode 2. A12 assigns it to allocation 1.
        assert_eq!(huff(&mut Bits::new(&[0]), 4, 2).unwrap(), 2);
        assert_eq!(huff(&mut Bits::new(&[0]), 12, 0).unwrap(), 1);
        assert_eq!(huff(&mut Bits::new(&[0xfc, 0]), 12, 0).unwrap(), 12);
        assert_eq!(huff(&mut Bits::new(&[0xa0]), 129, 0).unwrap(), -1);
        // A129 uses different words from SA129.
        assert_eq!(audio(&mut Bits::new(&[0x99; 4]), 10, 0).unwrap(), [-1; 8]);
        assert!(huff(&mut Bits::new(&[0xfc]), 12, 0).is_err());
        assert!(huff(&mut Bits::new(&[0]), 129, 5).is_err());
        assert!(audio(&mut Bits::new(&[]), 2, 4).is_err());
    }

    #[test]
    fn entries_from_etsi_v121() {
        for (book, size, code, expected) in [
            (D65, 15, 28851u16, 31), (D65, 15, 28850, -31),
            (D65, 15, 28849, 32), (D65, 15, 28848, -32),
            (D129, 11, 1582, 37), (D129, 11, 1581, -37),
        ] {
            let bytes = (code << (16 - size)).to_be_bytes();
            let mut bits = Bits::new(&bytes);
            assert_eq!(symbol(&mut bits, book).unwrap(), expected);
            assert_eq!(bits.pos, size);
        }
    }

    #[test]
    fn block_radix_and_unused_indexes() {
        // Annex C.3.2 decodes code 64 to [0, -1, 0, 1]. Code 80 is
        // the last 3-level block, even though seven bits can hold 127.
        let mut bits = Bits::new(&[0x81, 0x40]);
        assert_eq!(audio(&mut bits, 1, 1).unwrap(), [0, -1, 0, 1, 1, 1, 1, 1]);
        assert_eq!(bits.pos, 14);
        assert!(audio(&mut Bits::new(&[0x81, 0x44]), 1, 1).is_err());
        for (i, width) in [7, 10, 12, 13, 15, 17, 19].into_iter().enumerate() {
            let mut bits = Bits::new(&[0; 5]);
            let sel = [1, 3, 3, 3, 3, 7, 7][i];
            let min = [-1, -2, -3, -4, -6, -8, -12][i];
            assert_eq!(audio(&mut bits, i + 1, sel).unwrap(), [min; 8]);
            assert_eq!(bits.pos, 2*width);
            assert!(audio(&mut Bits::new(&[255; 5]), i + 1, sel).is_err());
        }
    }

    #[test]
    fn raw_signed_width_and_no_bits() {
        assert_eq!(audio(&mut Bits::new(&[]), 0, 0).unwrap(), [0; 8]);
        let mut bits = Bits::new(&[0x80, 0x7f, 0xff, 0, 1, 2, 3, 4]);
        assert_eq!(audio(&mut bits, 11, 0).unwrap(), [-128, 127, -1, 0, 1, 2, 3, 4]);
        for i in 8..=26 {
            let mut bits = Bits::new(&[255; 23]);
            assert_eq!(audio(&mut bits, i, if i <= 10 { 7 } else { 0 }).unwrap(), [-1; 8]);
            assert_eq!(bits.pos, (i - 3)*8);
        }
        assert!(audio(&mut Bits::new(&[0; 22]), 26, 0).is_err());
        assert!(audio(&mut Bits::new(&[0; 24]), 27, 0).is_err());
    }
}
