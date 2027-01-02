//! ITU-T T.81, 8-bit Huffman-coded DCT pictures. Components are in frame
//! header order, without colour conversion or expansion of subsampled planes.

mod decode;
mod encode;
mod entropy;
mod head;
mod transform;

use crate::{PErr, R};
pub use decode::{decode, Decoder};
pub use encode::{encode, largest_error};
pub use head::{orientation, Head};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub planes: Vec<Plane>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    /// Sampling factors Hi and Vi (A.1.1).
    pub h: usize,
    pub v: usize,
    /// Unpadded rows, ceil(X Hi / Hmax) by ceil(Y Vi / Vmax).
    pub data: Vec<u8>,
}

// Figure A.6, zig-zag position to row-major index.
const SCAN: [usize; 64] = [
     0, 1, 8,16, 9, 2, 3,10,17,24,32,25,18,11, 4, 5,
    12,19,26,33,40,48,41,34,27,20,13, 6, 7,14,21,28,
    35,42,49,56,57,50,43,36,29,22,15,23,30,37,44,51,
    58,59,52,45,38,31,39,46,53,60,61,54,47,55,62,63,
];

fn validate(image: &Image) -> R<()> {
    let bad = |s: &str| PErr::new("invalid_argument", "invalid_request", s);
    if !(1..=65535).contains(&image.width) || !(1..=65535).contains(&image.height) {
        return Err(bad("JPEG dimensions outside 1..65535"));
    }
    let mut h = 1;
    let mut v = 1;
    let mut units = 0;
    for p in &image.planes {
        if !(1..=4).contains(&p.h) || !(1..=4).contains(&p.v) {
            return Err(bad("JPEG sampling factor outside 1..4"));
        }
        h = h.max(p.h);
        v = v.max(p.v);
        units += p.h * p.v;
    }
    if !matches!(image.planes.len(), 1 | 3) || units > 10 || image.planes.len() == 1 && units != 1 {
        return Err(bad("JPEG requires one 1x1 plane or three planes with at most ten blocks per MCU"));
    }
    for p in &image.planes {
        let w = (image.width * p.h).div_ceil(h);
        let rows = (image.height * p.v).div_ceil(v);
        if p.data.len() != w * rows {
            return Err(bad("JPEG plane length differs from its sampled dimensions"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray() -> Image {
        Image { width: 17, height: 9, planes: vec![Plane { h: 1, v: 1, data: vec![201;153] }] }
    }

    #[test]
    fn a_photo_of_24_megapixels_is_within_the_limits() {
        // Only the header, so what is missing is the picture, and not a smaller size.
        let head = |kind: u8, [a, b]: [u8; 2], [c, d]: [u8; 2]| {
            let data = [0xFF, 0xD8, 0xFF, kind, 0, 17, 8, a, b, c, d, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 0xFF, 0xD9];
            decode(&data).unwrap_err().code
        };
        let (high, wide) = (4000u16.to_be_bytes(), 6000u16.to_be_bytes());
        assert_eq!([head(0xC0, high, wide), head(0xC2, high, wide)], ["invalid_bitstream"; 2]);
        assert_eq!(head(0xC0, [0xFF; 2], [0xFF; 2]), "unsupported_format");
    }

    #[test]
    fn constant_partial_blocks_and_motion_tables() {
        for progressive in [false, true] {
            let full = encode(&gray(), 100, progressive).unwrap();
            assert_eq!(decode(&full).unwrap(), gray());
            let mut abbreviated = vec![255,216];
            let mut p = 2;
            while full[p+1] != 0xda {
                let end = p + 2 + usize::from(u16::from_be_bytes([full[p+2], full[p+3]]));
                if !matches!(full[p+1], 0xc4 | 0xdb) {
                    abbreviated.extend_from_slice(&full[p..end]);
                }
                p = end;
            }
            abbreviated.extend_from_slice(&full[p..]);
            assert!(decode(&abbreviated).is_err());
            let stream = [full.as_slice(), &abbreviated].concat();
            assert!(decode(&stream).is_err());
            let mut d = Decoder::default();
            let (first, n) = d.next_frame(&stream).unwrap();
            assert_eq!((first, n), (gray(), full.len()));
            assert_eq!(d.next_frame(&stream[n..]).unwrap(), (gray(), abbreviated.len()));
        }
    }

    #[test]
    fn sampling_and_spectral_selection() {
        for (h,v) in [(1,1),(2,1),(2,2),(1,2),(4,1)] {
            let plane = |h,v,n| Plane { h, v, data: (0..n).map(|i| (i * 31) as u8).collect() };
            let n = 19_usize.div_ceil(h)*17_usize.div_ceil(v);
            let image = Image { width: 19, height: 17, planes: vec![
                plane(h,v,19*17), plane(1,1,n), plane(1,1,n),
            ] };
            for q in [1, 70, 100] {
                let a = decode(&encode(&image, q, false).unwrap()).unwrap();
                let b = decode(&encode(&image, q, true).unwrap()).unwrap();
                assert_eq!(a, b);
                assert_eq!(a.planes[1].data.len(), n);
                if q == 100 {
                    for (x,y) in a.planes.iter().zip(&image.planes) {
                        assert!(x.data.iter().zip(&y.data).all(|(l,r)| l.abs_diff(*r) <= 2));
                    }
                }
            }
        }
    }

    #[test]
    fn marker_boundaries_and_invalid_parameters() {
        let good = encode(&gray(), 80, true).unwrap();
        for i in 0..good.len() { assert!(decode(&good[..i]).is_err()); }
        let start = |m| good.windows(2).position(|p| p == [255,m]).unwrap();
        let sof = start(0xc2);
        let sos = start(0xda);
        let dqt = start(0xdb);
        for (pos, val) in [(0,0),(sof+7,0),(sof+8,0),(sof+11,0x50),(sof+12,4),
            (sos+4,0),(sos+5,99),(sos+6,64),(sos+7,2),(sos+9,0x10),(dqt+5,0)]
        {
            let mut x = good.clone();
            x[pos] = val;
            if x != good { assert!(decode(&x).is_err(), "offset {pos}"); }
        }
        let mut image = gray();
        image.planes[0].data.pop();
        assert!(encode(&image, 100, false).is_err());
    }

    #[test]
    fn isolated_ac_after_two_zero_runs() {
        // The (4,4) basis function has 38 zero AC coefficients before it.
        let row = [1,-1,-1,1,1,-1,-1,1];
        let data = (0..64).map(|i| (128 + row[i/8]*row[i%8]) as u8).collect();
        let image = Image { width: 8, height: 8, planes: vec![Plane { h: 1, v: 1, data }] };
        for progressive in [false, true] {
            assert_eq!(decode(&encode(&image, 100, progressive).unwrap()).unwrap(), image);
        }
    }
}
