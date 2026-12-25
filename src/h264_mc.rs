// h264_mc.rs — the samples of inter prediction for the H.264 decoder:
// interpolation between the samples of a reference picture (8.4.2.2) and the
// weights of one or two references (8.4.2.3).
//
// The functions work on square blocks of constant size and compute with
// operations that wrap, because checks inside the loops would keep the compiler
// from using vector instructions. `mod proofs` shows for each sample that the
// result is the one the standard defines in exact arithmetic.

/// A square block of samples, row by row.
pub type Block<const W: usize> = [[u8; W]; W];

/// The rows of a plane of samples from `first_row` on, as far as they are needed.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub samples: &'a [u8],
    pub first_row: usize,
    pub width: usize,
    pub height: usize,
}

/// The N x N samples from (x, y) on. Outside the plane its nearest sample
/// counts.
#[inline(always)]
fn window<T: Copy + Default + From<u8>, const N: usize>(plane: Plane, x: i32, y: i32) -> [[T; N]; N] {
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
fn pairs([a, b, c, d, e, f]: [i16; 6]) -> [i16; 3] {
    [a.wrapping_add(f), b.wrapping_add(e), c.wrapping_add(d)]
}

/// Sum of the 6-tap filter for the pairs of six samples. It lies in
/// -2550..=10710.
#[inline(always)]
fn tap6([outer, middle, inner]: [i16; 3]) -> i16 {
    inner.wrapping_mul(4).wrapping_sub(middle).wrapping_mul(5).wrapping_add(outer)
}

/// The half sample of a 6-tap sum: Clip1((v + 16) >> 5).
#[inline(always)]
fn half(v: i16) -> u8 {
    (v.wrapping_add(16) >> 5).max(0).min(255) as u8
}

/// The sample in the centre: Clip1((v + 512) >> 10), where v is the 6-tap sum
/// for the pairs of six 6-tap sums. v itself needs 20 bits. As it is
/// a - 5b + 20c, v >> 4 is (((a - b) >> 2) - b + c >> 2) + c. In there only the
/// sum with the first c can leave 16 bits. Where it does, the result is 0 or
/// 255 with its nearest value too.
#[inline(always)]
fn centre([a, b, c]: [i16; 3]) -> u8 {
    let sum = (a.wrapping_sub(b) >> 2).wrapping_sub(b).saturating_add(c);
    ((sum >> 2).wrapping_add(c).wrapping_add(32) >> 6).max(0).min(255) as u8
}

/// Rounded average of two samples: (a + b + 1) >> 1.
#[inline(always)]
fn average(a: u8, b: u8) -> u8 {
    ((a as u16).wrapping_add(b as u16).wrapping_add(1) >> 1) as u8
}

// The loops below run over all samples of a block, row after row: that is what
// the compiler turns into vector instructions best. They are written out,
// because it leaves larger closures as calls for each sample.

fn averages<const W: usize>(a: &Block<W>, b: &Block<W>) -> Block<W> {
    let mut out = [[0; W]; W];
    for ((out, &a), &b) in out.as_flattened_mut().iter_mut().zip(a.as_flattened()).zip(b.as_flattened()) {
        *out = average(a, b);
    }
    out
}

/// The half samples of 6-tap sums, given in rows of W.
fn halves<const W: usize>(sums: &[[i16; W]]) -> Block<W> {
    let mut out = [[0; W]; W];
    for (out, &sum) in out.as_flattened_mut().iter_mut().zip(sums.as_flattened()) {
        *out = half(sum);
    }
    out
}

/// 6-tap sums along a row, for W positions.
fn across<const W: usize, const N: usize>(row: &[i16; N]) -> [i16; W] {
    let mut out = [0; W];
    for i in 0..W {
        out[i] = tap6(pairs([row[i], row[i + 1], row[i + 2], row[i + 3], row[i + 4], row[i + 5]]));
    }
    out
}

/// The six values around position i of a block, one above the other: `s` holds
/// them in rows of W, those of the first position in the first six rows.
#[inline(always)]
fn column<const W: usize>(s: &[i16], i: usize) -> [i16; 6] {
    [s[i], s[i + W], s[i + 2 * W], s[i + 3 * W], s[i + 4 * W], s[i + 5 * W]]
}

/// The half samples between the rows of `s`.
fn down<const W: usize, const N: usize>(s: &[[i16; W]; N]) -> Block<W> {
    let s = s.as_flattened();
    let mut out = [[0; W]; W];
    for (i, out) in out.as_flattened_mut().iter_mut().enumerate() {
        *out = half(tap6(pairs(column::<W>(s, i))));
    }
    out
}

/// The centre samples between the rows of 6-tap sums `s`.
fn centres<const W: usize, const N: usize>(s: &[[i16; W]; N]) -> Block<W> {
    let s = s.as_flattened();
    let mut out = [[0; W]; W];
    for (i, out) in out.as_flattened_mut().iter_mut().enumerate() {
        *out = centre(pairs(column::<W>(s, i)));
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
pub fn first_chroma_row(y: i32, mv: [i16; 2], height: usize) -> usize {
    (y + (mv[1] >> 3) as i32).clamp(0, height as i32 - 1) as usize
}

/// The luma samples of a block at (x, y) displaced by `mv`, in quarters of a
/// sample (8.4.2.2.1). N is W + 5.
pub fn luma<const W: usize, const N: usize>(plane: Plane, x: i32, y: i32, mv: [i16; 2]) -> Block<W> {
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
    let s: [[i16; N]; N] = window(plane, x - 2, y - 2);
    // Half samples between two columns: b, or s in the row below.
    let horizontal = || {
        let mut sums = [[0; W]; W];
        for (j, sums) in sums.iter_mut().enumerate() {
            *sums = across(&s[j + 2 + below]);
        }
        halves(&sums)
    };
    // Half samples between two rows: h, or m in the column to the right.
    let vertical = || {
        let mut columns = [[0; W]; N];
        for (columns, row) in columns.iter_mut().zip(&s) {
            columns.copy_from_slice(&row[2 + right..][..W]);
        }
        down(&columns)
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
            let middle = centres(&sums);
            match (xf, yf) {
                (2, 2) => middle,
                (2, _) => averages(&middle, &halves(&sums[2 + below..])),
                _ => averages(&middle, &vertical()),
            }
        }
        _ => averages(&horizontal(), &vertical()),
    }
}

/// The weights of four samples for a position `xf` and `yf` eighths behind the
/// first of them. They add up to 64.
fn shares(xf: u16, yf: u16) -> [u16; 4] {
    [(8 - xf) * (8 - yf), xf * (8 - yf), (8 - xf) * yf, xf * yf]
}

/// Interpolation between four samples with their weights.
#[inline(always)]
fn between(samples: [u8; 4], weights: [u16; 4]) -> u8 {
    let [a, b, c, d] = samples.map(u16::from);
    let upper = a.wrapping_mul(weights[0]).wrapping_add(b.wrapping_mul(weights[1]));
    let lower = c.wrapping_mul(weights[2]).wrapping_add(d.wrapping_mul(weights[3]));
    (upper.wrapping_add(lower).wrapping_add(32) >> 6) as u8
}

/// The samples of a chroma block at (x, y) displaced by `mv`, in eighths of a
/// sample (8.4.2.2.2, 4:2:0). N is W + 1.
pub fn chroma<const W: usize, const N: usize>(plane: Plane, x: i32, y: i32, mv: [i16; 2]) -> Block<W> {
    const { assert!(N == W + 1) };
    let (xf, yf) = ((mv[0] & 7) as u16, (mv[1] & 7) as u16);
    let (x, y) = (x + (mv[0] >> 3) as i32, y + (mv[1] >> 3) as i32);
    if xf == 0 && yf == 0 {
        return window(plane, x, y);
    }
    let s: [[u8; N]; N] = window(plane, x, y);
    // The samples to the left and to the right of each position.
    let (mut left, mut right) = ([[0; W]; N], [[0; W]; N]);
    for j in 0..N {
        left[j].copy_from_slice(&s[j][..W]);
        right[j].copy_from_slice(&s[j][1..]);
    }
    let (left, right) = (left.as_flattened(), right.as_flattened());
    let weights = shares(xf, yf);
    let mut out = [[0; W]; W];
    for (i, out) in out.as_flattened_mut().iter_mut().enumerate() {
        *out = between([left[i], right[i], left[i + W], right[i + W]], weights);
    }
    out
}

/// Weights of one colour component: (logWD, w0, o0, w1, o1). The weights lie in
/// -128..=128 and the offsets in -128..=127.
pub type Weights = (u32, i32, i32, i32, i32);

/// A sample with the weight of one list, which lies in -128..=127.
#[inline(always)]
fn weight_one(p: u8, log_wd: u32, w: i16, o: i16) -> u8 {
    let round = 1i16 << log_wd >> 1;
    ((p as i16).wrapping_mul(w).wrapping_add(round) >> log_wd).wrapping_add(o).max(0).min(255) as u8
}

/// A sample with the weights of both lists.
#[inline(always)]
fn weight_two(p0: u8, p1: u8, (log_wd, w0, o0, w1, o1): Weights) -> u8 {
    let sum = (p0 as i32).wrapping_mul(w0).wrapping_add((p1 as i32).wrapping_mul(w1)).wrapping_add(1 << log_wd);
    (sum >> (log_wd + 1)).wrapping_add(o0.wrapping_add(o1).wrapping_add(1) >> 1).max(0).min(255) as u8
}

/// `weight_two` for weights that `narrow` allows. All values fit 16 bits then.
#[inline(always)]
fn weight_two16(p0: u8, p1: u8, log_wd: u32, w0: i16, w1: i16, offset: i16) -> u8 {
    let sum = (p0 as i16).wrapping_mul(w0).wrapping_add((p1 as i16).wrapping_mul(w1)).wrapping_add(1 << log_wd);
    (sum >> (log_wd + 1)).wrapping_add(offset).max(0).min(255) as u8
}

/// Whether every value of `weight_two16` fits 16 bits. One sample can be 255
/// and the other 0, so the positive weights have to fit without the negative
/// ones, and the other way round. Of the weights that the standard allows
/// (7.4.3.2), only 128 with a logWD of 7 beside a negative one does not fit.
fn narrow((log_wd, w0, _, w1, _): Weights) -> bool {
    let most = if log_wd == 7 { 127 } else { 128 };
    w0.max(0) + w1.max(0) <= most && w0.min(0) + w1.min(0) >= -128
}

/// Applies the weight `w`, which lies in -128..=127, and the offset `o` to a
/// block predicted from one list (8.4.2.3).
pub fn weigh<const W: usize>(block: &mut Block<W>, log_wd: u32, w: i32, o: i32) {
    for p in block.as_flattened_mut() {
        *p = weight_one(*p, log_wd, w as i16, o as i16);
    }
}

/// Combines the blocks predicted from both lists (8.4.2.3).
pub fn combine<const W: usize>(a: &Block<W>, b: &Block<W>, weights: Option<Weights>) -> Block<W> {
    let Some(weights) = weights else {
        return averages(a, b);
    };
    let mut out = [[0; W]; W];
    let samples = out.as_flattened_mut().iter_mut().zip(a.as_flattened()).zip(b.as_flattened());
    if narrow(weights) {
        let (log_wd, w0, o0, w1, o1) = weights;
        let (w0, w1, offset) = (w0 as i16, w1 as i16, (o0 + o1 + 1 >> 1) as i16);
        for ((out, &a), &b) in samples {
            *out = weight_two16(a, b, log_wd, w0, w1, offset);
        }
    } else {
        for ((out, &a), &b) in samples {
            *out = weight_two(a, b, weights);
        }
    }
    out
}

/// Writes a block to (x, y) of a plane that is `width` samples wide.
pub fn store<const W: usize>(samples: &mut [u8], width: usize, x: usize, y: usize, block: &Block<W>) {
    let mut start = y * width + x;
    for row in block {
        samples[start..start + W].copy_from_slice(row);
        start += width;
    }
}

/// The samples as the standard defines them, for the tests and the proofs. The
/// sums are grouped so that the prover finds the same groups in the code.
#[cfg(any(test, kani))]
mod exact {
    use super::Weights;

    fn clip1(v: i32) -> u8 {
        v.max(0).min(255) as u8
    }

    pub fn tap6([a, b, c, d, e, f]: [i32; 6]) -> i32 {
        (a + f) - 5 * (b + e) + 20 * (c + d)
    }

    pub fn half(sum: i32) -> u8 {
        clip1((sum + 16) >> 5)
    }

    pub fn centre(sum: i32) -> u8 {
        clip1((sum + 512) >> 10)
    }

    pub fn average(a: u8, b: u8) -> u8 {
        ((a as i32 + b as i32 + 1) >> 1) as u8
    }

    pub fn shares(xf: i32, yf: i32) -> [i32; 4] {
        [(8 - xf) * (8 - yf), xf * (8 - yf), (8 - xf) * yf, xf * yf]
    }

    pub fn between(samples: [u8; 4], weights: [i32; 4]) -> u8 {
        let [a, b, c, d] = samples.map(i32::from);
        (((weights[0] * a + weights[1] * b) + (weights[2] * c + weights[3] * d) + 32) >> 6) as u8
    }

    pub fn weight_one(p: u8, log_wd: u32, w: i32, o: i32) -> u8 {
        let p = p as i32 * w;
        clip1(if log_wd >= 1 { ((p + (1 << (log_wd - 1))) >> log_wd) + o } else { p + o })
    }

    pub fn weight_two(p0: u8, p1: u8, (log_wd, w0, o0, w1, o1): Weights) -> u8 {
        let sum = p0 as i32 * w0 + p1 as i32 * w1 + (1 << log_wd);
        clip1((sum >> (log_wd + 1)) + ((o0 + o1 + 1) >> 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }
        /// Often one of the two ends of the range.
        fn sample(&mut self) -> u8 {
            match self.below(6) {
                0 => 0,
                1 => 255,
                _ => self.next() as u8,
            }
        }
        fn vector(&mut self) -> [i16; 2] {
            let far = self.below(8) == 0;
            [(); 2].map(|_| if far { self.next() as i16 } else { self.below(400) as i16 - 200 })
        }
    }

    const WIDTH: usize = 48;
    const HEIGHT: usize = 32;

    /// Noise above, and below it black and white, which drives the 6-tap
    /// filter to its limits.
    fn samples(rng: &mut Rng) -> Vec<u8> {
        let sample = |i: usize| {
            if i < WIDTH * HEIGHT / 2 {
                rng.next() as u8
            } else if rng.below(4) == 0 {
                255
            } else {
                0
            }
        };
        (0..WIDTH * HEIGHT).map(sample).collect()
    }

    /// The sample at (x, y), or the nearest one of the plane.
    fn at(plane: Plane, x: i32, y: i32) -> u8 {
        let x = x.clamp(0, plane.width as i32 - 1) as usize;
        let y = y.clamp(0, plane.height as i32 - 1) as usize;
        plane.samples[(y - plane.first_row) * plane.width + x]
    }

    /// 8.4.2.2.1 for one sample: each value it names is computed on its own.
    fn exact_luma(plane: Plane, x: i32, y: i32, mv: [i16; 2]) -> u8 {
        let (x, y) = (x + (mv[0] >> 2) as i32, y + (mv[1] >> 2) as i32);
        let six = |value: &dyn Fn(i32) -> i32| exact::tap6([-2, -1, 0, 1, 2, 3].map(value));
        let row = |x: i32, y: i32| six(&|i| at(plane, x + i, y) as i32);
        let column = |x: i32, y: i32| six(&|i| at(plane, x, y + i) as i32);
        let whole = |right: i32, below: i32| at(plane, x + right, y + below);
        let (b, s) = (exact::half(row(x, y)), exact::half(row(x, y + 1)));
        let (h, m) = (exact::half(column(x, y)), exact::half(column(x + 1, y)));
        let j = exact::centre(six(&|i| row(x, y + i)));
        match (mv[0] & 3, mv[1] & 3) {
            (0, 0) => whole(0, 0),
            (0, 1) => exact::average(whole(0, 0), h),
            (0, 2) => h,
            (0, 3) => exact::average(whole(0, 1), h),
            (1, 0) => exact::average(whole(0, 0), b),
            (1, 1) => exact::average(b, h),
            (1, 2) => exact::average(h, j),
            (1, 3) => exact::average(h, s),
            (2, 0) => b,
            (2, 1) => exact::average(b, j),
            (2, 2) => j,
            (2, 3) => exact::average(j, s),
            (3, 0) => exact::average(whole(1, 0), b),
            (3, 1) => exact::average(b, m),
            (3, 2) => exact::average(j, m),
            _ => exact::average(s, m),
        }
    }

    /// 8.4.2.2.2 for one sample.
    fn exact_chroma(plane: Plane, x: i32, y: i32, mv: [i16; 2]) -> u8 {
        let (x, y) = (x + (mv[0] >> 3) as i32, y + (mv[1] >> 3) as i32);
        let four = [at(plane, x, y), at(plane, x + 1, y), at(plane, x, y + 1), at(plane, x + 1, y + 1)];
        exact::between(four, exact::shares((mv[0] & 7) as i32, (mv[1] & 7) as i32))
    }

    fn compare<const W: usize>(
        plane: Plane,
        (x, y): (i32, i32),
        mv: [i16; 2],
        block: fn(Plane, i32, i32, [i16; 2]) -> Block<W>,
        sample: fn(Plane, i32, i32, [i16; 2]) -> u8,
        // The first row that `block` reads, and how many it reads.
        (first_row, rows): (usize, usize),
    ) {
        let end = (first_row + rows).min(plane.height);
        let part = Plane { samples: &plane.samples[first_row * plane.width..end * plane.width], first_row, ..plane };
        for (j, row) in block(part, x, y, mv).iter().enumerate() {
            for (i, &got) in row.iter().enumerate() {
                let want = sample(plane, x + i as i32, y + j as i32, mv);
                assert_eq!(got, want, "{W} x {W} at ({x}, {y}) displaced by {mv:?}: column {i}, row {j}");
            }
        }
    }

    /// Every fraction inside of the plane, across its edges and far outside,
    /// and any vectors.
    fn positions(rng: &mut Rng, fractions: i16) -> Vec<((i32, i32), [i16; 2])> {
        let mut all = Vec::new();
        for y in [-40, -19, -3, 0, 2, 9, 14, 30, 45] {
            for x in [-40, -19, -3, 0, 2, 11, 30, 44, 60] {
                all.extend((0..fractions * fractions).map(|f| ((x, y), [f % fractions, f / fractions])));
            }
        }
        for _ in 0..2000 {
            all.push(((rng.below(WIDTH as u32) as i32, rng.below(HEIGHT as u32) as i32), rng.vector()));
        }
        all
    }

    #[test]
    fn luma_blocks_match_the_definition() {
        let mut rng = Rng(7);
        let samples = samples(&mut rng);
        let plane = Plane { samples: &samples, first_row: 0, width: WIDTH, height: HEIGHT };
        for (at, mv) in positions(&mut rng, 4) {
            let first_row = first_luma_row(at.1, mv, HEIGHT);
            compare(plane, at, mv, luma::<4, 9>, exact_luma, (first_row, 9));
            compare(plane, at, mv, luma::<8, 13>, exact_luma, (first_row, 13));
            compare(plane, at, mv, luma::<16, 21>, exact_luma, (first_row, 21));
        }
    }

    #[test]
    fn chroma_blocks_match_the_definition() {
        let mut rng = Rng(11);
        let samples = samples(&mut rng);
        let plane = Plane { samples: &samples, first_row: 0, width: WIDTH, height: HEIGHT };
        for (at, mv) in positions(&mut rng, 8) {
            let first_row = first_chroma_row(at.1, mv, HEIGHT);
            compare(plane, at, mv, chroma::<2, 3>, exact_chroma, (first_row, 3));
            compare(plane, at, mv, chroma::<4, 5>, exact_chroma, (first_row, 5));
            compare(plane, at, mv, chroma::<8, 9>, exact_chroma, (first_row, 9));
        }
    }

    fn block<const W: usize>(rng: &mut Rng) -> Block<W> {
        [(); W].map(|_| [(); W].map(|_| rng.sample()))
    }

    fn weights_match<const W: usize>(rng: &mut Rng, weights: Option<Weights>) {
        let (a, b) = (block::<W>(rng), block::<W>(rng));
        let got = combine(&a, &b, weights);
        let mut one = a;
        if let Some((log_wd, w, o, _, _)) = weights.filter(|w| w.1 < 128) {
            weigh(&mut one, log_wd, w, o);
            for (&got, &a) in one.as_flattened().iter().zip(a.as_flattened()) {
                assert_eq!(got, exact::weight_one(a, log_wd, w, o), "{a} with {weights:?}");
            }
        }
        for ((&got, &a), &b) in got.as_flattened().iter().zip(a.as_flattened()).zip(b.as_flattened()) {
            let want = weights.map_or(exact::average(a, b), |weights| exact::weight_two(a, b, weights));
            assert_eq!(got, want, "{a} and {b} with {weights:?}");
        }
    }

    /// The weights of the slice header, those from the distances in time, and
    /// the largest and smallest ones that can meet each other.
    #[test]
    fn weighted_blocks_match_the_definition() {
        let mut rng = Rng(77);
        let ends = [-128, -127, -1, 0, 1, 127, 128];
        let mut seen = [0; 2];
        for round in 0..20000 {
            let log_wd = rng.below(8);
            let offset = |rng: &mut Rng| rng.below(256) as i32 - 128;
            let weights = match round % 4 {
                0 => (log_wd, ends[round / 4 % 7], 0, ends[round / 28 % 7], 0),
                1 => {
                    let w = rng.below(193) as i32 - 64;
                    (5, 64 - w, 0, w, 0)
                }
                _ => (log_wd, offset(&mut rng), offset(&mut rng), offset(&mut rng), offset(&mut rng)),
            };
            seen[usize::from(narrow(weights))] += 1;
            weights_match::<2>(&mut rng, Some(weights));
            weights_match::<4>(&mut rng, Some(weights));
            weights_match::<8>(&mut rng, Some(weights));
            weights_match::<16>(&mut rng, Some(weights));
        }
        weights_match::<16>(&mut rng, None);
        assert!(seen.iter().all(|&n| n > 3000), "{seen:?}");
    }

    #[test]
    fn a_block_is_stored_at_its_place() {
        let block: Block<4> = std::array::from_fn(|j| std::array::from_fn(|i| (10 * j + i + 1) as u8));
        let mut plane = [0; 9 * 7];
        store(&mut plane, 9, 5, 2, &block);
        for (i, &got) in plane.iter().enumerate() {
            let (x, y) = (i % 9, i / 9);
            let inside = (5..9).contains(&x) && (2..6).contains(&y);
            assert_eq!(got, if inside { block[y - 2][x - 5] } else { 0 }, "({x}, {y})");
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// For all samples. The sum lies in the range that the proof below assumes.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn six_samples_give_the_half_sample_of_the_standard() {
        let samples: [u8; 6] = kani::any();
        let sum = tap6(pairs(samples.map(i16::from)));
        assert!(sum as i32 == exact::tap6(samples.map(i32::from)));
        assert!((-2550..=10710).contains(&sum));
        assert!(half(sum) == exact::half(sum as i32));
    }

    /// For all sums that six samples can have.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn six_sums_give_the_centre_sample_of_the_standard() {
        let sums: [i16; 6] = kani::any();
        kani::assume(sums.iter().all(|sum| (-2550..=10710).contains(sum)));
        assert!(centre(pairs(sums)) == exact::centre(exact::tap6(sums.map(i32::from))));
    }

    /// For all samples.
    #[kani::proof]
    fn an_average_is_that_of_the_standard() {
        let (a, b): (u8, u8) = (kani::any(), kani::any());
        assert!(average(a, b) == exact::average(a, b));
    }

    /// For all samples and all positions between them.
    #[kani::proof]
    fn samples_between_others_are_those_of_the_standard() {
        let samples: [u8; 4] = kani::any();
        let (xf, yf): (u16, u16) = (kani::any(), kani::any());
        kani::assume(xf < 8 && yf < 8);
        let weights = shares(xf, yf);
        assert!(weights.map(i32::from) == exact::shares(xf as i32, yf as i32));
        assert!(between(samples, weights) == exact::between(samples, weights.map(i32::from)));
    }

    fn any_weights() -> Weights {
        let (log_wd, w0, o0, w1, o1): Weights = kani::any();
        kani::assume(log_wd < 8);
        kani::assume((-128..=128).contains(&w0) && (-128..=128).contains(&w1));
        kani::assume((-128..128).contains(&o0) && (-128..128).contains(&o1));
        (log_wd, w0, o0, w1, o1)
    }

    /// For all samples, weights and offsets.
    #[kani::proof]
    fn a_weighted_sample_is_that_of_the_standard() {
        let p: u8 = kani::any();
        let (log_wd, w, o, _, _) = any_weights();
        kani::assume(w < 128);
        assert!(weight_one(p, log_wd, w as i16, o as i16) == exact::weight_one(p, log_wd, w, o));
    }

    /// For all samples, weights and offsets.
    #[kani::proof]
    fn two_weighted_samples_give_that_of_the_standard() {
        let (p0, p1): (u8, u8) = (kani::any(), kani::any());
        let weights = any_weights();
        let want = exact::weight_two(p0, p1, weights);
        assert!(weight_two(p0, p1, weights) == want);
        if narrow(weights) {
            let (log_wd, w0, o0, w1, o1) = weights;
            assert!(weight_two16(p0, p1, log_wd, w0 as i16, w1 as i16, (o0 + o1 + 1 >> 1) as i16) == want);
        }
    }
}
