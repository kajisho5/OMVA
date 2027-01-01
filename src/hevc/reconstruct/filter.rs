//! Deblocking and sample adaptive offset (§8.7).

use super::*;
use headers::Filter;

#[derive(Default, Clone, Copy)]
struct Sao {
    kind: u8,
    class: u8,
    offset: [i32; 4],
}

#[derive(Default, Clone, Copy)]
pub(super) struct Ctu {
    pub slice: usize,
    pub tile: usize,
    across: bool,
    filter: Filter,
    sao: [Sao; 3],
}

impl Ctu {
    fn across(&self, other: &Self, p: &Pps) -> bool {
        (self.tile == other.tile || p.across_tiles) &&
            (self.slice == other.slice || if self.slice > other.slice { self.across } else { other.across })
    }
}

impl Tree<'_> {
    pub(super) fn read_filters(&mut self, addr: usize, slice: usize, tile: usize) -> R<()> {
        let mut ctu = Ctu { slice, tile, across: self.slice.across, filter: self.slice.filter, ..Ctu::default() };
        if self.slice.sao.contains(&true) {
            let width = self.data.width.div_ceil(self.s.ctb as usize);
            let mut merge = None;
            for n in [(addr % width != 0).then(|| addr-1), addr.checked_sub(width)].into_iter().flatten() {
                let other = &self.data.ctus[n];
                if tile == other.tile && slice == other.slice && self.c.bin(SAO_MERGE)? {
                    merge = Some(other.sao);
                    break;
                }
            }
            ctu.sao = if let Some(params) = merge { params } else { self.sao()? };
        }
        if addr >= self.data.ctus.len() { self.data.ctus.resize(addr+1, Ctu::default()); }
        self.data.ctus[addr] = ctu;
        Ok(())
    }

    fn sao(&mut self) -> R<[Sao; 3]> {
        let mut params = [Sao::default(); 3];
        let mut kind = 0;
        let mut class = 0;
        for (i, param) in params.iter_mut().enumerate() {
            let channel = (i != 0) as usize;
            if !self.slice.sao[channel] { continue; }
            if i < 2 {
                kind = if self.c.bin(SAO_TYPE)? { 1 + self.c.bypass()? as u8 } else { 0 };
            }
            if kind == 0 { continue; }
            let max = (1 << (self.s.depths[channel].min(10)-5)) - 1;
            let mut offset = [0; 4];
            for v in &mut offset { *v = self.c.unary(max)? as i32; }
            for (j, v) in offset.iter_mut().enumerate() {
                if *v == 0 { continue; }
                if if kind == 1 { self.c.bypass()? } else { j >= 2 } { *v = -*v; }
                *v <<= self.p.sao_scale[channel];
            }
            if kind == 1 { class = self.c.fixed(5)? as u8; }
            else if i < 2 { class = self.c.fixed(2)? as u8; }
            *param = Sao { kind, class, offset };
        }
        Ok(params)
    }
}

fn strength(a: Block, b: Block, direction: usize) -> i32 {
    if !b.transform[direction] && !b.prediction[direction] { return 0; }
    if a.motion == [None; 2] || b.motion == [None; 2] { return 2; }
    if b.transform[direction] && (a.nonzero || b.nonzero) { return 1; }
    // Reference identity is independent of list order and index.
    let close = |i: usize, j: usize| match (a.motion[i], b.motion[j]) {
        (None, None) => true,
        (Some(p), Some(q)) => p.poc == q.poc && p.mv[0].abs_diff(q.mv[0]) < 4 && p.mv[1].abs_diff(q.mv[1]) < 4,
        _ => false,
    };
    (!(close(0,0) && close(1,1) || close(0,1) && close(1,0))) as i32
}

// Table 8-12
const BETA: [i32; 52] = [
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,6,7,8,9,10,11,12,13,14,15,16,17,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,64,
];
const TC: [i32; 54] = [
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,1,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,5,5,6,6,7,8,9,10,11,13,14,16,18,20,22,24,
];

struct Edge {
    start: usize,
    step: usize,
    along: usize,
    tc: i32,
    max: i32,
    protect: [bool; 2],
}

impl Edge {
    fn luma(&self, plane: &mut [u16], beta: i32) {
        let (s,t) = (self.step, self.tc);
        let mut lines = [[0i32; 8]; 4];
        for (k, line) in lines.iter_mut().enumerate() {
            let at = self.start + self.along*k - 4*s;
            for (i, v) in line.iter_mut().enumerate() { *v = plane[at+i*s] as i32; }
        }
        let mut dp = 0;
        let mut dq = 0;
        let mut strong = true;
        for k in [0,3] {
            let [p3,p2,p1,p0,q0,q1,q2,q3] = lines[k];
            let a = (p2 - 2*p1 + p0).abs();
            let b = (q2 - 2*q1 + q0).abs();
            dp += a;
            dq += b;
            strong &= 2*(a+b) < beta >> 2 && (p3-p0).abs() + (q0-q3).abs() < beta >> 3 &&
                (p0-q0).abs() < (5*t+1) >> 1;
        }
        if dp + dq >= beta { return; }
        let threshold = (beta + (beta >> 1)) >> 3;
        for (k, [p3,p2,p1,p0,q0,q1,q2,q3]) in lines.into_iter().enumerate() {
            let at = self.start + self.along*k;
            let mut set = |i: usize, v: i32| {
                if !self.protect[(i >= 4) as usize] { plane[at+i*s-4*s] = v.clamp(0,self.max) as u16; }
            };
            if strong {
                let limit = |v: i32, old| v.clamp(old-2*t,old+2*t);
                set(1, limit((2*p3 + 3*p2 + p1 + p0 + q0 + 4) >> 3, p2));
                set(2, limit((p2 + p1 + p0 + q0 + 2) >> 2, p1));
                set(3, limit((p2 + 2*p1 + 2*p0 + 2*q0 + q1 + 4) >> 3, p0));
                set(4, limit((p1 + 2*p0 + 2*q0 + 2*q1 + q2 + 4) >> 3, q0));
                set(5, limit((p0 + q0 + q1 + q2 + 2) >> 2, q1));
                set(6, limit((p0 + q0 + q1 + 3*q2 + 2*q3 + 4) >> 3, q2));
            } else {
                let d = (9*(q0-p0) - 3*(q1-p1) + 8) >> 4;
                if d.abs() >= 10*t { continue; }
                let d = d.clamp(-t,t);
                set(3,p0+d);
                set(4,q0-d);
                if dp < threshold {
                    set(2,p1 + ((((p2+p0+1) >> 1) - p1 + d) >> 1).clamp(-(t>>1),t>>1));
                }
                if dq < threshold {
                    set(5,q1 + ((((q2+q0+1) >> 1) - q1 - d) >> 1).clamp(-(t>>1),t>>1));
                }
            }
        }
    }

    fn chroma(&self, plane: &mut [u16]) {
        let s = self.step;
        for k in 0..4 {
            let at = self.start + self.along*k;
            let [p1,p0,q0,q1] = [at-2*s,at-s,at,at+s].map(|i| plane[i] as i32);
            let d = ((4*(q0-p0) + p1 - q1 + 4) >> 3).clamp(-self.tc,self.tc);
            if !self.protect[0] { plane[at-s] = (p0+d).clamp(0,self.max) as u16; }
            if !self.protect[1] { plane[at] = (q0-d).clamp(0,self.max) as u16; }
        }
    }
}

impl PictureData {
    fn deblock(&mut self, s: &Sps, p: &Pps, direction: usize) {
        let vertical = direction == 0;
        let ctb = s.ctb as usize;
        let ctu = |x: usize,y: usize| y/ctb * s.grid().0 as usize + x/ctb;
        for plane in 0..self.planes.len() {
            let (sx,sy) = s.subsampling(plane);
            let stride = self.width/sx;
            let depth = s.depths[(plane != 0) as usize];
            let (step,along,cols,rows) = if vertical { (1,stride,stride,self.height/sy) }
                else { (stride,1,self.height/sy,stride) };
            for j in (0..rows).step_by(4) {
                for i in (8..cols).step_by(8) {
                    let (x,y) = if vertical { (i*sx,j*sy) } else { (j*sx,i*sy) };
                    let (u,v) = if vertical { (x-1,y) } else { (x,y-1) };
                    let q = self.ctus[ctu(x,y)];
                    if q.filter.off || !q.across(&self.ctus[ctu(u,v)],p) { continue; }
                    let a = self.block(u,v);
                    let b = self.block(x,y);
                    let bs = strength(a,b,direction);
                    if bs == 0 || (plane != 0 && bs != 2) { continue; }
                    let mut qp = (a.qp + b.qp + 1) >> 1;
                    if plane != 0 { qp = chroma_qp(qp + p.offsets[plane-1],s.format); }
                    let tc = TC[(qp + 2*(bs-1) + q.filter.tc).clamp(0,53) as usize] << (depth-8);
                    if tc == 0 { continue; }
                    let edge = Edge { start: i*step + j*along, step, along, tc, max: (1 << depth)-1,
                        protect: [a.unfiltered,b.unfiltered] };
                    if plane == 0 {
                        let beta = BETA[(qp + q.filter.beta).clamp(0,51) as usize] << (depth-8);
                        edge.luma(&mut self.planes[plane],beta);
                    } else { edge.chroma(&mut self.planes[plane]); }
                }
            }
        }
    }

    pub(super) fn filter(&mut self, s: &Sps, p: &Pps) {
        if self.ctus.iter().any(|c| !c.filter.off) {
            self.deblock(s,p,0);
            self.deblock(s,p,1);
        }
        let ctb = s.ctb as usize;
        for plane in 0..self.planes.len() {
            if self.ctus.iter().all(|c| c.sao[plane].kind == 0) { continue; }
            let (sx,sy) = s.subsampling(plane);
            let (width,height) = (self.width/sx,self.height/sy);
            let depth = s.depths[(plane != 0) as usize];
            let input = self.planes[plane].clone();
            let at = |x: usize,y: usize| &self.ctus[y*sy/ctb * s.grid().0 as usize + x*sx/ctb];
            for y in 0..height {
                for x in 0..width {
                    let ctu = at(x,y);
                    let sao = ctu.sao[plane];
                    if sao.kind == 0 || self.block(x*sx,y*sy).unfiltered { continue; }
                    let i = y*width + x;
                    let v = input[i] as i32;
                    let k = if sao.kind == 1 {
                        ((v >> (depth-5)) - sao.class as i32) & 31
                    } else {
                        let (dx,dy) = [(1,0),(0,1),(1,1),(1,-1)][sao.class as usize];
                        let neighbour = |dx,dy| {
                            let (u,v) = ((x as i32+dx) as usize,(y as i32+dy) as usize);
                            if u >= width || v >= height || !ctu.across(at(u,v),p) { return None; }
                            Some(input[v*width+u] as i32)
                        };
                        let (Some(a), Some(b)) = (neighbour(dx,dy),neighbour(-dx,-dy)) else { continue; };
                        match (v-a).signum() + (v-b).signum() {
                            -2 => 0, -1 => 1, 1 => 2, 2 => 3, _ => continue,
                        }
                    };
                    if k < 4 {
                        self.planes[plane][i] = (v + sao.offset[k as usize]).clamp(0,(1 << depth)-1) as u16;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        assert_eq!((BETA.iter().sum::<i32>(), TC.iter().sum::<i32>()), (1122,235));
        assert_eq!((BETA[16], TC[18]), (6,1));
        assert!(BETA.windows(2).chain(TC.windows(2)).all(|w| w[0] <= w[1]));
    }
}
