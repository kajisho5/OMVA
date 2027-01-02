use super::{tables, Writer};

const SCAN: [usize; 16] = [0,1,4,8,5,2,3,6,9,12,13,10,7,11,14,15];

pub(super) struct Models {
    zero: [[u16; 3]; 13],
    eob: [[u16; 6]; 2],
    extra: [[[u16; 3]; 3]; 2],
    sign: [[[u16; 3]; 3]; 2],
    last: [[[u16; 4]; 4]; 2],
    base: [[[u16; 5]; 26]; 2],
    br: [[[u16; 5]; 21]; 2],
}

#[derive(Clone, Copy, Default)]
pub(super) struct Context {
    level: u8,
    dc: i8,
}

fn literal(out: &mut Writer, value: usize, len: u32) {
    for i in (0..len).rev() {
        out.symbol(&mut [16384,32768,0], value >> i & 1);
    }
}

impl Models {
    pub fn new() -> Self {
        Self {
            zero: tables::ZERO, eob: tables::EOB, extra: tables::EXTRA,
            sign: tables::SIGN, last: tables::LAST, base: tables::BASE, br: tables::BR,
        }
    }

    pub fn write(&mut self, out: &mut Writer, q: &[i32;16], p: usize, small: bool,
                 [top, left]: [Context;2]) -> Context {
        let a = top.level.min(left.level);
        let b = top.level.max(left.level);
        let ctx = if p != 0 {
            (if small { 7 } else { 10 }) + (a != 0) as usize + (b != 0) as usize
        } else if b == 0 { 1 }
        else if a == 0 { 2 + (b > 3) as usize }
        else { 4 + (a > 3) as usize + (b > 3) as usize };
        let last = SCAN.iter().rposition(|&i| q[i] != 0);
        out.symbol(&mut self.zero[ctx], last.is_none() as usize);
        let Some(last) = last else { return Context::default() };
        let point = if last == 0 { 0 } else { last.ilog2() as usize + 1 };
        out.symbol(&mut self.eob[p], point);
        if point > 1 {
            let shift = point - 2;
            out.symbol(&mut self.extra[p][shift], last >> shift & 1);
            literal(out, last, shift as u32);
        }

        let mut total = 0;
        for c in (0..=last).rev() {
            let i = SCAN[c];
            let level = q[i].unsigned_abs() as usize;
            total += level;
            let x = i % 4;
            let y = i / 4;
            let mag = |dx: usize,dy: usize| if x+dx < 4 && y+dy < 4 {
                q[i + dx + 4*dy].unsigned_abs() as usize
            } else { 0 };
            if c == last {
                let k = match c { 0 => 0, 1..=2 => 1, 3..=4 => 2, _ => 3 };
                out.symbol(&mut self.last[p][k], level.min(3)-1);
            } else {
                let k = if i == 0 { 0 } else {
                    let sum = mag(1,0).min(3) + mag(0,1).min(3) + mag(1,1).min(3)
                        + mag(2,0).min(3) + mag(0,2).min(3);
                    let offset = match x+y { 1 => 1, 2..=3 => 6, _ => 21 };
                    offset + sum.div_ceil(2).min(4)
                };
                out.symbol(&mut self.base[p][k], level.min(3));
            }
            if level >= 3 {
                let sum = mag(1,0) + mag(0,1) + mag(1,1);
                let k = sum.div_ceil(2).min(6) + if i == 0 { 0 } else if x < 2 && y < 2 { 7 } else { 14 };
                for start in [3,6,9,12] {
                    out.symbol(&mut self.br[p][k], (level - start).min(3));
                    if level < start + 3 { break; }
                }
            }
        }

        for &i in &SCAN[..=last] {
            if q[i] == 0 { continue; }
            let sign = (q[i] < 0) as usize;
            if i == 0 {
                let k = match top.dc + left.dc { 0 => 0, ..0 => 1, _ => 2 };
                out.symbol(&mut self.sign[p][k], sign);
            } else {
                literal(out, sign, 1);
            }
            let v = q[i].unsigned_abs() as usize;
            if v >= 15 {
                let code = v - 14;
                literal(out, code, 2 * code.ilog2() + 1);
            }
        }
        Context { level: total.min(63) as u8, dc: q[0].signum() as i8 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_neighbors() {
        let mut models = Models::new();
        let c = Context { level: 3, dc: 0 };
        models.write(&mut Writer::new(), &[0;16], 0, false, [c,c]);
        assert_eq!(models.zero[4][2], 1);
        assert_eq!(models.zero[5][2], 0);
    }

    #[test]
    fn eob_context_boundaries() {
        let mut models = Models::new();
        for (i,k) in [(0,0),(1,1),(4,1),(8,2),(5,2),(2,3),(15,3)] {
            let mut q = [0;16];
            q[i] = 1;
            let count = models.last[0][k][3];
            models.write(&mut Writer::new(), &q, 0, false, [Context::default();2]);
            assert_eq!(models.last[0][k][3], count + 1);
        }
    }
}
