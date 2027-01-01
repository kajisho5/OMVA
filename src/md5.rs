//! MD5 (RFC 1321), which FLAC uses as a checksum of its samples. It is not
//! safe against somebody who wants to deceive, only against damage.

/// How far the sum is turned in each of the four steps of a round.
const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];

/// The whole part of 2³² · |sin(i + 1)| (RFC 1321, §3.4).
const SINES: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

pub struct Md5 {
    state: [u32; 4],
    /// The bytes that do not fill a block yet.
    held: Vec<u8>,
    length: u64,
}

impl Default for Md5 {
    fn default() -> Md5 {
        Md5 { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476], held: Vec::new(), length: 0 }
    }
}

impl Md5 {
    pub fn update(&mut self, mut bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        if !self.held.is_empty() {
            let (now, rest) = bytes.split_at(bytes.len().min(64 - self.held.len()));
            self.held.extend(now);
            bytes = rest;
            if self.held.len() < 64 {
                return;
            }
            let held = std::mem::take(&mut self.held);
            self.blocks(&held);
        }
        let (blocks, rest) = bytes.split_at(bytes.len() / 64 * 64);
        self.blocks(blocks);
        self.held.extend(rest);
    }

    fn blocks(&mut self, bytes: &[u8]) {
        for block in bytes.as_chunks::<64>().0 {
            let words: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(std::array::from_fn(|k| block[4 * i + k])));
            let [mut a, mut b, mut c, mut d] = self.state;
            // Each round has a loop of its own, so that the compiler can write out its steps.
            macro_rules! round {
                ($round:literal, $mixed:expr, $word:expr) => {
                    for i in 0..16 {
                        let (word, mixed): (usize, u32) = ($word(i) % 16, $mixed(b, c, d));
                        let sum = a.wrapping_add(mixed).wrapping_add(words[word]).wrapping_add(SINES[16 * $round + i]);
                        (a, b, c, d) = (d, b.wrapping_add(sum.rotate_left(TURNS[$round][i % 4])), b, c);
                    }
                };
            }
            round!(0, |b, c, d| b & c | !b & d, |i| i);
            round!(1, |b, c, d| b & d | c & !d, |i| 5 * i + 1);
            round!(2, |b, c, d| b ^ c ^ d, |i| 3 * i + 5);
            round!(3, |b, c, d| c ^ (b | !d), |i| 7 * i);
            for (state, value) in self.state.iter_mut().zip([a, b, c, d]) {
                *state = state.wrapping_add(value);
            }
        }
    }

    pub fn finish(mut self) -> [u8; 16] {
        let bits = self.length.wrapping_mul(8).to_le_bytes();
        let zeros = (119 - self.length % 64) % 64;
        self.update(&[&[0x80][..], &[0; 64][..zeros as usize], &bits].concat());
        std::array::from_fn(|i| self.state[i / 4].to_le_bytes()[i % 4])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(parts: &[&[u8]]) -> String {
        let mut md5 = Md5::default();
        parts.iter().for_each(|part| md5.update(part));
        md5.finish().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn the_examples_of_the_standard() {
        let digits = "12345678901234567890123456789012345678901234567890123456789012345678901234567890";
        for (text, expected) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            ("abcdefghijklmnopqrstuvwxyz", "c3fcd3d76192e4007dfb496cca67e13b"),
            ("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789", "d174ab98d277d9f5a5611c2c9f419d9f"),
            (digits, "57edf4a22be3c955ac49da2e2107b67a"),
        ] {
            assert_eq!(sum(&[text.as_bytes()]), expected, "{text}");
        }
    }

    #[test]
    fn the_parts_do_not_matter() {
        let bytes: Vec<u8> = (0..300u32).map(|i| (i * i % 251) as u8).collect();
        for length in 0..bytes.len() {
            let whole = sum(&[&bytes[..length]]);
            for size in [1, 3, 55, 64, 65, 128] {
                assert_eq!(sum(&bytes[..length].chunks(size).collect::<Vec<_>>()), whole, "{length} in parts of {size}");
            }
        }
    }
}
