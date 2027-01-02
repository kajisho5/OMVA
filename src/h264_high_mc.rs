//! H.264 §§8.4.2.2–3. The absolute six-tap coefficient sum is 52,
//! so even a centre sample at 14 bits needs at most 52² * 16383
//! before the rounding offset. Keep both passes in signed 32 bits.

/// A square block of samples, row by row.
pub type Block<const W: usize> = [[u16; W]; W];

/// The rows of a plane of samples from `first_row` on, as far as they are needed.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub samples: &'a [u16],
    pub first_row: usize,
    pub width: usize,
    pub height: usize,
}

/// The N x N samples from (x, y) on. Outside the plane its nearest sample
/// counts.
#[inline(always)]
fn window<T: Copy + Default + From<u16>, const N: usize>(plane: Plane, x: i32, y: i32) -> [[T; N]; N] {
    let mut out = [[T::default(); N]; N];
    let (w, h) = (plane.width, plane.height);
    if x >= 0 && y >= 0 && x as usize + N <= w && y as usize + N <= h {
        let mut start = (y as usize - plane.first_row) * w + x as usize;
        for out in &mut out {
            let row = &plane.samples[start..start + N];
            for i in 0..N {
                out[i] = row[i].into();
            }
            start += w;
        }
    } else {
        let nearest = |v: i32, size: usize| v.clamp(0, size as i32 - 1) as usize;
        for (j, out) in out.iter_mut().enumerate() {
            let start = (nearest(y + j as i32, h) - plane.first_row) * w;
            let row = &plane.samples[start..start + w];
            for (i, out) in out.iter_mut().enumerate() {
                *out = row[nearest(x + i as i32, w)].into();
            }
        }
    }
    out
}

/// The sums of the outer, the middle and the inner two of six values. The
/// 6-tap filter (1, -5, 20, 20, -5, 1) needs no more than these.
#[inline(always)]
fn pairs([a, b, c, d, e, f]: [i32; 6]) -> [i32; 3] {
    [a + f, b + e, c + d]
}

#[inline(always)]
fn tap6([outer, middle, inner]: [i32; 3]) -> i32 {
    outer - 5 * middle + 20 * inner
}

fn half(v: i32, max: i32) -> u16 {
    ((v + 16) >> 5).clamp(0, max) as u16
}

fn centre(v: [i32; 3], max: i32) -> u16 {
    ((tap6(v) + 512) >> 10).clamp(0, max) as u16
}

fn average(a: u16, b: u16) -> u16 {
    (a + b + 1) >> 1
}

fn averages<const W: usize>(a: &Block<W>, b: &Block<W>) -> Block<W> {
    let mut out = [[0; W]; W];
    for ((out, &a), &b) in out.as_flattened_mut().iter_mut().zip(a.as_flattened()).zip(b.as_flattened()) {
        *out = average(a, b);
    }
    out
}

/// The half samples of 6-tap sums, given in rows of W.
fn halves<const W: usize>(sums: &[[i32; W]], max: i32) -> Block<W> {
    let mut out = [[0; W]; W];
    for (out, &sum) in out.as_flattened_mut().iter_mut().zip(sums.as_flattened()) {
        *out = half(sum, max);
    }
    out
}

/// 6-tap sums along a row, for W positions.
fn across<const W: usize, const N: usize>(row: &[i32; N]) -> [i32; W] {
    let mut out = [0; W];
    for i in 0..W {
        out[i] = tap6(pairs([row[i], row[i + 1], row[i + 2], row[i + 3], row[i + 4], row[i + 5]]));
    }
    out
}

/// The six values around position i of a block, one above the other: `s` holds
/// them in rows of W, those of the first position in the first six rows.
#[inline(always)]
fn column<const W: usize>(s: &[i32], i: usize) -> [i32; 6] {
    [s[i], s[i + W], s[i + 2 * W], s[i + 3 * W], s[i + 4 * W], s[i + 5 * W]]
}

/// The half samples between the rows of `s`.
fn down<const W: usize, const N: usize>(s: &[[i32; W]; N], max: i32) -> Block<W> {
    let s = s.as_flattened();
    let mut out = [[0; W]; W];
    for (i, out) in out.as_flattened_mut().iter_mut().enumerate() {
        *out = half(tap6(pairs(column::<W>(s, i))), max);
    }
    out
}

/// The centre samples between the rows of 6-tap sums `s`.
fn centres<const W: usize, const N: usize>(s: &[[i32; W]; N], max: i32) -> Block<W> {
    let s = s.as_flattened();
    let mut out = [[0; W]; W];
    for (i, out) in out.as_flattened_mut().iter_mut().enumerate() {
        *out = centre(pairs(column::<W>(s, i)), max);
    }
    out
}

/// The first row of samples that `luma` reads for a block at row y. It reads
/// up to W + 5 rows.
pub fn first_luma_row(y: i32, mv: [i16; 2], height: usize) -> usize {
    (y + (mv[1] >> 2) as i32 - 2).clamp(0, height as i32 - 1) as usize
}

/// The first row of samples that `chroma` reads for a block at row y. It reads
/// up to W + 1 rows.
pub fn first_chroma_row(y: i32, mv: [i32; 2], height: usize) -> usize {
    (y + (mv[1] >> 3)).clamp(0, height as i32 - 1) as usize
}

/// The luma samples of a block at (x, y) displaced by `mv`, in quarters of a
/// sample (8.4.2.2.1). N is W + 5.
pub fn luma<const W: usize, const N: usize>(plane: Plane, x: i32, y: i32, mv: [i16; 2], max: i32) -> Block<W> {
    const { assert!(N == W + 5) };
    let (xf, yf) = ((mv[0] & 3) as usize, (mv[1] & 3) as usize);
    let (x, y) = (x + (mv[0] >> 2) as i32, y + (mv[1] >> 2) as i32);
    // At a quarter position the nearer neighbour counts: the first (0) or the
    // second (1).
    let (right, below) = (xf / 2, yf / 2);
    let integer = || window(plane, x + right as i32, y + below as i32);
    if xf == 0 && yf == 0 {
        return integer();
    }
    // The integer samples of the block begin at column 2 and row 2.
    let s: [[i32; N]; N] = window(plane, x - 2, y - 2);
    // Half samples between two columns: b, or s in the row below.
    let horizontal = || {
        let mut sums = [[0; W]; W];
        for (j, sums) in sums.iter_mut().enumerate() {
            *sums = across(&s[j + 2 + below]);
        }
        halves(&sums, max)
    };
    // Half samples between two rows: h, or m in the column to the right.
    let vertical = || {
        let mut columns = [[0; W]; N];
        for (columns, row) in columns.iter_mut().zip(&s) {
            columns.copy_from_slice(&row[2 + right..][..W]);
        }
        down(&columns, max)
    };
    match (xf, yf) {
        (2, 0) => horizontal(),
        (_, 0) => averages(&horizontal(), &integer()),
        (0, 2) => vertical(),
        (0, _) => averages(&vertical(), &integer()),
        // j in the centre, alone or with the nearest half sample.
        (2, _) | (_, 2) => {
            let mut sums = [[0; W]; N];
            for (sums, row) in sums.iter_mut().zip(&s) {
                *sums = across(row);
            }
            let middle = centres(&sums, max);
            match (xf, yf) {
                (2, 2) => middle,
                (2, _) => averages(&middle, &halves(&sums[2 + below..], max)),
                _ => averages(&middle, &vertical()),
            }
        }
        _ => averages(&horizontal(), &vertical()),
    }
}


/// Coordinates in eighths. For 4:2:2 the caller doubles the vertical
/// displacement before separating integer and fractional parts.
pub fn chroma<const W: usize, const N: usize>(plane: Plane, x: i32, y: i32, mv: [i32; 2]) -> Block<W> {
    const { assert!(N == W + 1) };
    let (xf, yf) = (mv[0] & 7, mv[1] & 7);
    let (x, y) = (x + (mv[0] >> 3), y + (mv[1] >> 3));
    if xf == 0 && yf == 0 {
        return window(plane, x, y);
    }
    let s: [[i32; N]; N] = window(plane, x, y);
    std::array::from_fn(|j| std::array::from_fn(|i| {
        let top = (8 - xf) * s[j][i] + xf * s[j][i + 1];
        let bottom = (8 - xf) * s[j + 1][i] + xf * s[j + 1][i + 1];
        (((8 - yf) * top + yf * bottom + 32) >> 6) as u16
    }))
}

/// (logWD, w0, o0, w1, o1), with offsets scaled to component precision.
pub type Weights = (u32, i32, i32, i32, i32);

pub fn weigh<const W: usize>(block: &mut Block<W>, log_wd: u32, w: i32, o: i32, max: i32) {
    let round = (1 << log_wd) >> 1;
    for p in block.as_flattened_mut() {
        *p = (((i32::from(*p) * w + round) >> log_wd) + o).clamp(0, max) as u16;
    }
}

pub fn combine<const W: usize>(a: &Block<W>, b: &Block<W>, weights: Option<Weights>, max: i32) -> Block<W> {
    let Some((log_wd, w0, o0, w1, o1)) = weights else {
        return averages(a, b);
    };
    let offset = (o0 + o1 + 1) >> 1;
    let mut out = [[0; W]; W];
    for ((out, &a), &b) in out.as_flattened_mut().iter_mut().zip(a.as_flattened()).zip(b.as_flattened()) {
        let sum = i32::from(a) * w0 + i32::from(b) * w1 + (1 << log_wd);
        *out = ((sum >> (log_wd + 1)) + offset).clamp(0, max) as u16;
    }
    out
}

/// Writes a block to (x, y) of a plane that is `width` samples wide.
pub fn store<const W: usize>(samples: &mut [u16], width: usize, x: usize, y: usize, block: &Block<W>) {
    let mut start = y * width + x;
    for row in block {
        samples[start..start + W].copy_from_slice(row);
        start += width;
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_on_a_fourteen_bit_ramp() {
        // A linear ramp with slopes divisible by eight gives exact
        // quarter- and eighth-sample values, including both centre passes.
        let samples: [u16; 256] = std::array::from_fn(|i| (9000 + 56 * (i % 16) + 192 * (i / 16)) as u16);
        let plane = Plane { samples: &samples, first_row: 0, width: 16, height: 16 };
        for dx in -4..4 {
            for dy in -4..4 {
                let full = luma::<8, 13>(plane, 4, 4, [dx, dy], 16383);
                let sub = chroma::<8, 9>(plane, 4, 4, [i32::from(dx), i32::from(dy)]);
                for j in 0..8 {
                    for i in 0..8 {
                        let v = samples[16 * (j + 4) + i + 4] as i16;
                        assert_eq!(full[j][i], (v + 14 * dx + 48 * dy) as u16);
                        assert_eq!(sub[j][i], (v + 7 * dx + 24 * dy) as u16);
                    }
                }
            }
        }
    }

    #[test]
    fn centres_clip_after_the_second_pass() {
        for shift in 0..=6 {
            let peak = (256 << shift) - 1;
            let mut samples: [u16; 36] = std::array::from_fn(|i| {
                let negative = |j| j == 1 || j == 4;
                if negative(i / 6) == negative(i % 6) { peak as u16 } else { 0 }
            });
            for expected in [peak as u16, 0] {
                let plane = Plane { samples: &samples, first_row: 0, width: 6, height: 6 };
                assert_eq!(luma::<4, 9>(plane, 2, 2, [2, 2], peak)[0][0], expected);
                samples = samples.map(|v| peak as u16 - v);
            }
        }
    }
}
