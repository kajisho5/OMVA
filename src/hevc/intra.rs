//! Intra mode derivation and prediction (§8.4).

pub fn candidates(a: u8, b: u8) -> [u8; 3] {
    if a == b {
        if a < 2 { [0, 1, 26] } else { [a, 2 + (a + 29) % 32, 2 + (a - 1) % 32] }
    } else {
        [a, b, if a != 0 && b != 0 { 0 } else if a != 1 && b != 1 { 1 } else { 26 }]
    }
}

pub fn chroma(code: usize, luma: u8, format: u32) -> u8 {
    let mut mode = [0, 26, 10, 1, luma][code];
    if code != 4 && luma == mode { mode = 34; }
    if format == 2 {
        mode = [0,1,2,2,2,2,3,5,7,8,10,12,13,15,17,18,19,20,21,22,23,23,24,24,25,25,26,27,27,28,28,29,29,30,31][mode as usize];
    }
    mode
}

// Neighbours run from the bottom left through the corner to the top right.
pub fn predict(n: usize, mode: u8, depth: u32, luma: bool, smooth: bool, strong: bool,
               boundary: bool, sample: impl Fn(i32, i32) -> Option<u16>) -> Vec<i32> {
    let c = 2 * n;
    let mut edge = [0i32; 129];
    let mut first = None;
    for i in 0..=2*c {
        let delta = i as i32 - c as i32;
        if let Some(v) = sample(delta.max(0) - 1, (-delta).max(0) - 1) {
            first.get_or_insert(i);
            edge[i] = v as i32;
        } else if i > 0 {
            edge[i] = edge[i - 1];
        }
    }
    if let Some(k) = first {
        let initial = edge[k];
        edge[..k].fill(initial);
    } else {
        edge.fill(1 << (depth - 1));
    }
    let distance = mode.abs_diff(10).min(mode.abs_diff(26));
    if smooth && mode != 1 && n > 4 {
        let threshold = match n { 8 => 7, 16 => 1, _ => 0 };
        if distance > threshold {
            let linear = strong && luma && n == 32 && [0, c].into_iter().all(|i|
                (edge[i] + edge[i+c] - 2 * edge[i+n]).abs() < (1 << (depth - 5)));
            let p = edge;
            for i in 1..2*c {
                edge[i] = if linear {
                    let k = i / c * c;
                    ((c + k - i) as i32 * p[k] + (i - k) as i32 * p[k+c] + 32) >> 6
                } else {
                    (p[i-1] + 2*p[i] + p[i+1] + 2) >> 2
                };
            }
        }
    }

    let top = |x: usize| edge[c + 1 + x];
    let left = |y: usize| edge[c - 1 - y];
    let mut out = vec![0; n*n];
    let filter = luma && n < 32 && boundary;
    if mode == 0 {
        for y in 0..n {
            for x in 0..n {
                let row = (n-1-x) as i32 * left(y) + (x+1) as i32 * top(n);
                let col = (n-1-y) as i32 * top(x) + (y+1) as i32 * left(n);
                out[y*n+x] = (row + col + n as i32) >> (n.ilog2() + 1);
            }
        }
    } else if mode == 1 {
        let dc = ((0..n).map(|i| left(i) + top(i)).sum::<i32>() + n as i32) >> (n.ilog2() + 1);
        out.fill(dc);
        if filter {
            out[0] = (left(0) + 2*dc + top(0) + 2) >> 2;
            for i in 1..n {
                out[i] = (top(i) + 3*dc + 2) >> 2;
                out[i*n] = (left(i) + 3*dc + 2) >> 2;
            }
        }
    } else {
        let vertical = mode >= 18;
        let step = if vertical { mode as i32 - 26 } else { 10 - mode as i32 };
        let k = step.unsigned_abs() as usize;
        let angle = step.signum() * [0, 2, 5, 9, 13, 17, 21, 26, 32][k];
        let inv = [0, 4096, 1638, 910, 630, 482, 390, 315, 256][k];
        let reference = |i: i32| {
            let j = if i < 0 { -((-i * inv + 128) >> 8) } else { i };
            edge[(c as i32 + if vertical { j } else { -j }) as usize]
        };
        for i in 0..n {
            let d = (i as i32 + 1) * angle;
            let f = d & 31;
            for j in 0..n {
                let pos = j as i32 + 1 + (d >> 5);
                let value = if f == 0 { reference(pos) }
                    else { ((32 - f) * reference(pos) + f * reference(pos + 1) + 16) >> 5 };
                out[if vertical { i*n+j } else { j*n+i }] = value;
            }
            if angle == 0 && filter {
                let side = if vertical { left(i) } else { top(i) };
                let v = reference(1) + ((side - edge[c]) >> 1);
                out[if vertical { i*n } else { i }] = v.clamp(0, (1 << depth) - 1);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_edges() {
        for n in [4, 8, 16, 32] {
            for mode in 0..=34 {
                for edge in [None, Some(37)] {
                    let p = predict(n, mode, 8, true, true, true, true, |_, _| edge);
                    assert_eq!(p, vec![edge.unwrap_or(128) as i32; n*n]);
                }
            }
        }
        let ramp = |x, y| Some((x + y + 20) as u16);
        for mode in [10, 26] {
            let p = predict(8, mode, 8, false, false, false, true, ramp);
            for (i, v) in p.iter().enumerate() {
                assert_eq!(*v, 19 + if mode == 10 { i / 8 } else { i % 8 } as i32);
            }
        }
    }
}
