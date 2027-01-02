//! Variable-length codes in ITU-T H.263 (01/2005), clauses 5.3 and 5.4.
use super::Bits;
use crate::{corrupt, R};

#[derive(Clone, Copy)]
enum Edge<T> {
    Empty,
    Node(usize),
    Symbol(T),
}

struct Book<T, const N: usize> {
    nodes: [[Edge<T>; 2]; N],
}

impl<T: Copy, const N: usize> Book<T, N> {
    // Build at compile time from codewords in ITU table order. An
    // assignment to an occupied edge would hide a valid codeword.
    const fn new(rows: &[(&str, T)]) -> Self {
        let mut nodes = [[Edge::Empty; 2]; N];
        let mut next = 1;
        let mut i = 0;
        while i < rows.len() {
            let word = rows[i].0.as_bytes();
            assert!(!word.is_empty() && word.len() <= 13);
            let mut node = 0;
            let mut j = 0;
            while j < word.len() {
                let bit = (word[j] - b'0') as usize;
                let edge = nodes[node][bit];
                if j + 1 == word.len() {
                    assert!(matches!(edge, Edge::Empty));
                    nodes[node][bit] = Edge::Symbol(rows[i].1);
                } else {
                    node = match edge {
                        Edge::Empty => {
                            nodes[node][bit] = Edge::Node(next);
                            next += 1;
                            next - 1
                        }
                        Edge::Node(index) => index,
                        Edge::Symbol(_) => panic!("overlapping H.263 codewords"),
                    };
                }
                j += 1;
            }
            i += 1;
        }
        assert!(next == N);
        Self { nodes }
    }

    fn read(&self, b: &mut Bits<'_>, error: &str) -> R<T> {
        let mut node = 0;
        for _ in 0..13 {
            match self.nodes[node][b.read(1)?] {
                Edge::Empty => break,
                Edge::Node(index) => node = index,
                Edge::Symbol(value) => return Ok(value),
            }
        }
        Err(corrupt("invalid_bitstream", error))
    }
}

type Mb = Option<(usize, usize)>;
type Event = Option<(bool, usize, i32)>;

pub(super) fn mcbpc(b: &mut Bits<'_>, intra_picture: bool) -> R<Mb> {
    if intra_picture {
        INTRA.read(b, "invalid H.263 I-picture MCBPC")
    } else {
        PREDICTED.read(b, "invalid H.263 P-picture MCBPC")
    }
}

pub(super) fn cbpy(b: &mut Bits<'_>, intra: bool) -> R<usize> {
    let pattern = CBPY.read(b, "invalid H.263 CBPY")?;
    Ok(if intra { pattern } else { pattern ^ 15 })
}

pub(super) fn mvd(b: &mut Bits<'_>) -> R<i32> {
    MVD.read(b, "invalid H.263 motion difference")
}

pub(super) fn coef(b: &mut Bits<'_>) -> R<(bool, usize, i32)> {
    if let Some((last, run, magnitude)) = TCOEF.read(b, "invalid H.263 TCOEF")? {
        let negative = b.read(1)? != 0;
        return Ok((last, run, if negative { -magnitude } else { magnitude }));
    }
    // Table 17. The -128 escape extension belongs to Annex T.
    let last = b.read(1)? != 0;
    let run = b.read(6)?;
    let level = b.read(8)? as i8;
    if level == 0 || level == i8::MIN {
        return Err(corrupt("invalid_bitstream", "forbidden baseline H.263 escape level"));
    }
    Ok((last, run, i32::from(level)))
}

// Table 7.
static INTRA: Book<Mb, 11> = Book::new(&[
    ("1", Some((3, 0))), ("001", Some((3, 1))),
    ("010", Some((3, 2))), ("011", Some((3, 3))),
    ("0001", Some((4, 0))), ("000001", Some((4, 1))),
    ("000010", Some((4, 2))), ("000011", Some((4, 3))),
    ("000000001", None),
]);

// Table 8.
static PREDICTED: Book<Mb, 26> = Book::new(&[
    ("1", Some((0, 0))), ("0011", Some((0, 1))),
    ("0010", Some((0, 2))), ("000101", Some((0, 3))),
    ("011", Some((1, 0))), ("0000111", Some((1, 1))),
    ("0000110", Some((1, 2))), ("000000101", Some((1, 3))),
    ("010", Some((2, 0))), ("0000101", Some((2, 1))),
    ("0000100", Some((2, 2))), ("00000101", Some((2, 3))),
    ("00011", Some((3, 0))), ("00000100", Some((3, 1))),
    ("00000011", Some((3, 2))), ("0000011", Some((3, 3))),
    ("000100", Some((4, 0))), ("000000100", Some((4, 1))),
    ("000000011", Some((4, 2))), ("000000010", Some((4, 3))),
    ("000000001", None), ("00000000010", Some((5, 0))),
    ("0000000001100", Some((5, 1))), ("0000000001110", Some((5, 2))),
    ("0000000001111", Some((5, 3))),
]);

// Table 12.
static CBPY: Book<usize, 16> = Book::new(&[
    ("0011", 0), ("00101", 1), ("00100", 2), ("1001", 3),
    ("00011", 4), ("0111", 5), ("000010", 6), ("1011", 7),
    ("00010", 8), ("000011", 9), ("0101", 10), ("1010", 11),
    ("0100", 12), ("1000", 13), ("0110", 14), ("11", 15),
]);

// Table 14.
static MVD: Book<i32, 65> = Book::new(&[
    ("0000000000101", -32), ("0000000000111", -31), ("000000000101", -30),
    ("000000000111", -29), ("000000001001", -28), ("000000001011", -27),
    ("000000001101", -26), ("000000001111", -25), ("00000001001", -24),
    ("00000001011", -23), ("00000001101", -22), ("00000001111", -21),
    ("00000010001", -20), ("00000010011", -19), ("00000010101", -18),
    ("00000010111", -17), ("00000011001", -16), ("00000011011", -15),
    ("00000011101", -14), ("00000011111", -13), ("00000100001", -12),
    ("00000100011", -11), ("0000010011", -10), ("0000010101", -9),
    ("0000010111", -8), ("00000111", -7), ("00001001", -6),
    ("00001011", -5), ("0000111", -4), ("00011", -3),
    ("0011", -2), ("011", -1), ("1", 0),
    ("010", 1), ("0010", 2), ("00010", 3),
    ("0000110", 4), ("00001010", 5), ("00001000", 6),
    ("00000110", 7), ("0000010110", 8), ("0000010100", 9),
    ("0000010010", 10), ("00000100010", 11), ("00000100000", 12),
    ("00000011110", 13), ("00000011100", 14), ("00000011010", 15),
    ("00000011000", 16), ("00000010110", 17), ("00000010100", 18),
    ("00000010010", 19), ("00000010000", 20), ("00000001110", 21),
    ("00000001100", 22), ("00000001010", 23), ("00000001000", 24),
    ("000000001110", 25), ("000000001100", 26), ("000000001010", 27),
    ("000000001000", 28), ("000000000110", 29), ("000000000100", 30),
    ("0000000000110", 31),
]);

// Table 16. Read the sign bit separately. None marks ESCAPE.
static TCOEF: Book<Event, 103> = Book::new(&[
    ("10", Some((false, 0, 1))), ("1111", Some((false, 0, 2))),
    ("010101", Some((false, 0, 3))), ("0010111", Some((false, 0, 4))),
    ("00011111", Some((false, 0, 5))), ("000100101", Some((false, 0, 6))),
    ("000100100", Some((false, 0, 7))), ("0000100001", Some((false, 0, 8))),
    ("0000100000", Some((false, 0, 9))), ("00000000111", Some((false, 0, 10))),
    ("00000000110", Some((false, 0, 11))), ("00000100000", Some((false, 0, 12))),
    ("110", Some((false, 1, 1))), ("010100", Some((false, 1, 2))),
    ("00011110", Some((false, 1, 3))), ("0000001111", Some((false, 1, 4))),
    ("00000100001", Some((false, 1, 5))), ("000001010000", Some((false, 1, 6))),
    ("1110", Some((false, 2, 1))), ("00011101", Some((false, 2, 2))),
    ("0000001110", Some((false, 2, 3))), ("000001010001", Some((false, 2, 4))),
    ("01101", Some((false, 3, 1))), ("000100011", Some((false, 3, 2))),
    ("0000001101", Some((false, 3, 3))), ("01100", Some((false, 4, 1))),
    ("000100010", Some((false, 4, 2))), ("000001010010", Some((false, 4, 3))),
    ("01011", Some((false, 5, 1))), ("0000001100", Some((false, 5, 2))),
    ("000001010011", Some((false, 5, 3))), ("010011", Some((false, 6, 1))),
    ("0000001011", Some((false, 6, 2))), ("000001010100", Some((false, 6, 3))),
    ("010010", Some((false, 7, 1))), ("0000001010", Some((false, 7, 2))),
    ("010001", Some((false, 8, 1))), ("0000001001", Some((false, 8, 2))),
    ("010000", Some((false, 9, 1))), ("0000001000", Some((false, 9, 2))),
    ("0010110", Some((false, 10, 1))), ("000001010101", Some((false, 10, 2))),
    ("0010101", Some((false, 11, 1))), ("0010100", Some((false, 12, 1))),
    ("00011100", Some((false, 13, 1))), ("00011011", Some((false, 14, 1))),
    ("000100001", Some((false, 15, 1))), ("000100000", Some((false, 16, 1))),
    ("000011111", Some((false, 17, 1))), ("000011110", Some((false, 18, 1))),
    ("000011101", Some((false, 19, 1))), ("000011100", Some((false, 20, 1))),
    ("000011011", Some((false, 21, 1))), ("000011010", Some((false, 22, 1))),
    ("00000100010", Some((false, 23, 1))), ("00000100011", Some((false, 24, 1))),
    ("000001010110", Some((false, 25, 1))), ("000001010111", Some((false, 26, 1))),
    ("0111", Some((true, 0, 1))), ("000011001", Some((true, 0, 2))),
    ("00000000101", Some((true, 0, 3))), ("001111", Some((true, 1, 1))),
    ("00000000100", Some((true, 1, 2))), ("001110", Some((true, 2, 1))),
    ("001101", Some((true, 3, 1))), ("001100", Some((true, 4, 1))),
    ("0010011", Some((true, 5, 1))), ("0010010", Some((true, 6, 1))),
    ("0010001", Some((true, 7, 1))), ("0010000", Some((true, 8, 1))),
    ("00011010", Some((true, 9, 1))), ("00011001", Some((true, 10, 1))),
    ("00011000", Some((true, 11, 1))), ("00010111", Some((true, 12, 1))),
    ("00010110", Some((true, 13, 1))), ("00010101", Some((true, 14, 1))),
    ("00010100", Some((true, 15, 1))), ("00010011", Some((true, 16, 1))),
    ("000011000", Some((true, 17, 1))), ("000010111", Some((true, 18, 1))),
    ("000010110", Some((true, 19, 1))), ("000010101", Some((true, 20, 1))),
    ("000010100", Some((true, 21, 1))), ("000010011", Some((true, 22, 1))),
    ("000010010", Some((true, 23, 1))), ("000010001", Some((true, 24, 1))),
    ("0000000111", Some((true, 25, 1))), ("0000000110", Some((true, 26, 1))),
    ("0000000101", Some((true, 27, 1))), ("0000000100", Some((true, 28, 1))),
    ("00000100100", Some((true, 29, 1))), ("00000100101", Some((true, 30, 1))),
    ("00000100110", Some((true, 31, 1))), ("00000100111", Some((true, 32, 1))),
    ("000001011000", Some((true, 33, 1))), ("000001011001", Some((true, 34, 1))),
    ("000001011010", Some((true, 35, 1))), ("000001011011", Some((true, 36, 1))),
    ("000001011100", Some((true, 37, 1))), ("000001011101", Some((true, 38, 1))),
    ("000001011110", Some((true, 39, 1))), ("000001011111", Some((true, 40, 1))),
    ("0000011", None),
]);

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn bytes(word: &str) -> Vec<u8> {
        let mut data = Vec::new();
        for (i, bit) in word.bytes().filter(|&x| x != b' ').enumerate() {
            if i % 8 == 0 { data.push(0); }
            data[i / 8] |= (bit - b'0') << (7 - i % 8);
        }
        data
    }

    #[test]
    fn stuffing_and_patterns() {
        let data = bytes("000000001 000010 00101 1");
        let mut bits = Bits::new(&data);
        assert_eq!(mcbpc(&mut bits, true).unwrap(), None);
        assert_eq!(mcbpc(&mut bits, true).unwrap(), Some((4, 2)));
        assert_eq!(cbpy(&mut bits, true).unwrap(), 1);
        assert_eq!(mcbpc(&mut bits, true).unwrap(), Some((3, 0)));
        let data = bytes("000000001 0000000001110 00101 1");
        let mut bits = Bits::new(&data);
        assert_eq!(mcbpc(&mut bits, false).unwrap(), None);
        assert_eq!(mcbpc(&mut bits, false).unwrap(), Some((5, 2)));
        assert_eq!(cbpy(&mut bits, false).unwrap(), 14);
        assert_eq!(mcbpc(&mut bits, false).unwrap(), Some((0, 0)));
    }

    #[test]
    fn half_sample_units_include_the_negative_endpoint() {
        let data = bytes("1 011 010 0000000000101 0000000000110 00000111");
        let mut bits = Bits::new(&data);
        for expected in [0, -1, 1, -32, 31, -7] {
            assert_eq!(mvd(&mut bits).unwrap(), expected);
        }
    }

    #[test]
    fn coefficient_sign_and_escape() {
        let data = bytes("100 0101011 0000010111111 0000011 1 111111 10000001 01110");
        let mut bits = Bits::new(&data);
        for expected in [(false, 0, 1), (false, 0, -3), (true, 40, -1), (true, 63, -127), (true, 0, 1)] {
            assert_eq!(coef(&mut bits).unwrap(), expected);
        }
        // Section 5.4.2 also permits escaping a common event.
        let data = bytes("0000011 0 000000 00000001");
        assert_eq!(coef(&mut Bits::new(&data)).unwrap(), (false, 0, 1));
        for level in ["00000000", "10000000"] {
            let data = bytes(&format!("0000011 1 000001 {level}"));
            assert!(coef(&mut Bits::new(&data)).is_err());
        }
    }

    #[test]
    fn truncated_and_unused_words() {
        for data in [&[][..], &[0], &[0, 0]] {
            assert!(mcbpc(&mut Bits::new(data), true).is_err());
            assert!(mcbpc(&mut Bits::new(data), false).is_err());
            assert!(cbpy(&mut Bits::new(data), true).is_err());
            assert!(mvd(&mut Bits::new(data)).is_err());
            assert!(coef(&mut Bits::new(data)).is_err());
        }
        assert!(coef(&mut Bits::new(&[0x1f])).is_err()); // missing sign
        assert!(coef(&mut Bits::new(&[6, 0])).is_err()); // short escape
    }

    #[test]
    fn all_table_entries_reachable() {
        let mut i_modes = BTreeSet::new();
        let mut p_modes = BTreeSet::new();
        let mut patterns = BTreeSet::new();
        let mut vectors = BTreeSet::new();
        let mut events = BTreeSet::new();
        for prefix in 0u16..8192 {
            let data = (prefix << 3).to_be_bytes();
            i_modes.extend(mcbpc(&mut Bits::new(&data), true));
            p_modes.extend(mcbpc(&mut Bits::new(&data), false));
            patterns.extend(cbpy(&mut Bits::new(&data), true));
            vectors.extend(mvd(&mut Bits::new(&data)));
            events.extend(coef(&mut Bits::new(&data)));
        }
        assert_eq!((i_modes.len(), p_modes.len()), (9, 25));
        assert!(patterns.into_iter().eq(0..16));
        assert!(vectors.into_iter().eq(-32..32));
        // Both signs for 102 regular events. Escapes require 22 bits.
        assert_eq!(events.len(), 204);
    }
}
