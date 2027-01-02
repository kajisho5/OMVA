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
    // 840 divided by the number of samples on each line. A line of
    // length n has magnitude at most 128*n, so all costs fit i32.
    const WEIGHT: [[i32;15];4] = [
        [840,420,280,210,168,140,120,105,120,140,168,210,280,420,840],
        [420,210,140,105,105,105,105,105,140,210,420,0,0,0,0],
        [105,105,105,105,105,105,105,105,0,0,0,0,0,0,0],
        [420,210,140,105,105,105,105,105,140,210,420,0,0,0,0],
    ];
    let mut cost = [0i32;8];
    let mut best = 0;
    for i in 0..8 {
        for (v,w) in lines[i].into_iter().zip(WEIGHT[i%4]) {
            cost[i] = cost[i].wrapping_add(v.wrapping_mul(v).wrapping_mul(w));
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
    // Within the picture every directional tap has a complete row.
    // Convert the six pairs of coordinates to strides once per block.
    let height = 8 >> p.sy;
    if x >= 2 && y >= 2 && x+W+2 <= p.w && y+height+2 <= p.h {
        let pairs = taps.map(|(offsets,strength,weights,shift)| {
            let steps = offsets.map(|(dx,dy)| dy as isize*p.stride as isize+dx as isize);
            (steps,strength,weights,shift)
        });
        for j in y..y+height {
            let at = j*p.stride+x;
            let row = &p.data[at..at+W];
            let center: [i16;W] = std::array::from_fn(|i| row[i].word() as i16);
            let (mut lo,mut hi,mut sums) = (center,center,[0i16;W]);
            for (steps,strength,weights,shift) in pairs {
                for (step,weight) in steps.into_iter().zip(weights) {
                    let a = at.wrapping_add_signed(step);
                    let b = at.wrapping_add_signed(-step);
                    let plus = &p.data[a..a+W];
                    let minus = &p.data[b..b+W];
                    for i in 0..W {
                        let u = plus[i].word() as i16;
                        let v = minus[i].word() as i16;
                        lo[i] = lo[i].min(u.min(v));
                        hi[i] = hi[i].max(u.max(v));
                        let left = constrain(u.wrapping_sub(center[i]),strength,shift);
                        let right = constrain(v.wrapping_sub(center[i]),strength,shift);
                        sums[i] = sums[i].wrapping_add(weight.wrapping_mul(left.wrapping_add(right)));
                    }
                }
            }
            let off = at-start_row*p.stride;
            let dst = &mut out[off..off+W];
            for i in 0..W {
                let adjust = (sums[i]+8+(sums[i] >> 15)) >> 4;
                dst[i] = T::clipped((center[i]+adjust).clamp(lo[i],hi[i]) as u16);
            }
        }
        return;
    }
    border::<W,T>(p,out,start_row,x,y,taps);
}

type Tap = ([(i32,i32);2],i16,[i16;2],u32);

fn border<const W: usize, T: Sample>(p: &Plane<T>, out: &mut [T], start_row: usize, x: usize, y: usize,
    taps: [Tap;3]) {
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
        let workers = if h.width*h.height < 512*512 { 1 } else {
            std::thread::available_parallelism().map_or(1,|v| v.get().min(4))
        };
        let mut rows: Vec<_> = out.iter_mut().map(Vec::as_mut_slice).collect();
        self.split_bands(h,0,end,&mut rows,workers)?;
        Ok(out)
    }

    fn split_bands(&self, h: &Header, start: usize, end: usize, rows: &mut [&mut [T]], workers: usize) -> R<()> {
        let upper = workers/2;
        let middle = start+(end-start)/8*upper/workers*8;
        if middle == start {
            self.band(h,start,end,rows);
            return Ok(());
        }
        let (mut top,mut bottom): (Vec<_>,Vec<_>) = self.planes.iter().zip(rows)
            .map(|(p,v)| v.split_at_mut(((middle-start) >> p.sy)*p.stride)).unzip();
        let done = std::thread::scope(|scope| -> R<bool> {
            let work = || self.split_bands(h,middle,end,&mut bottom,workers-upper);
            if let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope,work) {
                let first = self.split_bands(h,start,middle,&mut top,upper);
                worker.join().map_err(|_| invalid("AV1 enhancement worker failed"))??;
                first?;
                Ok(true)
            } else { Ok(false) }
        })?;
        if !done {
            self.band(h,start,middle,&mut top);
            self.band(h,middle,end,&mut bottom);
        }
        Ok(())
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

#[test]
fn paired_taps_match_individual_neighbours() {
    fn compare<const W: usize>(sx: usize,sy: usize) {
        let mut p = Plane { top:0,w:24,h:24,sx,sy,stride:32,data:vec![0u16;32*24],cells:Vec::new() };
        for depth in [8,10,12] {
            let shift = depth-8;
            for (i,v) in p.data.iter_mut().enumerate() {
                *v = (((i*13+i/7)%23+100) << shift) as u16;
            }
            for dir in 0..8 {
                for (pri,sec) in [(0,4),(5,0),(15,4),(2,1)] {
                    let taps = [(dir,pri << shift,[3,3]),((dir+2)%8,sec << shift,[2,1]),
                        ((dir+6)%8,sec << shift,[2,1])];
                    let damping: u32 = 5+shift;
                    let mut fast = p.data[4*p.stride..].to_vec();
                    let mut slow = fast.clone();
                    filter::<W,_>(&p,&mut fast,4,8,8,taps,damping);
                    let steps = taps.map(|(dir,s,w)| (DIRECTIONS[dir],s as i16,w,damping-s.max(1).ilog2()));
                    border::<W,_>(&p,&mut slow,4,8,8,steps);
                    assert_eq!(fast,slow);
                }
            }
        }
    }
    compare::<8>(0,0);
    compare::<4>(1,0);
    compare::<4>(1,1);
}
