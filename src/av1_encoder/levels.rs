//! AV1 §§5.11, 8.3 and 9. Full-plane square transforms with reduced_tx_set.
use super::Writer;
#[path = "level_tables.rs"]
mod tables;

#[derive(Clone, Copy, Default)]
pub(super) struct Context {
    pub level: u8,
    pub dc: i8,
}

pub(super) struct Models {
    intra: [[[u16;6];3];3],
    inter: [[u16;3];3],
    zero: [[[u16;3];4];3],
    eob16: [[u16;6];2],
    eob64: [[u16;8];2],
    eob256: [[u16;10];2],
    extra: [[[[u16;3];7];2];3],
    sign: [[[u16;3];3];2],
    last: [[[[u16;4];4];2];3],
    base: [[[[u16;5];16];2];3],
    br: [[[[u16;5];21];2];3],
}

const fn diagonal<const LEN: usize>(n: usize) -> [usize;LEN] {
    let mut scan = [0;LEN];
    let mut d = 0;
    let mut i = 0;
    while d < 2*n-1 {
        let mut j = d.saturating_sub(n-1);
        while j <= d && j < n {
            let y = if d&1 == 0 { d-j } else { j };
            scan[i] = y*n + (d-y);
            i += 1;
            j += 1;
        }
        d += 1;
    }
    scan
}

const SCANS: [&[usize];3] = [&diagonal::<16>(4), &diagonal::<64>(8), &diagonal::<256>(16)];

pub(super) fn literal(out: &mut Writer, value: u32, bits: u32) {
    for i in (0..bits).rev() {
        out.symbol(&mut [16384,32768,0], ((value >> i) & 1) as usize);
    }
}

impl Models {
    pub fn new(q: usize) -> Self {
        let idx = match q { 0..=20 => 0, 21..=60 => 1, 61..=120 => 2, _ => 3 };
        let binary = |v| [v,32768,0];
        let four = |[a,b,c]: [u16;3]| [a,b,c,32768,0];
        let five = |[a,b,c,d]: [u16;4]| [a,b,c,d,32768,0];
        Self {
            intra: tables::INTRA.map(|t| t.map(five)),
            inter: tables::INTER.map(binary),
            zero: tables::ZERO[idx].map(|t| t.map(binary)),
            eob16: tables::EOB16[idx].map(five),
            eob64: tables::EOB64[idx].map(|[a,b,c,d,e,f]| [a,b,c,d,e,f,32768,0]),
            eob256: tables::EOB256[idx].map(|[a,b,c,d,e,f,g,h]| [a,b,c,d,e,f,g,h,32768,0]),
            extra: tables::EXTRA[idx].map(|t| t.map(|p| p.map(binary))),
            sign: tables::SIGN.map(|p| p.map(binary)),
            last: tables::LAST[idx].map(|t| t.map(|p| p.map(|[a,b]| [a,b,32768,0]))),
            base: tables::BASE[idx].map(|t| t.map(|p| p.map(four))),
            br: tables::BR[idx].map(|t| t.map(|p| p.map(four))),
        }
    }

    // EOB minus one is the scan index. The point symbol gives its bit
    // length. Only the first bit after the leading one is adaptive.
    fn end(&mut self, out: &mut Writer, t: usize, p: usize, last: usize) {
        let point = (usize::BITS - last.leading_zeros()) as usize;
        let cdf: &mut [u16] = match t {
            0 => &mut self.eob16[p],
            1 => &mut self.eob64[p],
            _ => &mut self.eob256[p],
        };
        out.symbol(cdf, point);
        if point >= 2 {
            let shift = point - 2;
            out.symbol(&mut self.extra[t][p][shift], last >> shift & 1);
            literal(out, last as u32, shift as u32);
        }
    }

    /// Each neighbor contains the OR of levels and sum of DC signs along
    /// its edge. The result describes one 4×4 cell, replicated on each edge.
    pub fn write(&mut self, out: &mut Writer, levels: &[i32], n: usize, plane: usize,
                 inter: bool, mode: usize, [above,left]: [Context;2]) -> Context {
        let t = n.ilog2() as usize - 2;
        let p = usize::from(plane != 0);
        let scan = SCANS[t];
        let last = scan.iter().rposition(|&i| levels[i] != 0);
        // A nonzero DC also contributes to level. Only contexts 0 and 7..9
        // occur when transform size and plane residual size are equal.
        let ctx = if p == 0 { 0 } else { 1 + (above.level != 0) as usize + (left.level != 0) as usize };
        out.symbol(&mut self.zero[t][ctx], last.is_none() as usize);
        let Some(last) = last else { return Context::default() };
        if p == 0 {
            // DCT_DCT is symbol one in both reduced transform sets.
            if inter { out.symbol(&mut self.inter[t], 1); }
            else { out.symbol(&mut self.intra[t][mode], 1); }
        }
        self.end(out, t, p, last);

        let mut total = 0;
        for c in (0..=last).rev() {
            let pos = scan[c];
            let level = levels[pos].unsigned_abs();
            total += level;
            let x = pos % n;
            let y = pos / n;
            // The five 2D neighbors follow pos in the scan. Their magnitudes
            // are known up to 15 before signs and Golomb suffixes are read.
            let mag = |dx: usize, dy: usize| if x+dx < n && y+dy < n {
                levels[pos+dy*n+dx].unsigned_abs().min(15)
            } else { 0 };
            if c == last {
                let k = if c == 0 { 0 } else if c <= n*n/8 { 1 } else if c <= n*n/4 { 2 } else { 3 };
                out.symbol(&mut self.last[t][p][k], (level.min(3)-1) as usize);
            } else {
                let k = if pos == 0 { 0 } else {
                    let sum = mag(1,0).min(3) + mag(0,1).min(3) + mag(1,1).min(3)
                        + mag(2,0).min(3) + mag(0,2).min(3);
                    // In the compact table, context 21 starts at index 11.
                    let offset = match x+y { 1 => 1, 2..=3 => 6, _ => 11 };
                    offset + sum.div_ceil(2).min(4) as usize
                };
                out.symbol(&mut self.base[t][p][k], level.min(3) as usize);
            }
            if level >= 3 {
                let sum = mag(1,0) + mag(0,1) + mag(1,1);
                let offset = if pos == 0 { 0 } else if x < 2 && y < 2 { 7 } else { 14 };
                let k = offset + sum.div_ceil(2).min(6) as usize;
                for start in [3,6,9,12] {
                    let extra = (level-start).min(3);
                    out.symbol(&mut self.br[t][p][k], extra as usize);
                    if extra < 3 { break; }
                }
            }
        }

        for &pos in &scan[..=last] {
            let v = levels[pos];
            if v == 0 { continue; }
            if pos == 0 {
                let k = match above.dc + left.dc { 0 => 0, ..0 => 1, _ => 2 };
                out.symbol(&mut self.sign[p][k], (v < 0) as usize);
            } else {
                literal(out, (v < 0) as u32, 1);
            }
            if v.unsigned_abs() >= 15 {
                let code = v.unsigned_abs()-14;
                literal(out, 0, code.ilog2());
                literal(out, code, 1+code.ilog2());
            }
        }
        Context { level: total.min(63) as u8, dc: levels[0].signum() as i8 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizer_context_boundaries() {
        for (lo,hi,zero) in [(1,20,31849),(21,60,30371),(61,120,29614),(121,255,26887)] {
            for q in [lo,hi] {
                assert_eq!(Models::new(q).zero[0][0], [zero,32768,0]);
            }
        }
    }

    #[test]
    fn square_scans_and_end_contexts() {
        // Position-weighted sums of the three Default_Scan tables in §9.
        for (t,n,sum) in [(0,4,1191),(1,8,80570),(2,16,5199012)] {
            assert_eq!(SCANS[t].iter().enumerate().map(|(i,p)| i*p).sum::<usize>(), sum);
            let a = n*n/8;
            for (c,k) in [(0,0),(a,1),(a+1,2),(2*a,2),(2*a+1,3),(n*n-1,3)] {
                let mut models = Models::new(120);
                let mut q = vec![0;n*n];
                q[SCANS[t][c]] = 1;
                models.write(&mut Writer::new(), &q, n, 0, false, 2, [Context::default();2]);
                assert_eq!(models.last[t][0][k][3], 1);
                assert_eq!(models.intra[t][2][5], 1);
                if c == n*n-1 { assert_eq!(models.extra[t][0][2*t+2][2], 1); }
            }
        }
    }

    #[test]
    fn chroma_edges_and_cumulative_level() {
        let mut m = Models::new(61);
        let mut out = Writer::new();
        let mut q = [0;64];
        let a = Context { level: 5, dc: -1 };
        let b = m.write(&mut out, &q, 8, 1, false, 0, [a,a]);
        assert_eq!((b.level,b.dc), (0,0));
        assert_eq!(m.zero[1][3][2], 1);
        q[0] = 64;
        let c = m.write(&mut out, &q, 8, 2, true, 0, [a,b]);
        assert_eq!((c.level,c.dc), (63,1));
        assert_eq!(m.zero[1][2][2], 1);
        assert_eq!(m.sign[1][1][2], 1);
        assert_eq!(m.inter[1][2], 0);
    }

    #[test]
    fn inter_dc_escape() {
        // A negative DC of magnitude 16 followed by a positive AC of 2.
        // The AC gives DC range context 1. After four full extensions
        // the remaining value is Golomb-coded as 010.
        let mut expected = Writer::new();
        expected.symbol(&mut [31849,32768,0], 0);
        expected.symbol(&mut [16384,32768,0], 1);
        expected.symbol(&mut [840,1039,1980,4895,32768,0], 1);
        expected.symbol(&mut [29600,31446,32768,0], 1);
        expected.symbol(&mut [4034,8930,12727,32768,0], 3);
        let mut br = [12536,19601,23789,32768,0];
        for _ in 0..4 { expected.symbol(&mut br, 3); }
        expected.symbol(&mut [13056,32768,0], 1);
        for bit in [0,1,0,0] { expected.symbol(&mut [16384,32768,0], bit); }

        let mut out = Writer::new();
        let mut q = [0;16];
        q[..2].copy_from_slice(&[-16,2]);
        let above = Context { level: 7, dc: -1 };
        let c = Models::new(20).write(&mut out, &q, 4, 0, true, 0, [above,Context::default()]);
        assert_eq!((c.level,c.dc), (18,-1));
        assert_eq!(out.finish(), expected.finish());
    }
}
