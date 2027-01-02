//! Scaling and inverse transforms (§8.6).
use super::*;

// Equations 8-316 and 8-319 to 8-321. Rows index frequencies.
const DST: [[i32; 4]; 4] = [[29,55,74,84], [74,74,0,-74], [84,-29,-74,55], [55,-84,74,-29]];
const DCT: [[i32; 32]; 32] = [
    [64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64],
    [90, 90, 88, 85, 82, 78, 73, 67, 61, 54, 46, 38, 31, 22, 13, 4, -4, -13, -22, -31, -38, -46, -54, -61, -67, -73, -78, -82, -85, -88, -90, -90],
    [90, 87, 80, 70, 57, 43, 25, 9, -9, -25, -43, -57, -70, -80, -87, -90, -90, -87, -80, -70, -57, -43, -25, -9, 9, 25, 43, 57, 70, 80, 87, 90],
    [90, 82, 67, 46, 22, -4, -31, -54, -73, -85, -90, -88, -78, -61, -38, -13, 13, 38, 61, 78, 88, 90, 85, 73, 54, 31, 4, -22, -46, -67, -82, -90],
    [89, 75, 50, 18, -18, -50, -75, -89, -89, -75, -50, -18, 18, 50, 75, 89, 89, 75, 50, 18, -18, -50, -75, -89, -89, -75, -50, -18, 18, 50, 75, 89],
    [88, 67, 31, -13, -54, -82, -90, -78, -46, -4, 38, 73, 90, 85, 61, 22, -22, -61, -85, -90, -73, -38, 4, 46, 78, 90, 82, 54, 13, -31, -67, -88],
    [87, 57, 9, -43, -80, -90, -70, -25, 25, 70, 90, 80, 43, -9, -57, -87, -87, -57, -9, 43, 80, 90, 70, 25, -25, -70, -90, -80, -43, 9, 57, 87],
    [85, 46, -13, -67, -90, -73, -22, 38, 82, 88, 54, -4, -61, -90, -78, -31, 31, 78, 90, 61, 4, -54, -88, -82, -38, 22, 73, 90, 67, 13, -46, -85],
    [83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83],
    [82, 22, -54, -90, -61, 13, 78, 85, 31, -46, -90, -67, 4, 73, 88, 38, -38, -88, -73, -4, 67, 90, 46, -31, -85, -78, -13, 61, 90, 54, -22, -82],
    [80, 9, -70, -87, -25, 57, 90, 43, -43, -90, -57, 25, 87, 70, -9, -80, -80, -9, 70, 87, 25, -57, -90, -43, 43, 90, 57, -25, -87, -70, 9, 80],
    [78, -4, -82, -73, 13, 85, 67, -22, -88, -61, 31, 90, 54, -38, -90, -46, 46, 90, 38, -54, -90, -31, 61, 88, 22, -67, -85, -13, 73, 82, 4, -78],
    [75, -18, -89, -50, 50, 89, 18, -75, -75, 18, 89, 50, -50, -89, -18, 75, 75, -18, -89, -50, 50, 89, 18, -75, -75, 18, 89, 50, -50, -89, -18, 75],
    [73, -31, -90, -22, 78, 67, -38, -90, -13, 82, 61, -46, -88, -4, 85, 54, -54, -85, 4, 88, 46, -61, -82, 13, 90, 38, -67, -78, 22, 90, 31, -73],
    [70, -43, -87, 9, 90, 25, -80, -57, 57, 80, -25, -90, -9, 87, 43, -70, -70, 43, 87, -9, -90, -25, 80, 57, -57, -80, 25, 90, 9, -87, -43, 70],
    [67, -54, -78, 38, 85, -22, -90, 4, 90, 13, -88, -31, 82, 46, -73, -61, 61, 73, -46, -82, 31, 88, -13, -90, -4, 90, 22, -85, -38, 78, 54, -67],
    [64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64],
    [61, -73, -46, 82, 31, -88, -13, 90, -4, -90, 22, 85, -38, -78, 54, 67, -67, -54, 78, 38, -85, -22, 90, 4, -90, 13, 88, -31, -82, 46, 73, -61],
    [57, -80, -25, 90, -9, -87, 43, 70, -70, -43, 87, 9, -90, 25, 80, -57, -57, 80, 25, -90, 9, 87, -43, -70, 70, 43, -87, -9, 90, -25, -80, 57],
    [54, -85, -4, 88, -46, -61, 82, 13, -90, 38, 67, -78, -22, 90, -31, -73, 73, 31, -90, 22, 78, -67, -38, 90, -13, -82, 61, 46, -88, 4, 85, -54],
    [50, -89, 18, 75, -75, -18, 89, -50, -50, 89, -18, -75, 75, 18, -89, 50, 50, -89, 18, 75, -75, -18, 89, -50, -50, 89, -18, -75, 75, 18, -89, 50],
    [46, -90, 38, 54, -90, 31, 61, -88, 22, 67, -85, 13, 73, -82, 4, 78, -78, -4, 82, -73, -13, 85, -67, -22, 88, -61, -31, 90, -54, -38, 90, -46],
    [43, -90, 57, 25, -87, 70, 9, -80, 80, -9, -70, 87, -25, -57, 90, -43, -43, 90, -57, -25, 87, -70, -9, 80, -80, 9, 70, -87, 25, 57, -90, 43],
    [38, -88, 73, -4, -67, 90, -46, -31, 85, -78, 13, 61, -90, 54, 22, -82, 82, -22, -54, 90, -61, -13, 78, -85, 31, 46, -90, 67, 4, -73, 88, -38],
    [36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36],
    [31, -78, 90, -61, 4, 54, -88, 82, -38, -22, 73, -90, 67, -13, -46, 85, -85, 46, 13, -67, 90, -73, 22, 38, -82, 88, -54, -4, 61, -90, 78, -31],
    [25, -70, 90, -80, 43, 9, -57, 87, -87, 57, -9, -43, 80, -90, 70, -25, -25, 70, -90, 80, -43, -9, 57, -87, 87, -57, 9, 43, -80, 90, -70, 25],
    [22, -61, 85, -90, 73, -38, -4, 46, -78, 90, -82, 54, -13, -31, 67, -88, 88, -67, 31, 13, -54, 82, -90, 78, -46, 4, 38, -73, 90, -85, 61, -22],
    [18, -50, 75, -89, 89, -75, 50, -18, -18, 50, -75, 89, -89, 75, -50, 18, 18, -50, 75, -89, 89, -75, 50, -18, -18, 50, -75, 89, -89, 75, -50, 18],
    [13, -38, 61, -78, 88, -90, 85, -73, 54, -31, 4, 22, -46, 67, -82, 90, -90, 82, -67, 46, -22, -4, 31, -54, 73, -85, 90, -88, 78, -61, 38, -13],
    [9, -25, 43, -57, 70, -80, 87, -90, 90, -87, 80, -70, 57, -43, 25, -9, -9, 25, -43, 57, -70, 80, -87, 90, -90, 87, -80, 70, -57, 43, -25, 9],
    [4, -13, 22, -31, 38, -46, 54, -61, 67, -73, 78, -82, 85, -88, 90, -90, 90, -90, 88, -85, 82, -78, 73, -67, 61, -54, 46, -38, 31, -22, 13, -4],
];

// Table 7-6 in diagonal scan order.
const DEFAULT: [[u8; 64]; 2] = [
    [
        16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18,
        17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24, 22, 22, 24,
        24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31,
        29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
    ],
    [
        16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18,
        18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24, 24, 24, 24,
        24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28,
        28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
    ],
];

// Residual coding repeatedly asks for the same scans (1, 2, 4 or 8 per side).
pub fn scan(n: usize, mode: u8) -> &'static [usize] {
    use std::sync::OnceLock;
    static ORDERS: [[OnceLock<Vec<usize>>; 3]; 4] = [const { [const { OnceLock::new() }; 3] }; 4];
    ORDERS[n.ilog2() as usize][mode as usize].get_or_init(|| make_scan(n, mode))
}

fn make_scan(n: usize, mode: u8) -> Vec<usize> {
    match mode {
        1 => (0..n * n).collect(),
        2 => (0..n * n).map(|i| i % n * n + i / n).collect(),
        _ => {
            let mut result = Vec::with_capacity(n * n);
            for diagonal in 0..2 * n - 1 {
                for x in diagonal.saturating_sub(n - 1)..=diagonal.min(n - 1) {
                    result.push((diagonal - x) * n + x);
                }
            }
            result
        }
    }
}

pub struct Scaling {
    values: [[[u8; 64]; 6]; 4],
    dc: [[u8; 6]; 4],
}

impl Scaling {
    pub fn read(b: &mut Bits, present: bool) -> R<Self> {
        let mut result = Self { values: [[[16; 64]; 6]; 4], dc: [[16; 6]; 4] };
        for size in 0..4 {
            let step = if size == 3 { 3 } else { 1 };
            let order = scan(if size == 0 { 4 } else { 8 }, 0);
            for m in (0..6).step_by(step) {
                if present && b.flag()? {
                    let mut next = 8;
                    if size >= 2 {
                        next += b.se(-7, 247)?;
                        result.dc[size][m] = next as u8;
                    }
                    for &at in order {
                        next = (next + b.se(-128, 127)?) & 255;
                        require(next != 0, "zero scaling factor")?;
                        result.values[size][m][at] = next as u8;
                    }
                } else {
                    let back = if present { b.ue((m / step) as u32)? as usize * step } else { 0 };
                    if back != 0 {
                        result.values[size][m] = result.values[size][m - back];
                        result.dc[size][m] = result.dc[size][m - back];
                    } else if size != 0 {
                        for (&at, value) in order.iter().zip(DEFAULT[m / 3]) {
                            result.values[size][m][at] = value;
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    fn factor(&self, n: usize, matrix: usize, i: usize) -> i64 {
        let size = if n == 32 && matrix % 3 != 0 { 2 } else { n.ilog2() as usize - 2 };
        if size >= 2 && i == 0 { return self.dc[size][matrix] as i64; }
        let scale = (n / 8).max(1);
        let at = (i / n / scale) * n.min(8) + i % n / scale;
        self.values[size][matrix][at] as i64
    }
}

fn pass(input: &[i32], n: usize, sine: bool, shift: u32, clip: i64) -> Vec<i32> {
    // Write transposed rows so the next pass also reads columns.
    let mut out = vec![0; n * n];
    for (x, dest) in out.chunks_exact_mut(n).enumerate() {
        let round = 1 << (shift - 1);
        let scale = |v: i64| ((v + round) >> shift).clamp(-clip, clip-1) as i32;
        if sine {
            let mut sum = [0i64; 4];
            for (k, row) in DST.iter().enumerate() {
                let v = input[k*n + x] as i64;
                for (acc, &factor) in sum.iter_mut().zip(row) { *acc += v * factor as i64; }
            }
            for (d, value) in dest.iter_mut().zip(sum) { *d = scale(value); }
            continue;
        }
        // Even frequencies have equal factors at mirrored positions. Odd ones
        // have opposite factors. Round only after combining the two sums.
        let dc = 64 * input[x] as i64;
        let mut even = [dc; 16];
        let mut odd = [0i64; 16];
        let mut ac = false;
        for k in 1..n {
            let v = input[k*n+x] as i64;
            if v == 0 { continue; }
            ac = true;
            let target = if k & 1 == 0 { &mut even } else { &mut odd };
            for (acc, &factor) in target.iter_mut().zip(&DCT[k*32/n][..n/2]) {
                *acc += v * factor as i64;
            }
        }
        if !ac { dest.fill(scale(dc)); continue; }
        for y in 0..n/2 {
            dest[y] = scale(even[y]+odd[y]);
            dest[n-1-y] = scale(even[y]-odd[y]);
        }
    }
    out
}

pub fn inverse(mut data: Vec<i32>, n: usize, matrix: usize, depth: u32, qp: u32,
               list: Option<&Scaling>, skip: bool, rotate: bool, extended: bool) -> Vec<i32> {
    let range = if extended { 15.max(depth + 6) } else { 15 };
    let limit = 1i64 << range;
    let shift = depth + n.ilog2() + 10 - range;
    let scale = [40i64, 45, 51, 57, 64, 72][(qp % 6) as usize] << (qp / 6);
    let last = (20 - depth).max(if extended { 11 } else { 0 });
    for (i, x) in data.iter_mut().enumerate() {
        if *x == 0 { continue; }
        let m = if skip && n > 4 { 16 } else { list.map_or(16, |l| l.factor(n, matrix, i)) };
        let d = ((*x as i64 * scale * m + (1 << (shift - 1))) >> shift).clamp(-limit, limit - 1);
        *x = if skip { (((d << (5 + n.ilog2())) + (1 << (last - 1))) >> last) as i32 } else { d as i32 };
    }
    if skip {
        // Equation 8-298 rotates scaled coefficients, preserving each matrix weight.
        if rotate { data.reverse(); }
        return data;
    }
    let sine = n == 4 && matrix == 0;
    let tmp = pass(&data, n, sine, 7, limit);
    pass(&tmp, n, sine, last, 1 << 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_rotation_follows_scaling() {
        let mut list = Scaling { values: [[[16; 64]; 6]; 4], dc: [[16; 6]; 4] };
        list.values[0][0][0] = 8;
        let mut basis = vec![0; 16];
        basis[0] = 128;
        let result = inverse(basis,4,0,8,0,Some(&list),true,true,false);
        assert_eq!(result[15], 40);
        assert_eq!(result[..15], [0; 15]);
    }

    #[test]
    fn every_frequency_against_the_standard_matrices() {
        for (n, sine) in [(4, true), (4, false), (8, false), (16, false), (32, false)] {
            let mut basis = vec![0; n * n];
            for k in 0..n { basis[k * n + k] = 128; }
            let result = pass(&basis, n, sine, 7, 32768);
            for k in 0..n {
                let row = &result[k * n..][..n];
                if sine {
                    assert_eq!(row, DST[k]);
                } else {
                    assert_eq!(row, &DCT[k * 32 / n][..n]);
                    assert_eq!(row.iter().sum::<i32>(), if k == 0 { 64 * n as i32 } else { 0 });
                    for i in 0..n {
                        assert_eq!(row[i], if k % 2 == 0 { row[n-1-i] } else { -row[n-1-i] });
                    }
                }
            }
        }
    }
}

#[test]
fn mixed_frequencies_round_after_summing_both_halves() {
    // §8.6. Exercise the DC shortcut and both signs of the odd
    // frequencies, including clipping in a non-sparse column.
    for n in [4,8,16,32] {
        let mut input = vec![0;n*n];
        for (i,v) in input.iter_mut().enumerate() {
            *v = if i%n==0 { i32::from(i==0) }
                else { ((i*4973+17)%65536) as i32 - 32768 };
        }
        for shift in [7,10,12] {
            let output = pass(&input,n,false,shift,32768);
            for x in 0..n {
                for y in 0..n {
                    let sum:i64 = (0..n).map(|k|
                        i64::from(input[k*n+x])*i64::from(DCT[k*32/n][y])).sum();
                    let rounded = (sum+(1<<(shift-1)))>>shift;
                    assert_eq!(output[x*n+y],rounded.clamp(-32768,32767) as i32);
                }
            }
        }
    }
}
