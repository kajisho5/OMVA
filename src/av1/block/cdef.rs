//! Constrained directional enhancement and horizontal upscaling (§§7.15–16).
use super::*;

fn orientation<T: Sample>(p: &Plane<T>, x: usize, y: usize, shift: u32) -> (usize,i32) {
    let mut lines = [[0i32;15];8];
    for i in 0..8 {
        for j in 0..8 {
            let v = (p.data[(y+i)*p.stride+x+j].word() >> shift) as i32-128;
            let ids = [i+j,i+j/2,i,3+i-j/2,7+i-j,3+j-i/2,j,j+i/2];
            for (line,k) in lines.iter_mut().zip(ids) { line[k] += v; }
        }
    }
    // Normalize each line by its length. All lengths divide 840.
    let mut cost = [0;8];
    let mut best = 0;
    for i in 0..8 {
        let end = [15,11,8,11][i%4];
        for j in 0..end {
            let n = match i%4 { 0 => (j+1).min(end-j),2 => 8,_ => (2*(j+1).min(end-j)).min(8) };
            cost[i] += lines[i][j]*lines[i][j]*(840/n as i32);
        }
        if cost[i] > cost[best] { best = i; }
    }
    (best,(cost[best]-cost[(best+4)%8]) >> 10)
}

const DIRECTIONS: [[(i32,i32);2];8] = [
    [(1,-1),(2,-2)],[(1,0),(2,-1)],[(1,0),(2,0)],[(1,0),(2,1)],
    [(1,1),(2,2)],[(0,1),(1,2)],[(0,1),(0,2)],[(0,1),(-1,2)],
];

// At most 12-bit samples and a primary strength of 15 << 4.
// The weighted sum fits i16 (24 * 240). Keep the lanes independent.
fn constrain(d: i16, strength: i16, shift: u32) -> i16 {
    let mag = d.wrapping_abs();
    let v = strength.wrapping_sub(mag >> shift).max(0).min(mag);
    if d < 0 { -v } else { v }
}

fn filter<const W: usize, T: Sample>(p: &Plane<T>, out: &mut [T], start_row: usize, x: usize, y: usize,
    taps: [(usize,i32,[i16;2]);3], damping: u32) {
    let taps = taps.map(|(dir,strength,weights)| {
        let shift = damping.saturating_sub(strength.max(1).ilog2());
        (DIRECTIONS[dir],strength as i16,weights,shift)
    });
    for j in y..y+(8 >> p.sy) {
        let at = j*p.stride+x;
        let center: [i16;W] = std::array::from_fn(|i| p.data[at+i].word() as i16);
        let (mut lo,mut hi,mut sums) = (center,center,[0i16;W]);
        for (offsets,strength,weights,shift) in taps {
            for ((dx,dy),weight) in offsets.into_iter().zip(weights) {
                for sign in [-1,1] {
                    let row = (j as i32+sign*dy) as usize;
                    if row >= p.h { continue; }
                    let start = x as i32+sign*dx;
                    let data = &p.data[row*p.stride..row*p.stride+p.w];
                    // Outside the plane the tap contributes zero and does
                    // not extend the clipping interval.
                    let values: [i16;W] = if start >= 0 && start as usize+W <= p.w {
                        let src = &data[start as usize..start as usize+W];
                        std::array::from_fn(|i| src[i].word() as i16)
                    } else {
                        std::array::from_fn(|i| data.get((start+i as i32) as usize).map_or(center[i],|&v| v.word() as i16))
                    };
                    for i in 0..W {
                        lo[i] = lo[i].min(values[i]);
                        hi[i] = hi[i].max(values[i]);
                        let delta = constrain(values[i].wrapping_sub(center[i]),strength,shift);
                        sums[i] = sums[i].wrapping_add(weight.wrapping_mul(delta));
                    }
                }
            }
        }
        for i in 0..W {
            let v = center[i]+((8+sums[i]-(sums[i] < 0) as i16) >> 4);
            out[at-start_row*p.stride+i] = T::clipped(v.clamp(lo[i],hi[i]) as u16);
        }
    }
}

impl<T: Sample> Data<T> {
    pub(super) fn enhance(&self, h: &Header) -> R<Vec<Vec<T>>> {
        let mut out: Vec<_> = self.planes.iter().map(|p| p.data.clone()).collect();
        let end = self.planes[0].h;
        // Each tap reads the deblocked source, including across the split.
        // Only the destination is divided into disjoint bands.
        if h.width*h.height >= 512*512 && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            let middle = end/16*8;
            let (mut top,mut bottom): (Vec<_>,Vec<_>) = self.planes.iter().zip(&mut out)
                .map(|(p,v)| v.split_at_mut((middle >> p.sy)*p.stride)).unzip();
            let done = std::thread::scope(|scope| -> R<bool> {
                let work = || self.band(h,middle,end,&mut bottom);
                if let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope,work) {
                    self.band(h,0,middle,&mut top);
                    worker.join().map_err(|_| invalid("AV1 enhancement worker failed"))?;
                    Ok(true)
                } else { Ok(false) }
            })?;
            if !done {
                self.band(h,0,middle,&mut top);
                self.band(h,middle,end,&mut bottom);
            }
        } else {
            let mut rows: Vec<_> = out.iter_mut().map(Vec::as_mut_slice).collect();
            self.band(h,0,end,&mut rows);
        }
        Ok(out)
    }

    fn band(&self, h: &Header, start: usize, end: usize, out: &mut [&mut [T]]) {
        let shift = h.format.depth-8;
        for y in (start..end).step_by(8) {
            for x in (0..self.planes[0].w).step_by(8) {
                let Some(index) = self.cdef[y/64*(self.stride/64)+x/64] else { continue; };
                let strengths = h.params.strengths[index as usize];
                if strengths == [0,0] || [(0,0),(4,0),(0,4),(4,4)].iter().all(|&(i,j)| self.info(x+i,y+j).skip) {
                    continue;
                }
                let (dir,var) = if strengths.iter().all(|v| *v < 4) { (0,0) }
                    else { orientation(&self.planes[0],x,y,shift) };
                for (k,p) in self.planes.iter().enumerate() {
                    let uv = (k > 0) as usize;
                    let v = strengths[uv] as i32;
                    if v == 0 { continue; }
                    let mut pri = (v >> 2) << shift;
                    let sec = [0,1,2,4][v as usize%4] << shift;
                    let damping = h.params.damping+shift-uv as u32;
                    let dir = if pri == 0 { 0 } else if p.sx != p.sy { [7,0,2,4,5,6,6,6][dir] } else { dir };
                    if k == 0 {
                        let scale = (var >> 6).max(1).ilog2().min(12) as i32;
                        pri = if var == 0 { 0 } else { (pri*(4+scale)+8) >> 4 };
                    }
                    if pri == 0 && sec == 0 { continue; }
                    let weights = [[4,2],[3,3]][((pri >> shift)&1) as usize];
                    let taps = [(dir,pri,weights),((dir+2)%8,sec,[2,1]),((dir+6)%8,sec,[2,1])];
                    if p.sx == 0 { filter::<8,T>(p,out[k],start >> p.sy,x,y >> p.sy,taps,damping); }
                    else { filter::<4,T>(p,out[k],start >> p.sy,x >> 1,y >> p.sy,taps,damping); }
                }
            }
        }
    }
}

pub(super) fn upscale<T: Sample>(h: &Header, p: &Plane<T>, data: &[T]) -> Vec<T> {
    let w = h.up.div_ceil(1 << p.sx) as usize;
    let n = h.width.div_ceil(1 << p.sx) as i32;
    let height = h.height.div_ceil(1 << p.sy) as usize;
    let mut out = Vec::with_capacity(w*height);
    if h.denom == 8 {
        for row in data.chunks_exact(p.stride).take(height) { out.extend_from_slice(&row[..w]); }
        return out;
    }
    let w = w as i32;
    let step = ((n << 14)+w/2)/w;
    let err = w*step-(n << 14);
    let first = ((-((w-n) << 13)+w/2)/w+128-err/2)&16383;
    for row in data.chunks_exact(p.stride).take(height) {
        for x in 0..w {
            let pos = first-16384+x*step;
            let taps = &filters::UPSCALE_FILTER[((pos >> 8)&63) as usize];
            let mut sum = 64;
            for (k,&t) in taps.iter().enumerate() {
                let i = ((pos >> 14)+k as i32-3).clamp(0,p.w as i32-1);
                sum += row[i as usize].word() as i32*t;
            }
            out.push(T::clipped((sum >> 7).clamp(0,(1 << h.format.depth)-1) as u16));
        }
    }
    out
}

#[test]
fn direction_and_contrast() {
    let mut p = Plane { top:0,w:8,h:8,sx:0,sy:0,stride:8,data:vec![127u8;64],cells:Vec::new() };
    assert_eq!(orientation(&p,0,0,0),(0,0));
    for i in 0..64 { p.data[i] = if i%8 < 4 { 0 } else { 255 }; }
    assert_eq!(orientation(&p,0,0,0).0,6);
    assert_eq!(constrain(40,8,0),0);
    assert_eq!(constrain(-2,8,0),-2);
    for taps in &filters::UPSCALE_FILTER { assert_eq!(taps.iter().sum::<i32>(),128); }
}
