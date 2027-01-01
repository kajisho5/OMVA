//! Coefficient scaling and inverse transforms (§8.7).
use super::*;
use matrices::*;
use unit::Prediction;

pub(super) fn wide(mode: u8, w: usize, h: usize) -> i32 {
    let m = mode as i32;
    let ratio = w.ilog2().abs_diff(h.ilog2()) as i32;
    let extra = if ratio > 1 { ratio*2 } else { 0 };
    if w > h && m >= 2 && m < 8+extra { m+65 }
    else if h > w && m <= 66 && m > 60-extra { m-67 }
    else { m }
}

fn kernel(kind: u8, n: usize, j: usize, i: usize) -> i32 {
    if kind == 0 {
        let row = j*(64/n);
        return if i < 32 { DCT[row][i] as i32 }
            else { DCT[row][63-i] as i32*if row&1 == 0 { 1 } else { -1 } };
    }
    let v = match (kind,n) {
        (1,4) => DST_4[j][i], (1,8) => DST_8[j][i],
        (1,16) => DST_16[j][i], (1,32) => DST_32[j][i],
        (2,4) => DCT8_4[j][i], (2,8) => DCT8_8[j][i],
        (2,16) => DCT8_16[j][i], (2,32) => DCT8_32[j][i],
        _ => unreachable!(),
    };
    v as i32
}

fn separable(data: &mut [i32], w: usize, h: usize, types: [u8;2], range: u32, depth: u32) {
    let [hor,ver] = types;
    let nw = w.min(if hor == 0 { 32 } else { 16 });
    let nh = h.min(if ver == 0 { 32 } else { 16 });
    let mut line = [0i32;64];
    // At 20-bit precision the first 32 DCT64 terms can add to
    // 2595 times a coefficient before rounding and clipping.
    let max = 1i64<<range;
    let shift = 5+range-depth+(h == 1 || w == 1) as u32;
    let round = 1 << (shift-1);
    if h > 1 {
        for x in 0..nw {
            for j in 0..nh { line[j] = data[j*w+x]; }
            for y in 0..h {
                let mut sum = 0;
                for (j,&a) in line[..nh].iter().enumerate() {
                    if a != 0 { sum += (a*kernel(ver,h,j,y)) as i64; }
                }
                data[y*w+x] = if w == 1 { (sum+round)>>shift } else { ((sum+64)>>7).clamp(-max,max-1) } as i32;
            }
        }
    }
    if w > 1 {
        for row in data.chunks_exact_mut(w) {
            line[..nw].copy_from_slice(&row[..nw]);
            for (x,v) in row.iter_mut().enumerate() {
                let mut sum = 0;
                for (j,&a) in line[..nw].iter().enumerate() {
                    if a != 0 { sum += (a*kernel(hor,w,j,x)) as i64; }
                }
                *v = ((sum+round)>>shift) as i32;
            }
        }
    }
}

fn lfnst(data: &mut [i32], w: usize, h: usize, mode: i32, index: usize, range: u32) {
    let group = match mode { 0|1 => 0,13..=23|45..=55 => 2,24..=44 => 3,_ => 1 };
    let n = if w.min(h) >= 8 { 8 } else { 4 };
    let count = if w == h && matches!(w,4|8) { 8 } else { 16 };
    let start = 16*(2*group+index-1);
    let mut v = [0i32;48];
    for (j,&p) in adaptation::diagonal(4,4)[..count].iter().enumerate() {
        let a = data[p/4*w+p%4];
        let row: &[i8] = if n == 8 { &LFNST8[start+j] } else { &LFNST4[start+j] };
        for (out,&factor) in v.iter_mut().zip(row) { *out += a*factor as i32; }
    }
    let max = 1<<range;
    for y in 0..n {
        for x in 0..if y < 4 { n } else { 4 } {
            let i = if y < 4 { y*n+x } else { 32+(y-4)*4+x };
            let at = if mode <= 34 { y*w+x } else { x*w+y };
            data[at] = ((v[i]+64)>>7).clamp(-max,max-1);
        }
    }
}

pub(super) struct Transform {
    pub rect: Rect, pub k: usize, pub skip: bool, pub joint: usize, pub data: Vec<i32>,
}

impl Coding<'_,'_> {
    pub(super) fn inverse(&self, tb: &mut Transform, cu: Rect, pred: &Prediction, qp: i32, lf: usize, mts: usize) -> R<()> {
        let (k,r) = (tb.k,tb.rect);
        let (w,h) = (r.w,r.h);
        let t = &self.s.tools;
        let range = self.range();
        let limit = 1 << range;
        let bd = self.s.depth;
        let offset = 6*(bd as i32-8);
        let mut q = if k == 0 { qp } else { self.chroma_qp(qp,if tb.joint == 2 { 2 } else { k-1 }) }+offset;
        if pred.act { q += if tb.joint == 2 && k != 0 { 1 } else { [-5,1,3][k] }; }
        q = q.clamp(if tb.skip { t.min_ts as i32 } else { 0 },63+offset);
        let dep = !tb.skip && self.sh.dep;
        let q = q as usize+dep as usize;
        let log = w.ilog2()+h.ilog2();
        let rect = if tb.skip { 0 } else { log&1 };
        let shift = if tb.skip { 10 } else { bd+rect+log/2+10+dep as u32-range };
        let scale = [[40i64,45,51,57,64,72],[57,64,72,80,90,102]][rect as usize][q%6] << (q/6);
        let matrix = if self.sh.scaling && !tb.skip && !(lf != 0 && t.no_lfnst) && t.space != Some(pred.act) {
            let inter = (pred.bv.is_some() || !pred.inter.is_empty()) as usize;
            let id = if w.max(h) == 64 { [[26,21,22],[27,24,25]][inter][k] }
                else if w.max(h) == 2 { k.saturating_sub(1) }
                else { (w.max(h).ilog2() as usize-2)*6+2+k+3*inter };
            let aps = self.h.scaling.ok_or_else(|| bad("missing VVC scaling list id"))?;
            let bank = self.aps.matrices[aps].as_ref().ok_or_else(|| bad("missing VVC scaling list APS"))?;
            Some((id,&bank[id]))
        } else { None };
        if pred.bdpcm[k.min(1)] {
            let vertical = pred.mode[k.min(1)] == 50;
            for i in 0..tb.data.len() {
                if if vertical { i >= w } else { i%w != 0 } {
                    tb.data[i] = (tb.data[i]+tb.data[i-if vertical { w } else { 1 }]).clamp(-limit,limit-1);
                }
            }
        }
        for (pos,v) in tb.data.iter_mut().enumerate() {
            if *v == 0 { continue; }
            let factor = if let Some((id,m)) = matrix {
                let n = if id < 2 { 2 } else if id < 8 { 4 } else { 8 };
                if id > 13 && pos == 0 { m.dc } else { m.data[(pos/w*n/h)*n+pos%w*n/w] }
            } else { 16 };
            let d = (*v as i64*factor as i64*scale+(1i64<<shift)/2)>>shift;
            *v = d.clamp(-limit as i64,limit as i64-1) as i32;
        }
        if tb.skip { return Ok(()); }
        if lf > 0 {
            let mut mode = pred.mode[k.min(1)];
            if mode >= 81 {
                let a = self.canvas.grid[0].at(cu.x+cu.w/2,cu.y+cu.h/2);
                mode = if a.mip { 0 } else if a.intra { a.mode } else { 1 };
            }
            let size = if pred.isp != 0 && k == 0 { cu } else { r };
            lfnst(&mut tb.data,w,h,wide(mode,size.w,size.h),lf,range);
        }
        let types = if k != 0 || pred.isp != 0 && lf != 0 { [0,0] }
            else if let Some((hor,_,last)) = pred.sbt {
                if !t.mts || w.max(h) > 32 { [0,0] }
                else if last { [1,1] } else if hor { [1,2] } else { [2,1] }
            } else if t.mts && (pred.isp != 0 || pred.bv.is_none() && pred.inter.is_empty() && !t.explicit[0] && lf == 0 && pred.mip.is_none()) {
                [w,h].map(|v| (4..=16).contains(&v) as u8)
            } else { [[0,0],[1,1],[2,1],[1,2],[2,2]][mts] };
        separable(&mut tb.data,w,h,types,range,bd);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_symmetry_and_sums() {
        assert_eq!(DCT.iter().flatten().map(|&x| x as i32).sum::<i32>(),3448);
        for n in [2,4,8,16,32,64] {
            for j in 0..n.min(32) {
                for i in 0..n {
                    let a = kernel(0,n,j,i);
                    assert_eq!(kernel(0,n,j,n-1-i),if j&1 == 0 { a } else { -a });
                    if (4..=32).contains(&n) && j < 16 {
                        let b = kernel(1,n,j,i);
                        assert_eq!(kernel(2,n,j,n-1-i),if j&1 == 0 { b } else { -b });
                    }
                }
            }
        }
        assert_eq!(LFNST4.iter().flatten().map(|&x| x as i32).sum::<i32>(),482);
        assert_eq!(LFNST8.iter().flatten().map(|&x| x as i32).sum::<i32>(),-2183);
    }

    #[test]
    fn extended_precision_dct64_accumulation() {
        for (w,h) in [(64,1),(1,64)] {
            let mut data = [0;64];
            data[..32].fill(1048575);
            separable(&mut data,w,h,[0,0],20,16);
            assert_eq!(data[0],2657277);
        }
    }

    #[test]
    fn transform_dc_and_single_dimension() {
        let mut a = [0;16];
        a[0] = 256;
        separable(&mut a,4,4,[0,0],15,10);
        assert_eq!(a,[8;16]);
        a = [0;16];
        a[0] = -256;
        separable(&mut a,1,16,[0,0],15,10);
        assert_eq!(a,[-8;16]);
    }
}
