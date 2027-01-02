//! 8-bit non-differential JPEG transforms (T.81, A.3.1–A.3.4).
//! Samples, coefficients and quantization tables are all in raster order.

// sqrt(2) cos(k pi/16), k = 1..7, rounded to 48 fractional bits.
// With this normalization the DC row is exactly one and the common
// divisor for the two passes is eight.
const A: i64 = 390417008158803;
const B: i64 = 367764780109584;
const C: i64 = 330979557805618;
const D: i64 = 1 << 48;
const E: i64 = 221153470113689;
const F: i64 = 152333159684549;
const G: i64 = 77658771358151;
const BASIS: [[i64; 8]; 8] = [
    [ D, D, D, D, D, D, D, D],
    [ A, C, E, G,-G,-E,-C,-A],
    [ B, F,-F,-B,-B,-F, F, B],
    [ C,-G,-A,-E, E, A, G,-C],
    [ D,-D,-D, D, D,-D,-D, D],
    [ E,-A, G, C,-C,-G, A,-E],
    [ F,-B, B,-F,-F, B,-B, F],
    [ G,-E, C,-A, A,-C, E,-G],
];

// The encoder supplies nonzero divisors. Quantize just once after the
// second pass, rounding exact halves away from zero.
fn quantize(value: i128, divisor: i128) -> i32 {
    let magnitude = ((value.abs() + divisor / 2) / divisor) as i32;
    if value < 0 { -magnitude } else { magnitude }
}

/// The progressive DC scan only needs the level-shifted sum.
pub(super) fn forward_dc(samples: &[u8; 64], quant: u16) -> i32 {
    let sum: i32 = samples.iter().map(|&s| i32::from(s) - 128).sum();
    quantize(i128::from(sum), i128::from(quant) * 8)
}

pub(super) fn forward(samples: &[u8; 64], quant: &[u16; 64]) -> [i32; 64] {
    // Eight products of a level-shifted sample and a basis value fit
    // in 59 bits. The second pass has 96 fractional bits.
    let mut rows = [[0i64; 8]; 8];
    for (y, row) in samples.as_chunks::<8>().0.iter().enumerate() {
        for (u, basis) in BASIS.iter().enumerate() {
            for x in 0..8 {
                rows[y][u] += (i64::from(row[x]) - 128) * basis[x];
            }
        }
    }
    let mut output = [0; 64];
    for (v, basis) in BASIS.iter().enumerate() {
        for (u, out) in output[v * 8..v * 8 + 8].iter_mut().enumerate() {
            let mut sum = 0i128;
            for y in 0..8 {
                sum += i128::from(rows[y][u]) * i128::from(basis[y]);
            }
            let index = v * 8 + u;
            *out = quantize(sum, i128::from(quant[index]) << 99);
        }
    }
    output
}

pub(super) fn inverse(coeff: &[i32; 64], quant: &[u16; 64]) -> [u8; 64] {
    // Dequantization fits in 47 magnitude bits even for an arbitrary
    // i32 coefficient. Keep 24 fractional bits between passes so that
    // the final sum is below 2^(47+24+48+6+2) in magnitude.
    let mut rows = [[0i128; 8]; 8];
    for (v, row) in rows.iter_mut().enumerate() {
        for (u, basis) in BASIS.iter().enumerate() {
            let i = v * 8 + u;
            let value = i128::from(coeff[i]) * i128::from(quant[i]);
            for x in 0..8 {
                row[x] += value * i128::from(basis[x]);
            }
        }
        for value in row {
            *value = (*value + (1 << 23)) >> 24;
        }
    }
    let mut samples = [0; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0i128;
            for v in 0..8 {
                sum += rows[v][x] * i128::from(BASIS[v][y]);
            }
            // Include the factor of eight and round the restored sample
            // to nearest, with half values going to the higher integer.
            let sample = ((sum + (1 << 74)) >> 75) + 128;
            samples[y * 8 + x] = sample.clamp(0, 255) as u8;
        }
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_and_ties() {
        for sample in 0..=255 {
            let coeff = forward(&[sample; 64], &[1; 64]);
            assert_eq!(coeff[0], 8 * (i32::from(sample) - 128));
            assert_eq!(&coeff[1..], &[0; 63]);
            assert_eq!(inverse(&coeff, &[1; 64]), [sample; 64]);
        }
        for (sample, dc, restored) in [(127, -1, 128), (129, 1, 129)] {
            let block = [sample; 64];
            assert_eq!(forward_dc(&block, 16), dc);
            let coeff = forward(&block, &[16; 64]);
            assert_eq!(coeff[0], dc);
            assert_eq!(inverse(&coeff, &[4; 64]), [restored; 64]);
        }
    }

    #[test]
    fn quantization_and_sample_orientation() {
        // Independent evaluation of both A.3.3 equations at 85 decimal
        // digits, with a different quantization step at adjacent positions.
        let samples = std::array::from_fn(|i| (i * 37 + i * i * 7 / 4) as u8);
        let quant = std::array::from_fn(|i| 1 + (i * 11 % 29) as u16);
        let coeff = [
            -106,1,0,2,1,-1,3,-4,
            6,-5,-5,-8,1,-4,-5,2,
            -28,-4,1,4,3,-3,-1,1,
            0,-2,-2,11,4,36,8,-4,
            -13,5,-7,10,-6,40,6,-3,
            9,-6,-1,5,-5,2,2,-3,
            -5,-3,-3,-10,5,-14,2,2,
            -8,-3,37,-4,-5,11,8,5,
        ];
        assert_eq!(forward(&samples, &quant), coeff);
        assert_eq!(forward_dc(&samples, quant[0]), coeff[0]);
        assert_eq!(inverse(&coeff, &quant), [
            0,38,79,137,177,234,19,84,
            149,217,30,107,178,17,94,180,
            17,111,208,51,159,9,140,237,
            106,223,100,229,92,239,133,16,
            166,45,209,120,19,174,92,0,
            180,104,31,222,146,97,32,222,
            186,125,79,34,2,206,193,168,
            133,116,95,93,72,66,51,57,
        ]);
    }

    #[test]
    fn extreme_coefficients_do_not_overflow() {
        for value in [i32::MIN, -32767, 32767, i32::MAX] {
            let endpoint = if value < 0 { 0 } else { 255 };
            let mut coeff = [0; 64];
            coeff[0] = value;
            assert_eq!(inverse(&coeff, &[65535; 64]), [endpoint; 64]);
            // Every tap for output sample (0,0) is positive.
            assert_eq!(inverse(&[value; 64], &[65535; 64])[0], endpoint);
        }
    }
}
