//! 8-bit non-differential JPEG transforms (T.81, A.3.1–A.3.4).
//! Samples, coefficients and quantization tables are all in raster order.

// sqrt(2) cos(k pi/16), k = 1..7, rounded to 48 fractional bits.
// With this normalization the DC row is exactly one and the common
// divisor for the two passes is eight.
const A: i64 = 390417008158803;
const B: i64 = 367764780109584;
const C: i64 = 330979557805618;
// k = 4 is exactly one. Use a left shift for this product.
const E: i64 = 221153470113689;
const F: i64 = 152333159684549;
const G: i64 = 77658771358151;
// First four taps of the odd frequency rows. The other four are
// their negatives in reverse order.
const ODD: [[i64; 4]; 4] = [
    [ A, C, E, G],
    [ C,-G,-A,-E],
    [ E,-A, G, C],
    [ G,-E, C,-A],
];

/// The progressive DC scan only needs the level-shifted sum. As with
/// the AC coefficients, the encoder supplies a nonzero quantizer.
pub(super) fn forward_dc(samples: &[u8; 64], quant: u16) -> i32 {
    let sum: i32 = samples.iter().map(|&s| i32::from(s) - 128).sum();
    let divisor = i32::from(quant) * 8;
    let magnitude = (sum.abs() + divisor / 2) / divisor;
    if sum < 0 { -magnitude } else { magnitude }
}

// Symmetric samples have equal weights at even frequencies and
// opposite weights at odd frequencies. Transform one pair at a time.
#[inline]
fn project(samples: [i64; 8]) -> [i128; 8] {
    let even: [i64; 4] = std::array::from_fn(|i| samples[i] + samples[7 - i]);
    let odd: [i64; 4] = std::array::from_fn(|i| samples[i] - samples[7 - i]);
    let dc = even[0] + even[3];
    let mid = even[1] + even[2];
    let p = i128::from(even[0] - even[3]);
    let q = i128::from(even[1] - even[2]);
    let mut result = [0; 8];
    result[0] = i128::from(dc + mid) << 48;
    result[4] = i128::from(dc - mid) << 48;
    result[2] = p * i128::from(B) + q * i128::from(F);
    result[6] = p * i128::from(F) - q * i128::from(B);
    for (i, basis) in ODD.iter().enumerate() {
        for (x, &value) in odd.iter().enumerate() {
            result[2 * i + 1] += i128::from(value) * i128::from(basis[x]);
        }
    }
    result
}

pub(super) fn forward(samples: &[u8; 64], quant: &[u16; 64]) -> [i32; 64] {
    // Eight products of a level-shifted sample and a basis value fit
    // in 59 magnitude bits, so eight first-pass sums still fit in
    // i64. The second pass has 96 fractional bits.
    let mut columns = [[0i64; 8]; 8];
    for (y, row) in samples.as_chunks::<8>().0.iter().enumerate() {
        let values = project(row.map(|s| i64::from(s) - 128));
        for u in 0..8 {
            columns[u][y] = values[u] as i64;
        }
    }
    let mut output = [0; 64];
    for (u, col) in columns.into_iter().enumerate() {
        for (v, value) in project(col).into_iter().enumerate() {
            // Divide by 8 and remove the 96 fractional bits except
            // the half bit. The remainder cannot affect rounding.
            let i = v * 8 + u;
            let twice = (value.abs() >> 98) as i32;
            let q = i32::from(quant[i]);
            let magnitude = (twice + q) / (2 * q);
            output[i] = if value < 0 { -magnitude } else { magnitude };
        }
    }
    output
}

#[inline]
fn expand(freq: [i128; 8]) -> [i128; 8] {
    let dc = (freq[0] + freq[4]) << 48;
    let mid = (freq[0] - freq[4]) << 48;
    let p = freq[2] * i128::from(B) + freq[6] * i128::from(F);
    let q = freq[2] * i128::from(F) - freq[6] * i128::from(B);
    let even = [dc + p, mid + q, mid - q, dc - p];
    let mut result = [0; 8];
    for x in 0..4 {
        let mut odd = 0;
        for (i, basis) in ODD.iter().enumerate() {
            odd += freq[2 * i + 1] * i128::from(basis[x]);
        }
        result[x] = even[x] + odd;
        result[7 - x] = even[x] - odd;
    }
    result
}

pub(super) fn inverse(coeff: &[i32; 64], quant: &[u16; 64]) -> [u8; 64] {
    if coeff[1..] == [0; 63] {
        let dc = i64::from(coeff[0]) * i64::from(quant[0]);
        return [(((dc + 4) >> 3) + 128).clamp(0, 255) as u8; 64];
    }
    // Dequantization fits in 47 magnitude bits even for an arbitrary
    // i32 coefficient. Keep 24 fractional bits between passes so that
    // the final sum is below 2^(47+24+48+6+2) in magnitude.
    let mut columns = [[0i128; 8]; 8];
    for (v, row) in coeff.as_chunks::<8>().0.iter().enumerate() {
        if row == &[0; 8] { continue; }
        let freq = std::array::from_fn(|u| i128::from(row[u]) * i128::from(quant[v * 8 + u]));
        let values = expand(freq);
        for x in 0..8 {
            columns[x][v] = (values[x] + (1 << 23)) >> 24;
        }
    }
    let mut samples = [0; 64];
    for (x, col) in columns.into_iter().enumerate() {
        for (y, sum) in expand(col).into_iter().enumerate() {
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
