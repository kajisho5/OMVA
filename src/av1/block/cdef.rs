//! Constrained directional enhancement and horizontal upscaling (§§7.15–16).
use super::*;

fn orientation(p: &Plane, x: usize, y: usize, shift: u32) -> (usize,i32) {
    let mut lines = [[0i32;15];8];
    for i in 0..8 {
        for j in 0..8 {
            let v = (p.data[(y+i)*p.stride+x+j] >> shift) as i32-128;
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

fn constrain(d: i32, strength: i32, damping: u32) -> i32 {
    if strength == 0 { return 0; }
    let shift = damping.saturating_sub(strength.ilog2());
    d.signum()*(strength-(d.abs() >> shift)).clamp(0,d.abs())
}

impl Data {
    pub(super) fn enhance(&self, h: &Header) -> Vec<Vec<u16>> {
        let mut out: Vec<_> = self.planes.iter().map(|p| p.data.clone()).collect();
        let shift = h.format.depth-8;
        for y in (0..self.planes[0].h).step_by(8) {
            for x in (0..self.planes[0].w).step_by(8) {
                let Some(index) = self.cdef[y/64*(self.stride/64)+x/64] else { continue; };
                let strengths = h.params.strengths[index as usize];
                if strengths == [0,0] || [(0,0),(4,0),(0,4),(4,4)].iter().all(|&(i,j)| self.info(x+i,y+j).skip) {
                    continue;
                }
                let (dir,var) = orientation(&self.planes[0],x,y,shift);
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
                    let weights = [[4,2],[3,3]][((pri >> shift)&1) as usize];
                    for j in y >> p.sy..(y+8) >> p.sy {
                        for i in x >> p.sx..(x+8) >> p.sx {
                            let at = j*p.stride+i;
                            let sample = p.data[at] as i32;
                            let (mut min,mut max,mut sum) = (sample,sample,0);
                            for (d,level,taps) in [(dir,pri,weights),((dir+2)%8,sec,[2,1]),((dir+6)%8,sec,[2,1])] {
                                for ((dx,dy),weight) in DIRECTIONS[d].into_iter().zip(taps) {
                                    for sign in [-1,1] {
                                        let u = (i as i32+sign*dx) as usize;
                                        let t = (j as i32+sign*dy) as usize;
                                        if u >= p.w || t >= p.h { continue; }
                                        let v = p.data[t*p.stride+u] as i32;
                                        min = min.min(v);
                                        max = max.max(v);
                                        sum += weight*constrain(v-sample,level,damping);
                                    }
                                }
                            }
                            out[k][at] = (sample+((8+sum-(sum < 0) as i32) >> 4)).clamp(min,max) as u16;
                        }
                    }
                }
            }
        }
        out
    }
}

pub(super) fn upscale(h: &Header, p: &Plane, data: &[u16]) -> Vec<u16> {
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
                sum += row[i as usize] as i32*t;
            }
            out.push((sum >> 7).clamp(0,(1 << h.format.depth)-1) as u16);
        }
    }
    out
}

#[test]
fn direction_and_contrast() {
    let mut p = Plane { w:8,h:8,sx:0,sy:0,stride:8,data:vec![127;64],cells:Vec::new() };
    assert_eq!(orientation(&p,0,0,0),(0,0));
    for i in 0..64 { p.data[i] = if i%8 < 4 { 0 } else { 255 }; }
    assert_eq!(orientation(&p,0,0,0).0,6);
    assert_eq!(constrain(40,8,3),0);
    assert_eq!(constrain(-2,8,3),-2);
    for taps in &filters::UPSCALE_FILTER { assert_eq!(taps.iter().sum::<i32>(),128); }
}
