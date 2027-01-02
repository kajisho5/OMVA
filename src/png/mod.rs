//! PNG pixels and APNG display frames, RFC 2083 and PNG Third Edition.
//! Values are unassociated RGBA in the image's own colour space.

mod deflate;
mod head;
mod inflate;
mod rows;
mod read;
mod write;
pub mod animated;

pub use read::decode;
pub use head::Head;
pub use write::{encode, encode_pixels, encode_wide};
#[cfg(test)]
use write::chunk;
use crate::{corrupt, unsupported, PErr, R};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Frame {
    /// Complete canvas in row order, RGBA8 or big-endian RGBA16.
    pub pixels: Vec<u8>,
    /// Duration in seconds as a fraction. Zero denominator means 100.
    pub delay: [u16; 2],
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// 8 or 16. Lower source depths expand to eight bits.
    pub depth: u8,
    /// None for a static PNG, Some(0) for an infinite animation.
    pub plays: Option<u32>,
    /// Default PNG image if it is separate from the animation.
    pub poster: Option<Vec<u8>>,
    pub frames: Vec<Frame>,
}

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const LIMIT: usize = 256 << 20;

fn bad(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("PNG {message}"))
}

fn size(w: usize, h: usize, depth: u8, count: usize) -> R<usize> {
    let bpp = if depth == 16 { 8 } else { 4 };
    w.checked_mul(h).and_then(|n| n.checked_mul(bpp))
        .filter(|&n| n <= LIMIT && count <= LIMIT / n.max(1))
        .ok_or_else(|| unsupported("unsupported_format", "PNG exceeds 256 MiB of output pixels"))
}

// RFC 1950, section 2.2. Reduce after bounded groups to avoid overflow.
fn adler(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for part in data.chunks(4096) {
        for &v in part {
            a += u32::from(v);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

// RFC 2083 section 3.4. Each input byte enters low bit first.
const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut x = i as u32;
        let mut k = 0;
        while k < 8 {
            x = (x >> 1) ^ if x & 1 == 1 { 0xedb88320 } else { 0 };
            k += 1;
        }
        table[i] = x;
        i += 1;
    }
    table
};

fn crc(data: &[u8]) -> u32 {
    let mut value = u32::MAX;
    for &byte in data {
        value = (value >> 8) ^ CRC[(value as u8 ^ byte) as usize];
    }
    !value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_sums() {
        assert_eq!(crc(b"123456789"), 0xcbf43926);
        assert_eq!(adler(b"Wikipedia"), 0x11e60398);
        assert_eq!(crc(b"IEND"), 0xae426082);
    }

    fn sample(depth: u8) -> Image {
        let n = 19*27*usize::from(depth)/2;
        let pixels = (0..n).map(|i| (i*37 + i*i/19) as u8).collect();
        Image { width: 19, height: 27, depth, plays: None, poster: None,
            frames: vec![Frame { pixels, delay: [0,0] }] }
    }

    #[test]
    fn animated_with_and_without_separate_default() {
        for d in [8,16] {
            let mut image = sample(d);
            let check = |image: &Image| {
                let data = encode(image).unwrap();
                assert_eq!(decode(&data).unwrap(), *image);
            };
            check(&image);
            image.plays = Some(2);
            image.frames[0].delay = [3,0];
            check(&image);
            let mut frame = image.frames[0].clone();
            frame.delay = [65535,65535];
            frame.pixels[371] ^= 82;
            image.frames.push(frame);
            check(&image);
            image.poster = Some(vec![0; image.frames[0].pixels.len()]);
            check(&image);
        }
    }

    #[test]
    fn all_truncations_and_crc() {
        let image = Image { width: 1, height: 1, depth: 8, poster: None, plays: None,
            frames: vec![Frame { pixels: vec![255;4], delay: [0,0] }] };
        let mut data = encode(&image).unwrap();
        for i in 0..data.len() {
            assert!(decode(&data[..i]).is_err());
            data[i] ^= 1;
            assert!(decode(&data).is_err());
            data[i] ^= 1;
        }
        data.push(0);
        assert!(decode(&data).is_err());
    }

    #[test]
    fn size_and_animation_limits() {
        let mut image = sample(8);
        image.width = usize::MAX;
        assert!(encode(&image).is_err());
        image.width = 19;
        image.plays = Some(0);
        let mut data = encode(&image).unwrap();
        data[41..45].copy_from_slice(&0x7fffffffu32.to_be_bytes());
        let sum = crc(&data[37..49]);
        data[49..53].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(decode(&data).unwrap_err().category, "unsupported_format");
        image.frames[0].pixels.pop();
        assert!(encode(&image).is_err());
    }
}
