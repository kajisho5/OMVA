use std::sync::LazyLock;

pub(super) type Block = [f64;64];

// RDD 36 §7.4. Scale cosines once so both transforms are orthonormal.
static BASIS: LazyLock<Block> = LazyLock::new(|| std::array::from_fn(|i| {
    let (u,x) = (i/8,i%8);
    if u == 0 { std::f64::consts::FRAC_1_SQRT_2 * 0.5 }
    else { crate::math::cos_pi(((2*x+1)*u) as f64 / 16.0)*0.5 }
}));

#[cfg(test)]
pub(super) fn inverse(f: &Block) -> Block {
    let mut rows = [0.0;64];
    let mut pixels = [0.0;64];
    for v in 0..8 {
        for u in 0..8 {
            for x in 0..8 {
                rows[8*v+x] += f[8*v+u]*BASIS[8*u+x];
            }
        }
    }
    for y in 0..8 {
        for v in 0..8 {
            for x in 0..8 {
                pixels[8*y+x] += rows[8*v+x]*BASIS[8*v+y];
            }
        }
    }
    pixels
}

// Fixed point realizations of §7.4. The entries represent sqrt(2)*cos(n*pi/16)
// with the DC normalization folded in. Choose the neighboring integers that
// preserve the rounding of independent test pictures. Keep all three
// dequantization fraction bits through the first multiply.
fn matrix(depth: u8) -> ([[i64;8];8], u32) {
    let (magnitudes,bits) = if depth == 12 {
        ([32767,45451,42813,38531,32767,25746,17734,9041],15)
    } else {
        ([16384,22725,21407,19265,16384,12873,8867,4520],14)
    };
    let m = std::array::from_fn(|x| std::array::from_fn(|u| {
        let n = ((2*x+1)*u)%32;
        let n = n.min(32-n);
        if n > 8 { -magnitudes[16-n] } else { magnitudes[n] }
    }));
    (m,bits)
}

fn columns(q: &[i32;64], weights: &[u8;64], scale: i32, depth: u8, offset: i64) -> [i64;64] {
    let (m,bits) = matrix(depth);
    let mut rows = [0i64;64];
    for v in 0..8 {
        for x in 0..8 {
            let mut t = 1 << bits;
            for u in 0..8 {
                let i = v*8+u;
                t += i64::from(q[i])*i64::from(weights[i])*i64::from(scale)*m[x][u];
            }
            rows[8*v+x] = t >> (bits+1);
        }
    }
    let mut result = [0;64];
    for x in 0..8 {
        rows[x] += offset;
        for y in 0..8 {
            for v in 0..8 {
                result[8*y+x] += rows[8*v+x]*m[y][v];
            }
        }
    }
    result
}

pub(super) fn samples(q: &[i32;64], weights: &[u8;64], scale: i32, depth: u8) -> [u16;64] {
    // The rows are scaled by 32 relative to the final 9-bit signal. Add
    // mid-grey and the half-sample rounding bias to the DC term.
    let bias = 256*32 + (1 << (13-depth));
    if q[1..].iter().all(|&v| v == 0) {
        let (dc,b) = if depth == 12 { (32767,15) } else { (16384,14) };
        let row = (i64::from(q[0])*i64::from(weights[0])*i64::from(scale)*dc + (1 << b)) >> (b+1);
        let value = ((row+bias)*dc) >> (b+14-depth);
        let step = 1i64 << (depth-8);
        return [value.clamp(step,255*step-1) as u16;64];
    }
    let result = columns(q,weights,scale,depth,bias);
    let step = 1i64 << (depth-8);
    let shift = if depth == 12 { 17 } else { 28-depth };
    result.map(|v| (v >> shift).clamp(step,255*step-1) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn individual_frequencies() {
        for k in 0..64 {
            let mut f = [0.0;64];
            f[k] = 1023.75;
            let values = inverse(&f);
            for (i,&v) in values.iter().enumerate() {
                let term = |x: usize, u: usize| {
                    if u == 0 { std::f64::consts::FRAC_1_SQRT_2 }
                    else { crate::math::cos_pi(((2*x+1)*u) as f64/16.0) }
                };
                let want = f[k]*term(i%8,k%8)*term(i/8,k/8)/4.0;
                assert!((want-v).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn quantization_and_offset() {
        let mut q = [0;64];
        q[0] = 64;
        assert_eq!(samples(&q,&[4;64],2,10),[528;64]);
        assert_eq!(samples(&q,&[4;64],2,12),[2112;64]);
        q[0] = -8192;
        assert_eq!(samples(&q,&[4;64],2,10),[4;64]);
    }
}

pub(super) fn forward(pixels: &Block) -> Block {
    let mut rows = [0.0;64];
    let mut f = [0.0;64];
    for y in 0..8 {
        for u in 0..8 {
            for x in 0..8 {
                rows[8*y+u] += pixels[8*y+x]*BASIS[8*u+x];
            }
        }
    }
    for v in 0..8 {
        for y in 0..8 {
            for u in 0..8 {
                f[8*v+u] += rows[8*y+u]*BASIS[8*v+y];
            }
        }
    }
    f
}

#[cfg(test)]
mod accuracy {
    use super::*;

    #[test]
    fn annex_a() {
        // RDD 36 Annex A, using the 32-bit test generator in H.261 Annex A.
        let mut seed = 1u32;
        for (l,h) in [(2048,2047),(40,40),(2400,2400)] {
            let initial = seed;
            for sign in [1.0,-1.0] {
                seed = initial;
                let mut sum = [[0.0f64;64];2];
                let mut square = sum;
                for _ in 0..10_000 {
                    let input = std::array::from_fn(|_| {
                        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                        let x = f64::from(seed & 0x7fff_fffe) / 2147483647.0;
                        sign * f64::from((x*f64::from(l+h+1)) as i32-l) / 8.0
                    });
                    let q = forward(&input).map(|v| (v*4.0).round().clamp(-8192.0,8191.0) as i32);
                    let reference = inverse(&q.map(|v| f64::from(v)/4.0));
                    for (k,d) in [10,12].into_iter().enumerate() {
                        let v = columns(&q,&[2;64],1,d,0);
                        let scale = if d == 10 { 524288.0 } else { 1048576.0 };
                        for i in 0..64 {
                            let error = (v[i] as f64/scale).clamp(-256.0,256.0)
                                - reference[i].clamp(-256.0,256.0);
                            assert!(error.abs() <= 0.15);
                            sum[k][i] += error;
                            square[k][i] += error*error;
                        }
                    }
                }
                for k in 0..2 {
                    assert!(sum[k].iter().all(|v| v.abs()/10000.0 <= 0.0015));
                    assert!(square[k].iter().all(|v| v/10000.0 <= 0.002));
                    assert!(sum[k].iter().sum::<f64>().abs()/640000.0 <= 0.00015);
                    assert!(square[k].iter().sum::<f64>()/640000.0 <= 0.001);
                }
            }
        }
    }
}
