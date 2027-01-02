//! Reference lists (§8.3.4) and inter prediction (§8.5.3).

use super::*;
use headers::Weight;

type Vector = [i16; 2];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Prediction {
    pub poc: i32,
    pub mv: Vector,
    long: bool,
    index: u8,
}

pub(super) type Motion = [Option<Prediction>; 2];

#[derive(Clone, Copy)]
struct Reference<'a, T> {
    pic: &'a Saved,
    planes: &'a [Vec<T>],
    long: bool,
}

#[derive(Clone)]
pub(super) struct Lists<'a, T> {
    refs: [Vec<Reference<'a, T>>; 2],
    poc: i32,
    forward: bool,
}

impl<'a, T: Sample> Lists<'a, T> {
    pub(super) fn new(s: &Sps, slice: &Slice, poc: i32, references: &'a [Arc<Slot>],
                      helpers: &Helpers) -> R<Self> {
        let mut groups: [Vec<Reference<'a, T>>; 3] = Default::default();
        let find = |target: i64, mask: i64, long| -> R<Reference<'a, T>> {
            let pic = references.iter().find(|p| p.poc as i64 & mask == target)
                .ok_or_else(|| invalid("missing HEVC reference picture"))?.get(helpers)?;
            require(pic.width == s.width as usize && pic.height == s.height as usize &&
                pic.format == s.format && pic.depths == s.depths, "incompatible HEVC reference format")?;
            let planes = T::unpack(&pic.planes).ok_or_else(|| invalid("incompatible HEVC reference depth"))?;
            Ok(Reference { pic, planes, long })
        };
        for &(delta, used) in &slice.short {
            if used { groups[(delta > 0) as usize].push(find(poc as i64 + delta as i64, -1, false)?); }
        }
        let modulus = 1i64 << s.poc_bits;
        for r in slice.long.iter().filter(|r| r.used) {
            let (msb, mask) = match r.cycle {
                Some(c) => ((poc as i64 & -modulus) - c*modulus, -1),
                None => (0, modulus - 1),
            };
            groups[2].push(find(msb + r.lsb as i64, mask, true)?);
        }
        let mut refs: [Vec<Reference<'a, T>>; 2] = Default::default();
        for (l, list) in refs.iter_mut().enumerate() {
            let order = groups[l].iter().chain(&groups[1-l]).chain(&groups[2]);
            for &i in &slice.lists[l] {
                list.push(*order.clone().nth(i).ok_or_else(|| invalid("bad reference list modification"))?);
            }
        }
        let forward = refs.iter().flatten().all(|r| r.pic.poc < poc);
        Ok(Self { refs, poc, forward })
    }

    fn prediction(&self, l: usize, index: usize, mv: Vector) -> Prediction {
        let r = self.refs[l][index];
        Prediction { poc: r.pic.poc, mv, long: r.long, index: index as u8 }
    }
}

fn scale(from: i32, p: Prediction, to: i32, target: Prediction) -> Vector {
    let d = from as i64 - p.poc as i64;
    let b = to as i64 - target.poc as i64;
    if p.long || d == b { return p.mv; }
    // Each prediction points to a different picture from its own.
    let td = d.clamp(-128, 127) as i32;
    let tb = b.clamp(-128, 127) as i32;
    let tx = (16384 + (td.abs() >> 1)) / td;
    let factor = ((tb*tx + 32) >> 6).clamp(-4096, 4095);
    p.mv.map(|v| {
        let z = factor * v as i32;
        (z.signum() * ((z.abs() + 127) >> 8)).clamp(-32768, 32767) as i16
    })
}

#[derive(Clone, Copy)]
struct Pu {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Pu {
    fn neighbours(self) -> [(usize, usize); 5] {
        let left = self.x.wrapping_sub(1);
        let top = self.y.wrapping_sub(1);
        let right = self.x + self.w;
        let bottom = self.y + self.h;
        [(left, bottom-1), (right-1, top), (right, top), (left, bottom), (left, top)]
    }
}

fn difference(c: &mut Cabac) -> R<Vector> {
    let mut diff = [c.bin(MVD)? as i32, c.bin(MVD)? as i32];
    for v in &mut diff {
        if *v != 0 { *v += c.bin(MVD+1)? as i32; }
    }
    for v in &mut diff {
        if *v == 2 {
            let extra = residual::exp_golomb(c, 1, None)?;
            require(extra <= 32766, "motion vector difference too large")?;
            *v += extra as i32;
        }
        if *v != 0 && c.bypass()? { *v = -*v; }
        require(*v < 32768, "motion vector difference out of range")?;
    }
    Ok(diff.map(|v| v as i16))
}

impl<T: Sample> Tree<'_, T> {
    fn neighbour(&self, x: usize, y: usize) -> Option<Motion> {
        if !self.available(x,y) || y >= self.data.blocks.len() / (self.data.width/4) * 4 { return None; }
        let m = self.data.block(x,y).motion;
        (m != [None; 2]).then_some(m)
    }

    fn temporal(&self, pu: Pu, l: usize, target: Prediction) -> Option<Vector> {
        let (list, index) = self.slice.collocated?;
        let pu = Pu { x: pu.x+self.origin.0, y: pu.y+self.origin.1, ..pu };
        let col = self.lists.refs[list][index].pic;
        let preferred = if self.lists.forward { l } else { 1-list };
        let at = |x: usize, y: usize| {
            let m = col.motion[y/16 * col.width.div_ceil(16) + x/16];
            let p = m[preferred].or(m[1-preferred])?;
            (p.long == target.long).then(|| scale(col.poc, p, self.lists.poc, target))
        };
        let (x, y) = (pu.x+pu.w, pu.y+pu.h);
        let ctb = self.s.ctb as usize;
        if x < col.width && y < col.height && pu.y/ctb == y/ctb {
            if let Some(v) = at(x,y) { return Some(v); }
        }
        at(pu.x+pu.w/2, pu.y+pu.h/2)
    }

    fn merge(&self, pu: Pu, exclude: Option<usize>, index: usize) -> Motion {
        let level = self.p.parallel;
        let mut neighbours = pu.neighbours().map(|(x,y)| {
            if x >> level == pu.x >> level && y >> level == pu.y >> level { None }
            else { self.neighbour(x,y) }
        });
        if let Some(i) = exclude { neighbours[i] = None; }
        let [a1,b1,b0,a0,b2] = neighbours;
        let mut candidates = Vec::with_capacity(5);
        for (m, keep) in [(a1,true), (b1,b1 != a1), (b0,b0 != b1), (a0,a0 != a1), (b2,b2 != a1 && b2 != b1)] {
            if let Some(motion) = m.filter(|_| keep && candidates.len() < 4) {
                if candidates.len() == index { return motion; }
                candidates.push(motion);
            }
        }
        let bi = self.slice.kind == 0;
        let mut temporal = [None; 2];
        for (l, entry) in temporal.iter_mut().enumerate().take(1 + bi as usize) {
            let mut p = self.lists.prediction(l, 0, [0; 2]);
            if let Some(mv) = self.temporal(pu, l, p) {
                p.mv = mv;
                *entry = Some(p);
            }
        }
        if temporal != [None; 2] {
            if candidates.len() == index { return temporal; }
            candidates.push(temporal);
        }
        let mut remaining = index - candidates.len();
        let mut num = self.lists.refs[0].len();
        if bi {
            num = num.min(self.lists.refs[1].len());
            // Table 8-7 pairs each candidate with its predecessors in both directions.
            for i in 1..candidates.len() {
                for j in 0..i {
                    for (u, v) in [(j,i), (i,j)] {
                        if let (Some(a), Some(b)) = (candidates[u][0], candidates[v][1]) {
                            if a.poc == b.poc && a.mv == b.mv { continue; }
                            if remaining == 0 { return [Some(a), Some(b)]; }
                            remaining -= 1;
                        }
                    }
                }
            }
        }
        let r = if remaining < num { remaining } else { 0 };
        [Some(self.lists.prediction(0,r,[0;2])), bi.then(|| self.lists.prediction(1,r,[0;2]))]
    }

    fn predictor(&self, pu: Pu, l: usize, target: Prediction, second: bool) -> Vector {
        let [a1,b1,b0,a0,b2] = pu.neighbours().map(|(x,y)| self.neighbour(x,y));
        let left = [a0,a1];
        let top = [b0,b1,b2];
        let find = |set: &[Option<Motion>], scaled: bool| {
            for m in set.iter().flatten() {
                for p in [m[l], m[1-l]].into_iter().flatten() {
                    if p.poc == target.poc { return Some(p.mv); }
                    if scaled && p.long == target.long {
                        return Some(scale(self.lists.poc, p, self.lists.poc, target));
                    }
                }
            }
            None
        };
        let (a,b) = if left == [None; 2] {
            (find(&top, false), find(&top, true))
        } else {
            (find(&left, false).or_else(|| find(&left, true)), find(&top, false))
        };
        let spatial = [a,b.filter(|v| a != Some(*v))];
        spatial.into_iter().flatten().chain(std::iter::from_fn(|| self.temporal(pu, l, target)).take(1))
            .nth(second as usize).unwrap_or_default()
    }

    fn explicit_motion(&mut self, pu: Pu) -> R<Motion> {
        let depth = self.data.block(pu.x,pu.y).depth;
        let direction = if self.slice.kind == 1 { 0 }
            else if pu.w + pu.h != 12 && self.c.bin(DIRECTION + depth as usize)? { 2 }
            else { self.c.bin(DIRECTION + 4)? as usize };
        let mut motion = [None; 2];
        for (l, entry) in motion.iter_mut().enumerate() {
            if direction == 1-l { continue; }
            let mut index = 0;
            while index+1 < self.lists.refs[l].len() {
                let more = if index < 2 { self.c.bin(REF + index)? } else { self.c.bypass()? };
                if !more { break; }
                index += 1;
            }
            let delta = if l == 1 && direction == 2 && self.slice.zero_l1 { [0; 2] } else { difference(&mut self.c)? };
            let second = self.c.bin(MVP)?;
            let mut p = self.lists.prediction(l, index, [0; 2]);
            let v = self.predictor(pu, l, p, second);
            p.mv = [v[0].wrapping_add(delta[0]), v[1].wrapping_add(delta[1])];
            *entry = Some(p);
        }
        Ok(motion)
    }

    pub(super) fn inter(&mut self, x: usize, y: usize, n: usize, skip: bool, lossless: bool) -> R<()> {
        let whole = Pu { x, y, w: n, h: n };
        let mut parts = [whole; 4];
        let mut count = 1;
        if !skip && !self.c.bin(PART)? {
            let horizontal = self.c.bin(PART+1)?;
            if !horizontal && n == self.s.min_cb && n > 8 && !self.c.bin(PART+2)? {
                count = 4;
                for (i, part) in parts.iter_mut().enumerate() {
                    *part = Pu { x: x+i%2*(n/2), y: y+i/2*(n/2), w: n/2, h: n/2 };
                }
            } else {
                count = 2;
                let first = if n > self.s.min_cb && self.s.amp && !self.c.bin(PART+3)? {
                    if self.c.bypass()? { n*3/4 } else { n/4 }
                } else { n/2 };
                if horizontal {
                    parts[0].h = first;
                    parts[1].y += first;
                    parts[1].h -= first;
                } else {
                    parts[0].w = first;
                    parts[1].x += first;
                    parts[1].w -= first;
                }
            }
        }
        let mut merge = false;
        for (i, &pu) in parts[..count].iter().enumerate() {
            merge = skip || self.c.bin(MERGE)?;
            let mut motion = if merge {
                let max = self.slice.merge_count;
                let idx = if max > 1 && self.c.bin(MERGE_IDX)? { 1 + self.c.unary((max-2) as u32)? as usize } else { 0 };
                if n == 8 && self.p.parallel > 2 {
                    self.merge(whole, None, idx)
                } else {
                    self.merge(pu, (count == 2 && i == 1).then_some((pu.w == n) as usize), idx)
                }
            } else { self.explicit_motion(pu)? };
            if pu.w + pu.h == 12 && motion[0].is_some() { motion[1] = None; }
            self.data.edges(pu.x, pu.y, pu.w, pu.h, false);
            self.predict(pu, motion);
            // Inter prediction never reads the current picture. Publish all
            // reconstructed planes together before any neighbouring PU runs.
            self.data.update(pu.x, pu.y, pu.w, pu.h, |b| {
                b.skip = skip;
                b.motion = motion;
                b.ready = [true; 3];
            });
        }
        if !skip && ((count == 1 && merge) || self.c.bin(ROOT)?) {
            self.transform_tree(x, y, n, 0, 0, [false; 4], Cu { split: count != 1, lossless, inter: true })?;
        }
        Ok(())
    }
}

// Equations 8-224 to 8-238 and 8-241 to 8-261. A phase of zero
// is the identity in the same fixed-point representation.
const LUMA: [[i32; 8]; 4] = [
    [0,0,0,64,0,0,0,0], [-1,4,-10,58,17,-5,1,0],
    [-1,4,-11,40,40,-11,4,-1], [0,1,-5,17,58,-10,4,-1],
];
const CHROMA_FILTER: [[i32; 4]; 8] = [
    [0,64,0,0], [-2,58,10,-2], [-4,54,16,-2], [-6,46,28,-4],
    [-4,36,36,-4], [-4,28,46,-6], [-2,16,54,-4], [-2,10,58,-2],
];

fn interpolate<T: Sample>(reference: Reference<'_, T>, plane: usize, pu: Pu, mv: Vector, sx: usize, sy: usize, shift: u32) -> Vec<i32> {
    let pic = reference.pic;
    let width = pic.width/sx;
    let height = pic.height/sy;
    let samples = &reference.planes[plane];
    let phase = |v: i16, sub: usize| -> (i32, &[i32]) {
        if plane == 0 { ((v >> 2) as i32, &LUMA[(v & 3) as usize]) }
        else {
            let c = v as i32 * 2 / sub as i32;
            (c >> 3, &CHROMA_FILTER[(c & 7) as usize])
        }
    };
    let (dx, fx) = phase(mv[0], sx);
    let (dy, fy) = phase(mv[1], sy);
    let x0 = pu.x as i32 + dx;
    let y0 = pu.y as i32 + dy;
    let centre = fx.len()/2 - 1;
    let extra = if fy[centre] == 64 { 0 } else { fy.len()-1 };
    let (first,len) = (x0 - centre as i32,pu.w + fx.len()-1);
    let inside = first >= 0 && first as usize + len <= width;
    let mut rows = Vec::with_capacity(pu.w*(pu.h+extra));
    let mut extended = Vec::new();
    for j in 0..pu.h+extra {
        let y = (y0 + j as i32 - (extra/2) as i32).clamp(0,height as i32-1) as usize;
        let row = &samples[y*width..(y+1)*width];
        // With the samples beyond the border that repeat those at the border.
        let row = if inside { &row[first as usize..][..len] } else {
            extended.clear();
            extended.extend((first..first + len as i32).map(|x| row[x.clamp(0,width as i32-1) as usize]));
            &extended
        };
        if fx[centre] == 64 {
            rows.extend(row[centre..][..pu.w].iter().map(|&v| (v.word() as i32) << shift));
        } else {
            let mut sums = [0i32; 64];
            let sums = &mut sums[..pu.w];
            // The largest absolute tap sum is 112. Even before the shifts,
            // 65535*112*112 fits i32. Avoid a per-lane overflow branch.
            for (k, &c) in fx.iter().enumerate() {
                if c == 0 { continue; }
                for (sum, &v) in sums.iter_mut().zip(&row[k..k+pu.w]) {
                    *sum = sum.wrapping_add(c.wrapping_mul(v.word() as i32));
                }
            }
            rows.extend(sums.iter().map(|sum| sum >> (6-shift)));
        }
    }
    if extra > 0 {
        for j in 0..pu.h {
            let mut sums = [0i32; 64];
            let sums = &mut sums[..pu.w];
            for (k, &c) in fy.iter().enumerate() {
                if c == 0 { continue; }
                let start = (j+k)*pu.w;
                for (sum, &v) in sums.iter_mut().zip(&rows[start..start+pu.w]) {
                    *sum = sum.wrapping_add(c.wrapping_mul(v));
                }
            }
            for (out, sum) in rows[j*pu.w..].iter_mut().zip(sums) { *out = *sum >> 6; }
        }
        rows.truncate(pu.w*pu.h);
    }
    rows
}

impl<T: Sample> Tree<'_, T> {
    // Whole-sample predictions in the picture interior need no border
    // extension. Separate the rows so that the two-list average is a
    // straight loop over contiguous slices.
    fn whole_samples(&mut self, plane: usize, part: Pu, motion: Motion, sx: usize, sy: usize) -> bool {
        let mut inputs = [None; 2];
        let stride = self.s.width as usize / sx;
        let height = self.s.height as usize / sy;
        if stride != self.data.width/sx { return false; }
        for (l, prediction) in motion.into_iter().enumerate() {
            let Some(p) = prediction else { continue; };
            let i = p.index as usize;
            if let Some(w) = self.slice.weights[l].get(i).map(|v| v[plane]) {
                if w.factor != 1 << w.denom || w.offset != 0 { return false; }
            }
            let [dx,dy] = p.mv.map(i32::from);
            if dx % (4*sx as i32) != 0 || dy % (4*sy as i32) != 0 { return false; }
            let x = (part.x + self.origin.0/sx) as i32 + dx/(4*sx as i32);
            let y = (part.y + self.origin.1/sy) as i32 + dy/(4*sy as i32);
            if x < 0 || y < 0 || x as usize + part.w > stride || y as usize + part.h > height { return false; }
            let src = &self.lists.refs[l][i].planes[plane];
            inputs[l] = Some(&src[y as usize*stride + x as usize..]);
        }
        let Some(first) = inputs[0].or(inputs[1]) else { return false; };
        let dest = &mut self.data.planes[plane][part.y*stride + part.x..];
        if let [Some(a), Some(b)] = inputs {
            for j in 0..part.h {
                let at = j*stride;
                let left = &a[at..at+part.w];
                let right = &b[at..at+part.w];
                for ((d, &x), &y) in dest[at..at+part.w].iter_mut().zip(left).zip(right) {
                    *d = T::clipped(((x.word() as u32 + y.word() as u32 + 1) >> 1) as u16);
                }
            }
        } else {
            for j in 0..part.h {
                let at = j*stride;
                dest[at..at+part.w].copy_from_slice(&first[at..at+part.w]);
            }
        }
        true
    }

    fn predict(&mut self, pu: Pu, motion: Motion) {
        for plane in 0..self.data.planes.len() {
            let (sx,sy) = self.s.subsampling(plane);
            let part = Pu { x: pu.x/sx, y: pu.y/sy, w: pu.w/sx, h: pu.h/sy };
            if self.whole_samples(plane,part,motion,sx,sy) { continue; }
            let depth = self.s.depths[(plane != 0) as usize];
            let shift = 6 - (depth-8).min(4);
            let mut sum = vec![0; part.w*part.h];
            let mut offset = 0;
            let mut log = shift;
            for (l, p) in motion.into_iter().enumerate() {
                let Some(p) = p else { continue; };
                let index = p.index as usize;
                let reference = self.lists.refs[l][index];
                let w = self.slice.weights[l].get(index).map(|v| v[plane])
                    .unwrap_or(Weight { factor: 1, offset: 0, denom: 0 });
                log = shift + w.denom;
                offset += w.offset;
                let source = Pu { x: part.x+self.origin.0/sx, y: part.y+self.origin.1/sy, ..part };
                let samples = interpolate(reference, plane, source, p.mv, sx, sy, shift);
                for (total, v) in sum.iter_mut().zip(samples) { *total += w.factor * v; }
            }
            let bi = motion.iter().all(Option::is_some);
            for v in &mut sum {
                *v = if bi { (*v + ((offset+1) << log)) >> (log+1) }
                    else { ((*v + (1 << (log-1))) >> log) + offset };
            }
            self.data.write(self.s, plane, part.x, part.y, part.w, part.h, &sum);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_phases() {
        fn check<const N: usize>(table: &[[i32; N]]) {
            for (i,row) in table.iter().enumerate() {
                assert_eq!(row.iter().sum::<i32>(), 64);
                assert!(row.iter().map(|x| x.abs()).sum::<i32>() <= 112);
                if i != 0 { assert!(row.iter().eq(table[table.len()-i].iter().rev())); }
            }
        }
        check(&LUMA);
        check(&CHROMA_FILTER);
    }

    #[test]
    fn temporal_distances() {
        let p = Prediction { mv: [-5,7], poc: 0, index: 0, long: false };
        assert_eq!(scale(2,p,1,p), [-2,3]);
        assert_eq!(scale(1,p,-2,p), [10,-14]);
        assert_eq!(scale(1,Prediction { mv: [10240,-10240], ..p },32,p), [32767,-32768]);
    }
}
