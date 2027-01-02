//! Baseline block reconstruction, ITU-T H.263 (01/2005), 5.4 and 6.2.

use super::{vlc, Bits};
use crate::{corrupt, R};
use std::sync::LazyLock;

// Invert the scan positions in Figure 14 to get raster indices.
const SCAN: [usize;64] = [
     0, 1, 8,16, 9, 2, 3,10, 17,24,32,25,18,11, 4, 5,
    12,19,26,33,40,48,41,34, 27,20,13, 6, 7,14,21,28,
    35,42,49,56,57,50,43,36, 29,22,15,23,30,37,44,51,
    58,59,52,45,38,31,39,46, 53,60,61,54,47,55,62,63,
];

fn reconstruct(level: i32, quant: i32) -> i64 {
    // Every coded level is nonzero. Even quantizers need the correction
    // before restoring the sign to keep the reconstructed magnitude odd.
    let magnitude = quant*(2*level.abs()+1) - i32::from(quant%2 == 0);
    i64::from((level.signum()*magnitude).clamp(-2048,2047))
}

pub(super) fn decode(b: &mut Bits, intra: bool, coded: bool, quant: usize) -> R<[i16;64]> {
    let mut coeff = [0;64];
    if intra {
        let dc = match b.read(8)? {
            0 | 128 => return Err(corrupt("invalid_bitstream", "forbidden H.263 INTRADC value")),
            255 => 128,
            value => value,
        };
        coeff[0] = 8 * dc as i64;
    }
    if !coded { return Ok([coeff[0] as i16 / 8;64]); }
    let mut pos = usize::from(intra);
    loop {
        let (last,run,level) = vlc::coef(b)?;
        pos += run;
        if pos >= 64 {
            return Err(corrupt("invalid_bitstream", "H.263 coefficient run exceeds block"));
        }
        coeff[SCAN[pos]] = reconstruct(level,quant as i32);
        if last { break; }
        pos += 1;
    }
    Ok(inverse(&coeff))
}

// The two separable passes use Q22 cosines. Even at the 12-bit input
// limits the sum is bounded by 64 * 2048 * 2^44 = 2^61. Round just once.
static BASIS: LazyLock<[[i64;8];8]> = LazyLock::new(|| {
    std::array::from_fn(|x| std::array::from_fn(|u| {
        let c = if u == 0 { std::f64::consts::FRAC_1_SQRT_2 }
                else { crate::math::cos_pi(((2*x+1)*u) as f64/16.0) };
        (c*4_194_304.0).round() as i64
    }))
});

fn rounded(value: i64) -> i16 {
    ((value + (1 << 45)) >> 46).clamp(-256,255) as i16
}

fn inverse(coeff: &[i64;64]) -> [i16;64] {
    let basis = &*BASIS;
    let dc = basis[0][0];
    if coeff[1..].iter().all(|&x| x == 0) {
        return [rounded(coeff[0]*dc*dc);64];
    }
    // Rows with no AC produce a constant. For other rows, positions
    // x and 7-x have identical even terms and opposite odd terms.
    let mut tmp = [[0;8];8];
    for (row,input) in tmp.iter_mut().zip(coeff.as_chunks::<8>().0) {
        let [a,b,c,d,e,f,g,h] = *input;
        let constant = a*dc;
        if input[1..].iter().all(|&x| x == 0) {
            row.fill(constant);
            continue;
        }
        for (x,w) in basis[..4].iter().enumerate() {
            let even = constant+c*w[2]+e*w[4]+g*w[6];
            let odd = b*w[1]+d*w[3]+f*w[5]+h*w[7];
            row[x] = even+odd;
            row[7-x] = even-odd;
        }
    }
    let mut out = [0;64];
    for (y,w) in basis[..4].iter().enumerate() {
        for x in 0..8 {
            let even = tmp[0][x]*dc + tmp[2][x]*w[2] + tmp[4][x]*w[4] + tmp[6][x]*w[6];
            let odd = tmp[1][x]*w[1] + tmp[3][x]*w[3] + tmp[5][x]*w[5] + tmp[7][x]*w[7];
            out[8*y+x] = rounded(even+odd);
            out[8*(7-y)+x] = rounded(even-odd);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intra_dc_and_empty_inter() {
        for code in [0,128] {
            assert!(decode(&mut Bits::new(&[code]),true,false,1).is_err());
        }
        for (code,value) in [(1,1),(255,128),(254,254)] {
            assert_eq!(decode(&mut Bits::new(&[code]),true,false,31).unwrap(),[value;64]);
        }
        assert_eq!(decode(&mut Bits::new(&[]),false,false,3).unwrap(),[0;64]);
    }

    #[test]
    fn dequantize_odd_even_and_clip() {
        assert_eq!(reconstruct(1,31),93);
        assert_eq!(reconstruct(-1,30),-89);
        assert_eq!(reconstruct(127,31),2047);
        assert_eq!(reconstruct(-127,31),-2048);
        assert_eq!(inverse(&[-2048;64])[0],-256);
        assert_eq!(inverse(&[2047;64])[0],255);
    }

    #[test]
    fn first_horizontal_and_vertical_ac() {
        // Table 16 events 58 and 61 with opposite signs. For horizontal
        // AC the reference is 128 + 93*cos((2*x+1)*pi/16)/(4*sqrt(2)).
        let h = decode(&mut Bits::new(&[255,0b0111_0000]),true,true,31).unwrap();
        let v = decode(&mut Bits::new(&[255,0b0011_1110]),true,true,30).unwrap();
        for i in 0..64 {
            assert_eq!(h[i],[144,142,137,131,125,119,114,112][i%8]);
            assert_eq!(v[i],[113,115,119,125,131,137,141,143][i/8]);
        }
    }

    #[test]
    fn last_scan_position_excludes_intra_dc() {
        // ESCAPE, LAST, RUN=63, LEVEL=1.
        let data = [0x07,0xfc,0x04];
        assert!(decode(&mut Bits::new(&data),false,true,1).is_ok());
        assert!(decode(&mut Bits::new(&[255,0x07,0xfc,0x04]),true,true,1).is_err());
    }
}
