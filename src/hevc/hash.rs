//! Decoded picture hash SEI (§D.3.20). Hash the uncropped planes.

use super::*;

// RFC 1321 §3.4, integer part of 2^32 times abs(sin(i)), i = 1..64.
const T: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

fn md5(bytes: impl Iterator<Item = u8>, length: usize) -> [u8; 16] {
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let padding = (119 - length % 64) % 64;
    let mut input = bytes.chain([128]).chain(std::iter::repeat_n(0, padding)).chain((length as u64 * 8).to_le_bytes());
    for _ in 0..(length + padding + 9) / 64 {
        let words: [u32; 16] = std::array::from_fn(|_| {
            u32::from_le_bytes(std::array::from_fn(|_| input.next().unwrap_or_default()))
        });
        let [mut a, mut b, mut c, mut d] = state;
        for (i, &term) in T.iter().enumerate() {
            let (mask, pos, shifts) = match i / 16 {
                0 => ((b & c) | (!b & d), i, [7, 12, 17, 22]),
                1 => ((b & d) | (c & !d), 5*i+1, [5, 9, 14, 20]),
                2 => (b ^ c ^ d, 3*i+5, [4, 11, 16, 23]),
                _ => (c ^ (b | !d), 7*i, [6, 10, 15, 21]),
            };
            let sum = a.wrapping_add(mask).wrapping_add(words[pos % 16]).wrapping_add(term);
            (a, b, c, d) = (d, b.wrapping_add(sum.rotate_left(shifts[i%4])), b, c);
        }
        for (dst, v) in state.iter_mut().zip([a, b, c, d]) { *dst = dst.wrapping_add(v); }
    }
    std::array::from_fn(|i| state[i/4].to_le_bytes()[i%4])
}

pub fn check(index: u32, hash: &[u8], planes: &[Vec<u16>], s: &Sps) -> R<()> {
    for (i, plane) in planes.iter().enumerate() {
        let width = s.width as usize / s.subsampling(i).0;
        let bytes = s.depths[(i != 0) as usize].div_ceil(8) as usize;
        let data = plane.iter().flat_map(|v| v.to_le_bytes().into_iter().take(bytes));
        let result = match hash[0] {
            0 => md5(data, bytes * plane.len()).to_vec(),
            1 => {
                let mut crc = 0xffffu16;
                for byte in data.chain([0, 0]) {
                    for bit in (0..8).rev() {
                        let msb = crc >> 15;
                        crc = ((crc << 1) | ((byte as u16 >> bit) & 1)) ^ (msb * 0x1021);
                    }
                }
                crc.to_be_bytes().to_vec()
            }
            _ => {
                let mut sum = 0u32;
                for (j, b) in data.enumerate() {
                    let x = (j / bytes % width) as u32;
                    let y = (j / bytes / width) as u32;
                    sum = sum.wrapping_add(b as u32 ^ (x & 255) ^ (y & 255) ^ (x >> 8) ^ (y >> 8));
                }
                sum.to_be_bytes().to_vec()
            }
        };
        let pos = 1 + i*result.len();
        if hash.get(pos..pos+result.len()) != Some(&result) {
            return Err(invalid(&format!("decoded picture hash mismatch at picture {index}, plane {}", ["Y", "Cb", "Cr"][i])));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_padding() {
        for (n, digest) in [(0, "d41d8cd98f00b204e9800998ecf8427e"), (64, "014842d480b571495a4a0363793f7367")] {
            let value = md5(std::iter::repeat_n(b'a', n), n);
            assert_eq!(value.iter().map(|b| format!("{b:02x}")).collect::<String>(), digest);
        }
    }
}
