//! Adaptive loop filtering (§8.8.5). All four directions are measured
//! on the SAO output. Cross-component filtering also needs that luma.
use super::*;
use adaptation::Filter;
use filter::Boundaries;

mod fixed;
const PERM: [[usize;12];4] = [
    [0,1,2,3,4,5,6,7,8,9,10,11], [9,4,10,8,1,5,11,7,3,0,2,6],
    [0,3,2,1,8,7,6,5,4,9,10,11], [9,8,10,4,3,7,11,5,1,0,2,6],
];
const LUMA: [(i32,i32);12] = [(0,3),(1,2),(0,2),(-1,2),(2,1),(1,1),(0,1),(-1,1),(-2,1),(3,0),(2,0),(1,0)];
const CHROMA: [(i32,i32);6] = [(0,2),(1,1),(0,1),(-1,1),(2,0),(1,0)];

struct Window<'a> {
    data: &'a [u16], stride: usize, lo: [i32;2], hi: [i32;2],
    start: [i32;2], end: [i32;2], diagonal: [bool;2],
}

impl Window<'_> {
    fn sample(&self, x: i32, y: i32) -> i32 {
        let y = y.clamp(self.lo[1],self.hi[1]);
        let mut x = x.clamp(self.lo[0],self.hi[0]);
        if self.diagonal[0] && x < self.start[0] && y < self.start[1] { x = self.start[0]; }
        if self.diagonal[1] && x > self.end[0] && y > self.end[1] { x = self.end[0]; }
        self.data[y as usize*self.stride+x as usize] as i32
    }

    fn cross(&self, pos: (i32,i32), distance: i32, depth: u32, coeff: [i32;7], chroma: u16) -> u16 {
        let (x,y) = pos;
        let a = distance.min(1);
        let b = distance.min(2);
        let taps = [(0,-a),(-1,0),(1,0),(-1,a),(0,a),(1,a),(0,b)];
        let curr = self.sample(x,y);
        let sum = taps.into_iter().zip(coeff).map(|((i,j),c)| (self.sample(x+i,y+j)-curr)*c).sum::<i32>();
        let limit = 1<<(depth-1);
        (chroma as i32+((sum+64)>>7).clamp(-limit,limit-1)).clamp(0,2*limit-1) as u16
    }
}

// A 4×4 classification region and its three-sample halo. Reuse
// boundary extension across the Laplacians and the symmetric taps.
struct Patch([[i32;10];10]);

impl Patch {
    fn new(window: &Window<'_>, x: i32, y: i32, luma: bool) -> Self {
        let mut patch = Self([[0;10];10]);
        let range = if luma { 0..10 } else { 1..7 };
        for j in range.clone() {
            for i in range.clone() {
                patch.0[j][i] = window.sample(x+i as i32-3,y+j as i32-3);
            }
        }
        patch
    }

    fn at(&self, x: i32, y: i32) -> i32 {
        self.0[y as usize][x as usize]
    }

    fn classify(&self, remaining: i32, depth: u32) -> (usize,usize) {
        let (min,max,scale) = match remaining { 8 => (-2,3,3),4 => (0,5,3),_ => (-2,5,2) };
        let mut sums = [0i64;4];
        for j in min..=max {
            for i in (-2+(j&1)..=5).step_by(2) {
                let (u,v) = (3+i,3+j);
                let mid = self.at(u,v)*2;
                for (sum,(dx,dy)) in sums.iter_mut().zip([(1,0),(0,1),(1,1),(-1,1)]) {
                    *sum += (mid-self.at(u+dx,v+dy)-self.at(u-dx,v-dy)).abs() as i64;
                }
            }
        }
        class(sums,depth,scale)
    }

    fn filtered<const N: usize>(&self, y: i32, distance: i32, depth: u32, f: Filter, perm: usize) -> [u16;N] {
        let curr: [i32;N] = std::array::from_fn(|i| self.at(3+i as i32,y));
        let taps: &[_] = if N == 4 { &LUMA } else { &CHROMA };
        let mut sum = [0;N];
        for (i,&(dx,dy)) in taps.iter().enumerate() {
            let j = PERM[perm][i];
            if f.coeff[j] == 0 { continue; }
            let limit = 1<<(depth-[0,3,5,7][f.clip[j] as usize]);
            let dy = dy.min(distance);
            let upper = &self.0[(y-dy) as usize][(3-dx) as usize..][..N];
            let lower = &self.0[(y+dy) as usize][(3+dx) as usize..][..N];
            for k in 0..N {
                let a = (upper[k]-curr[k]).clamp(-limit,limit);
                let b = (lower[k]-curr[k]).clamp(-limit,limit);
                sum[k] += f.coeff[j]*(a+b);
            }
        }
        let shift = if distance == 0 { 10 } else { 7 };
        std::array::from_fn(|k| (curr[k]+((sum[k]+(1<<(shift-1)))>>shift)).clamp(0,(1<<depth)-1) as u16)
    }
}

fn class([h,v,a,b]: [i64;4], depth: u32, scale: i64) -> (usize,usize) {
    let (hv1,hv0,hv) = if v > h { (v,h,1) } else { (h,v,3) };
    let (d1,d0,d) = if a > b { (a,b,0) } else { (b,a,2) };
    let (hi,lo,first,second) = if d1*hv0 > hv1*d0 { (d1,d0,d,hv) } else { (hv1,hv0,hv,d) };
    let strength = if hi*2 > 9*lo { 2 } else { (hi > 2*lo) as usize };
    let activity = (((h+v)*scale)>>(depth-1)).min(15) as usize;
    let mut index = [0,1,2,2,2,2,2,3,3,3,3,3,3,3,3,4][activity];
    if strength != 0 { index += (2*(first&1)+strength)*5; }
    (index,[0,1,0,2,2,3,1,3][first*2+(second>>1)])
}

fn distance(y: i32, boundary: i32) -> i32 {
    if y < boundary { boundary-1-y } else { y-boundary }
}

impl Boundaries<'_> {
    fn window<'a>(&self, data: &'a [u16], pos: [i32;2], sub: [i32;2], offset: i32) -> Window<'a> {
        let size = 1<<self.s.ctu;
        let mut start = pos.map(|v| v/size*size);
        let mut end = start.map(|v| v+size);
        let mut lo = [0;2];
        let mut hi = [self.p.w as i32,self.p.h as i32];
        let addr = self.addr(pos[0] as usize,pos[1] as usize);
        let stride = self.p.layout.stride as usize;
        let mut diagonal = [false;2];
        if !self.p.layout.slice_filter {
            let slice = self.units[addr].slice;
            if start[0] > 0 && start[1] > 0 { diagonal[0] = self.units[addr-stride-1].slice != slice; }
            if end[0] < hi[0] && end[1] < hi[1] { diagonal[1] = self.units[addr+stride+1].slice != slice; }
        }
        for i in 0..2 {
            let step = [1,stride][i];
            if start[i] > 0 && !self.across(addr,addr-step) { lo[i] = start[i]; }
            if end[i] < hi[i] && !self.across(addr,addr+step) { hi[i] = end[i]; }
            let mut limit = |edge:i32| {
                if pos[i] < edge { hi[i] = hi[i].min(edge); }
                else { lo[i] = lo[i].max(edge); }
            };
            for &v in &self.h.edges[i] { limit(v as i32); }
            if i == 1 { limit(end[i]-offset); }
            lo[i] /= sub[i];
            hi[i] = hi[i]/sub[i]-1;
            start[i] /= sub[i];
            end[i] = end[i]/sub[i]-1;
        }
        Window { data,stride:self.p.w as usize/sub[0] as usize,lo,hi,start,end,diagonal }
    }

    pub(super) fn alf(&self, planes: &mut [Vec<u16>], sub: (usize,usize), aps: &Adaptation) -> R<()> {
        let size = 1<<self.s.ctu;
        let depth = self.s.depth;
        let cols = self.p.layout.stride as i32;
        let height = self.p.h as i32;
        let width = self.p.w as i32;
        // Finish chroma before overwriting any luma.
        for k in (0..planes.len()).rev() {
            if self.units.iter().all(|u| u.alf[k].is_none() && (k == 0 || u.cc[k-1] == 0)) { continue; }
            let (before,rest) = planes.split_at_mut(k);
            let src = rest[0].clone();
            let (sx,sy) = if k == 0 { (1,1) } else { (sub.0 as i32,sub.1 as i32) };
            let row = (size/sy*(width/sx)) as usize;
            filter::bands(&mut rest[0],&src,row,|first,dst| {
                let start = first*cols as usize;
                let base = first*row;
                let count = dst.len().div_ceil(row)*cols as usize;
                for (i,ctb) in self.units[start..start+count].iter().enumerate() {
                    let addr = start+i;
                    let a = &self.a.slices[ctb.slice-1].alf;
                    let left = addr as i32%cols*size;
                    let top = addr as i32/cols*size;
                    let right = (left+size).min(width);
                    let bottom = top+size;
                    let line = if bottom <= height { bottom } else { i32::MAX/2 };
                    if let Some(id) = ctb.alf[k] {
                        let step = if k == 0 { 4 } else { 2 };
                        let offset = if k == 0 { 4 } else { 2*sy };
                        let bank = if k > 0 {
                            Some(&aps.filter(a.chroma[k-1].ok_or_else(|| bad("VVC missing chroma ALF index"))?)?.chroma)
                        } else if id >= 16 { Some(&aps.filter(id-16)?.luma) } else { None };
                        for y in (top/sy..bottom.min(height)/sy).step_by(step) {
                            for x in (left/sx..right/sx).step_by(step) {
                                let window = self.window(&src,[x*sx,y*sy],[sx,sy],offset);
                                let patch = Patch::new(&window,x,y,k == 0);
                                let (class,perm) = if k == 0 { patch.classify(line-y,depth) } else { (id,0) };
                                let filter = if let Some(bank) = bank {
                                    *bank.get(class).ok_or_else(|| bad("VVC adaptive filter class out of range"))?
                                } else { Filter { coeff:fixed::FIXED[fixed::MAP[id][class]],clip:[0;12] } };
                                for j in y..y+step as i32 {
                                    let d = distance(j,(line-offset)/sy);
                                    let at = j as usize*window.stride+x as usize-base;
                                    if k == 0 {
                                        dst[at..at+4].copy_from_slice(&patch.filtered::<4>(j-y+3,d,depth,filter,perm));
                                    } else {
                                        dst[at..at+2].copy_from_slice(&patch.filtered::<2>(j-y+3,d,depth,filter,perm));
                                    }
                                }
                            }
                        }
                    }
                    if k == 0 || ctb.cc[k-1] == 0 { continue; }
                    let id = a.cc[k-1].ok_or_else(|| bad("VVC missing cross-component ALF index"))?;
                    let coeff = *aps.filter(id)?.cc[k-1].get(ctb.cc[k-1]-1).ok_or_else(|| bad("VVC cross-component ALF index out of range"))?;
                    for y in (top..bottom.min(height)).step_by(sy as usize) {
                        if sy == 1 && matches!(bottom-y,3|4) { continue; }
                        for x in (left..right).step_by(sx as usize) {
                            let window = self.window(&before[0],[x,y],[1,1],4);
                            let at = (y/sy*(width/sx)+x/sx) as usize;
                            dst[at-base] = window.cross((x,y),distance(y,line-4),depth,coeff,dst[at-base]);
                        }
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[test]
fn high_depth_direction_products() {
    // Equation (1475) compares 9,000,000,000 with 3,000,000,000.
    assert_eq!(class([100000,45000,200000,30000],16,2),(13,1));
}

#[test]
fn filter_classes_and_permutations() {
    assert_eq!(class([0;4],10,2),(0,3));
    assert_eq!(class([0,10000,0,0],10,2),(24,2));
    assert_eq!(class([10000,0,0,0],10,2),(24,3));
    for mut p in PERM {
        p.sort_unstable();
        assert_eq!(p,PERM[0]);
    }
    assert!(fixed::MAP.iter().flatten().all(|&v| v < 64));
    assert_eq!(fixed::FIXED[0].iter().sum::<i32>(),8);
}

#[test]
fn extend_before_classification() {
    let data: Vec<u16> = (0..64).collect();
    let w = Window { data:&data,stride:8,lo:[0,0],hi:[7,7],start:[4,4],end:[7,7],diagonal:[true,false] };
    let p = Patch::new(&w,4,4,true);
    assert_eq!(p.at(0,0),12);
    assert_eq!(p.at(9,9),63);
    assert_eq!(p.at(2,3),35);
    let p = Patch::new(&w,6,6,false);
    assert_eq!(p.at(1,1),36);
    assert_eq!(p.at(6,6),63);
}
