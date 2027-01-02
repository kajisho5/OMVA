//! Constrained directional enhancement and horizontal upscaling (§§7.15–16).
use super::*;

fn orientation<T: Sample>(p: &Plane<T>, x: usize, y: usize, shift: u32) -> (usize,i32) {
    // Accumulate contiguous groups of eight diagonals. For the four
    // half-slope directions, adjacent columns or rows share a line.
    // Each partial sum has at most eight terms in [-128,127].
    fn add<const N: usize>(line: &mut [i16;15], offset: usize, values: [i16;N]) {
        let dst = &mut line[offset..offset+N];
        for j in 0..N { dst[j] = dst[j].wrapping_add(values[j]); }
    }
    let mut lines = [[0i16;15];8];
    let mut prev = [0i16;8];
    for i in 0..8 {
        let at = (y+i)*p.stride+x;
        let row = &p.data[at..at+8];
        let v: [i16;8] = std::array::from_fn(|j| (row[j].word().wrapping_shr(shift) as i16).wrapping_sub(128));
        let pairs: [i16;4] = std::array::from_fn(|j| v[2*j].wrapping_add(v[2*j+1]));
        add(&mut lines[0],i,v);
        add(&mut lines[4],i,std::array::from_fn::<_,8,_>(|j| v[7-j]));
        add(&mut lines[1],i,pairs);
        add(&mut lines[3],i,std::array::from_fn::<_,4,_>(|j| pairs[3-j]));
        lines[2][i] = pairs.into_iter().fold(0i16,i16::wrapping_add);
        if i%2 == 0 { prev = v; } else {
            let cols: [i16;8] = std::array::from_fn(|j| v[j].wrapping_add(prev[j]));
            add(&mut lines[5],3-i/2,cols);
            add(&mut lines[6],0,cols);
            add(&mut lines[7],i/2,cols);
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
            let v = i32::from(v);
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
    // A sign mask applies the same conditional negation before and
    // after constraining the magnitude. The shift is at most 6+4.
    let sign = d >> 15;
    let mag = (d ^ sign).wrapping_sub(sign);
    let v = strength.wrapping_sub(mag.wrapping_shr(shift)).max(0).min(mag);
    (v ^ sign).wrapping_sub(sign)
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
        // Include both rows and columns of the halo. A constant centre
        // alone says nothing about the samples just across its edges.
        // The destination starts as a copy of the source.
        let base = (y-2)*p.stride+x-2;
        let first = p.data[base].word();
        if (0..height+4).all(|j| {
            let at = base+j*p.stride;
            let row = &p.data[at..at+W+4];
            (0..W+4).fold(0,|diff,i| diff | (row[i].word()^first)) == 0
        }) { return; }
        let pairs = taps.map(|(offsets,strength,weights,shift)| {
            let steps = offsets.map(|(dx,dy)| dy as isize*p.stride as isize+dx as isize);
            (steps,strength,weights,shift)
        });
        // Each iteration processes eight samples. Join two chroma rows
        // for subsampled planes to keep exactly the same lane arithmetic.
        let load = |at: usize| -> [i16;8] {
            let top = &p.data[at..at+W];
            if W == 8 { return std::array::from_fn(|i| top[i].word() as i16); }
            let next = at+p.stride;
            let bottom = &p.data[next..next+W];
            std::array::from_fn(|i| if i < W { top[i].word() as i16 } else { bottom[i-W].word() as i16 })
        };
        for j in (y..y+height).step_by(8/W) {
            let at = j*p.stride+x;
            let center = load(at);
            let (mut lo,mut hi,mut sums) = (center,center,[0i16;8]);
            for (steps,strength,weights,shift) in pairs {
                // Primary and secondary weights each sum to 12. When
                // only one is present, the adjustment divided by 16
                // stays inside the active neighbours' range already.
                if strength == 0 { continue; }
                for (step,weight) in steps.into_iter().zip(weights) {
                    let plus = load(at.wrapping_add_signed(step));
                    let minus = load(at.wrapping_sub_signed(step));
                    for i in 0..8 {
                        let u = plus[i];
                        let v = minus[i];
                        lo[i] = lo[i].min(u.min(v));
                        hi[i] = hi[i].max(u.max(v));
                        let left = constrain(u.wrapping_sub(center[i]),strength,shift);
                        let right = constrain(v.wrapping_sub(center[i]),strength,shift);
                        sums[i] = sums[i].wrapping_add(weight.wrapping_mul(left.wrapping_add(right)));
                    }
                }
            }
            let off = at-start_row*p.stride;
            let dst: [T;8] = std::array::from_fn(|i| {
                let adjust = sums[i].wrapping_add(8).wrapping_add(sums[i] >> 15) >> 4;
                T::clipped(center[i].wrapping_add(adjust).max(lo[i]).min(hi[i]) as u16)
            });
            out[off..off+W].copy_from_slice(&dst[..W]);
            if W == 4 {
                let next = off+p.stride;
                out[next..next+4].copy_from_slice(&dst[4..]);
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
            let v = center[i].wrapping_add(sums[i].wrapping_add(8).wrapping_add(sums[i] >> 15) >> 4);
            out[at-start_row*p.stride+i] = T::clipped(v.max(lo[i]).min(hi[i]) as u16);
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
    // Give each line in the selected direction its own constant value.
    // Only that direction then has zero residual within all its lines.
    for d in 0..8 {
        for i in 0..8 {
            for j in 0..8 {
                let line = [i+j,i+j/2,i,3+i-j/2,7+i-j,3+j-i/2,j,j+i/2][d];
                p.data[i*8+j] = (61*line) as u8;
            }
        }
        assert_eq!(orientation(&p,0,0,0).0,d);
    }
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
