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

impl<T: Sample> Tree<'_, T> {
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

fn strength(a: &Block, b: &Block, direction: usize) -> i32 {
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
    fn luma<T: Sample>(&self, plane: &mut [T], beta: i32) {
        let (s,t) = (self.step, self.tc);
        let mut lines = [[0i32; 8]; 4];
        for (k, line) in lines.iter_mut().enumerate() {
            let at = self.start + self.along*k - 4*s;
            for (i, v) in line.iter_mut().enumerate() { *v = plane[at+i*s].word() as i32; }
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
                if !self.protect[(i >= 4) as usize] { plane[at+i*s-4*s] = T::clipped(v.clamp(0,self.max) as u16); }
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

    fn chroma<T: Sample>(&self, plane: &mut [T]) {
        let s = self.step;
        for k in 0..4 {
            let at = self.start + self.along*k;
            let [p1,p0,q0,q1] = [at-2*s,at-s,at,at+s].map(|i| plane[i].word() as i32);
            let d = ((4*(q0-p0) + p1 - q1 + 4) >> 3).clamp(-self.tc,self.tc);
            if !self.protect[0] { plane[at-s] = T::clipped((p0+d).clamp(0,self.max) as u16); }
            if !self.protect[1] { plane[at] = T::clipped((q0-d).clamp(0,self.max) as u16); }
        }
    }
}

impl<T: Sample> PictureData<T> {
    fn deblock(&mut self, s: &Sps, p: &Pps, direction: usize) {
        let vertical = direction == 0;
        let ctb = s.ctb as usize;
        let ctu = |x: usize,y: usize| y/ctb * s.grid().0 as usize + x/ctb;
        for plane in 0..self.planes.len() {
            let (sx,sy) = s.subsampling(plane);
            let stride = self.width/sx;
            let depth = s.depths[(plane != 0) as usize];
            let (step,along) = if vertical { (1,stride) } else { (stride,1) };
            // Edges in one direction are eight samples apart. Their four-sample
            // neighbourhoods never overlap, so visit both grids in row order.
            let (x0, dx, y0, dy) = if vertical { (8,8,0,4) } else { (0,4,8,8) };
            for row in (y0..self.height/sy).step_by(dy) {
                let base = row*sy/4 * (self.width/4);
                for col in (x0..stride).step_by(dx) {
                    let pos = base + col*sx/4;
                    let b = &self.blocks[pos];
                    if !b.transform[direction] && !b.prediction[direction] { continue; }
                    let a = &self.blocks[pos - if vertical { 1 } else { self.width/4 }];
                    let bs = if plane == 0 { strength(a,b,direction) }
                        else if a.motion == [None; 2] || b.motion == [None; 2] { 2 }
                        else { continue; };
                    if bs == 0 { continue; }
                    let (x,y) = (col*sx,row*sy);
                    let (u,v) = if vertical { (x-1,y) } else { (x,y-1) };
                    let q = &self.ctus[ctu(x,y)];
                    if q.filter.off || !q.across(&self.ctus[ctu(u,v)],p) { continue; }
                    let mut qp = (a.qp as i32 + b.qp as i32 + 1) >> 1;
                    if plane != 0 { qp = chroma_qp(qp + p.offsets[plane-1],s.format); }
                    let tc = TC[(qp + 2*(bs-1) + q.filter.tc).clamp(0,53) as usize] << (depth-8);
                    if tc == 0 { continue; }
                    let edge = Edge { start: row*stride + col, step, along, tc, max: (1 << depth)-1,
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
        for plane in 0..self.planes.len() {
            if self.ctus.iter().all(|c| c.sao[plane].kind == 0) { continue; }
            let input = self.planes[plane].clone();
            for index in 0..self.ctus.len() {
                if self.ctus[index].sao[plane].kind != 0 { self.offset(s,p,plane,index,&input); }
            }
        }
    }

    /// Adds the sample adaptive offsets of one CTU to a plane. `input` is the plane
    /// before any of them (§8.7.3).
    fn offset(&mut self, s: &Sps, p: &Pps, plane: usize, index: usize, input: &[T]) {
        let (sx,sy) = s.subsampling(plane);
        let (width,height) = (self.width/sx,self.height/sy);
        let (columns,rows) = (s.grid().0 as usize,s.grid().1 as usize);
        let (column,row) = (index%columns,index/columns);
        let (w,h) = (s.ctb as usize/sx,s.ctb as usize/sy);
        let (left,top) = (column*w,row*h);
        let (right,bottom) = ((left+w).min(width),(top+h).min(height));
        let depth = s.depths[(plane != 0) as usize];
        let max = (1 << depth)-1;
        let ctu = self.ctus[index];
        let sao = ctu.sao[plane];
        let output = &mut self.planes[plane];
        if sao.kind == 1 {
            let mut bands = [0; 32];
            for (k, offset) in sao.offset.into_iter().enumerate() { bands[(sao.class as usize + k) & 31] = offset; }
            for y in top..bottom {
                for (out, &v) in output[y*width+left..y*width+right].iter_mut().zip(&input[y*width+left..]) {
                    *out = T::clipped((v.word() as i32 + bands[(v.word() >> (depth-5)) as usize & 31]).clamp(0,max) as u16);
                }
            }
        } else {
            let (dx,dy) = [(1,0),(0,1),(1,1),(1,-1)][sao.class as usize];
            // Whether the samples of the CTU so many columns and rows away can be used.
            let usable = |x: i32,y: i32| {
                let (u,v) = (column as i32+x,row as i32+y);
                (x,y) == (0,0) || (0..columns as i32).contains(&u) && (0..rows as i32).contains(&v)
                    && self.ctus.get(v as usize*columns + u as usize).is_some_and(|other| ctu.across(other,p))
            };
            let side = |at: i32,from: usize,to: usize| (at >= to as i32) as i32 - (at < from as i32) as i32;
            for y in top..bottom {
                let (above,below) = (side(y as i32-dy,top,bottom),side(y as i32+dy,top,bottom));
                // The samples at both ends have neighbours in other CTUs than those between them.
                for (from,to) in [(left,left+1),(left+1,right-1),(right-1,right)] {
                    let before = side(from as i32-dx,left,right);
                    let behind = side(to as i32-1+dx,left,right);
                    if from >= to || !usable(before,above) || !usable(behind,below) { continue; }
                    let start = y*width+from;
                    let row = |x: i32,y: i32| &input[(start as i32 + y*width as i32 + x) as usize..][..to-from];
                    edge_offsets(&mut output[start..][..to-from],row(0,0),row(-dx,-dy),row(dx,dy),sao.offset,max);
                }
            }
        }
        if !p.bypass && !s.pcm.as_ref().is_some_and(|pcm| pcm.unfiltered) { return; }
        // Blocks that keep their samples.
        for y in (top..bottom).step_by(4/sy) {
            for x in (left..right).step_by(4/sx) {
                if !self.blocks[y*sy/4 * (self.width/4) + x*sx/4].unfiltered { continue; }
                for at in (y..y+4/sy).map(|y| y*width+x) {
                    self.planes[plane][at..at+4/sx].copy_from_slice(&input[at..at+4/sx]);
                }
            }
        }
    }
}

/// Each sample gets the offset for its relation to the two neighbours `a` and `b` (Table 8-13).
fn edge_offsets<T: Sample>(output: &mut [T], input: &[T], a: &[T], b: &[T], offsets: [i32; 4], max: i32) {
    let sign = |v: T,other: T| (v > other) as i32 - (v < other) as i32;
    for (((out, &v), &a), &b) in output.iter_mut().zip(input).zip(a).zip(b) {
        let relation = sign(v,a) + sign(v,b);
        let mut offset = 0;
        for (k, value) in [-2,-1,1,2].into_iter().zip(offsets) { offset |= if relation == k { value } else { 0 }; }
        *out = T::clipped((v.word() as i32 + offset).clamp(0,max) as u16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every sample by itself, as §8.7.3 has it.
    fn offset_by_the_text(data: &PictureData, s: &Sps, p: &Pps, plane: usize, (x, y): (usize, usize)) -> u16 {
        let (sx, sy) = s.subsampling(plane);
        let (width, height) = (data.width / sx, data.height / sy);
        let at = |x: usize, y: usize| data.planes[plane][y * width + x] as i32;
        let index = |x: usize, y: usize| y * sy / s.ctb as usize * s.grid().0 as usize + x * sx / s.ctb as usize;
        let (here, sample) = (index(x, y), at(x, y));
        let (ctu, depth) = (&data.ctus[here], s.depths[(plane != 0) as usize]);
        let sao = ctu.sao[plane];
        let offset = match sao.kind {
            0 => 0,
            _ if data.blocks[y * sy / 4 * (data.width / 4) + x * sx / 4].unfiltered => 0,
            1 => (0..4).find(|k| (k + sao.class as i32) % 32 == sample >> (depth - 5)).map_or(0, |k| sao.offset[k as usize]),
            _ => {
                let (dx, dy) = [(1, 0), (0, 1), (1, 1), (-1, 1)][sao.class as usize];
                let sign = |side: i32| {
                    let (u, v) = (x.checked_add_signed((side * dx) as isize)?, y.checked_add_signed((side * dy) as isize)?);
                    let there = (u < width && v < height).then(|| index(u, v))?;
                    let other = &data.ctus[there];
                    // The later of the two slices decides.
                    let is_open = other.slice == ctu.slice || if here > there { ctu.across } else { other.across };
                    (is_open && (other.tile == ctu.tile || p.across_tiles)).then(|| (sample - at(u, v)).signum())
                };
                match sign(-1).zip(sign(1)).map(|(a, b)| a + b) {
                    Some(-2) => sao.offset[0],
                    Some(-1) => sao.offset[1],
                    Some(1) => sao.offset[2],
                    Some(2) => sao.offset[3],
                    _ => 0,
                }
            }
        };
        (sample + offset).clamp(0, (1 << depth) - 1) as u16
    }

    #[test]
    fn offsets_are_those_of_the_text() {
        let mut random = crate::test_files::Random(5);
        for round in 0..300 {
            let (format, depth) = (1 + random.below(3) as u32, 8 + 2 * random.below(3) as u32);
            let decoder = crate::hevc::tests::decoder(|s| {
                (s.ctb, s.format, s.depths) = (16, format, [depth; 2]);
                (s.width, s.height) = (8 * (1 + random.below(7) as u32), 8 * (1 + random.below(7) as u32));
            });
            let s = &decoder.sps[&0];
            let mut p = Pps::default();
            (p.bypass, p.across_tiles) = (true, round % 2 == 0);
            let mut data = PictureData::new(s);
            let (columns, rows) = s.grid();
            for row in 0..rows { data.row(s, (row * s.ctb) as usize).unwrap(); }
            // Few values, so that neighbours are equal often enough.
            let top = random.below(1 << depth);
            for v in data.planes.iter_mut().flatten() { *v = (top + random.below(4) * 9).min((1 << depth) - 1) as u16; }
            for block in &mut data.blocks { block.unfiltered = random.below(4) == 0; }
            let (mut slice, mut tile) = (0, 0);
            data.ctus = (0..columns * rows).map(|_| {
                slice += (random.below(3) == 0) as usize;
                tile += (random.below(5) == 0) as usize;
                let sao = [(); 3].map(|_| Sao {
                    kind: random.below(3) as u8,
                    class: random.below(4) as u8,
                    offset: [(); 4].map(|_| random.below(63) as i32 - 31),
                });
                Ctu { slice, tile, across: false, filter: Filter { off: true, ..Filter::default() }, sao }
            }).collect();
            for i in 0..data.ctus.len() {
                // One value for a whole slice.
                data.ctus[i].across = (data.ctus[i].slice * 7 + round) % 3 != 0;
                for sao in data.ctus[i].sao.iter_mut().filter(|sao| sao.kind == 1) { sao.class = random.below(32) as u8; }
            }
            let expected: Vec<Vec<u16>> = (0..3).map(|plane| {
                let (sx, sy) = s.subsampling(plane);
                let (width, height) = (data.width / sx, data.height / sy);
                (0..width * height).map(|i| offset_by_the_text(&data, s, &p, plane, (i % width, i / width))).collect()
            }).collect();
            data.filter(s, &p);
            assert!(data.planes == expected, "round {round}");
        }
    }

    #[test]
    fn thresholds() {
        assert_eq!((BETA.iter().sum::<i32>(), TC.iter().sum::<i32>()), (1122,235));
        assert_eq!((BETA[16], TC[18]), (6,1));
        assert!(BETA.windows(2).chain(TC.windows(2)).all(|w| w[0] <= w[1]));
    }
}
