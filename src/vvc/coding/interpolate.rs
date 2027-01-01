//! Fractional reference samples, resampling and weighted prediction
//! (§§8.5.6.3, 8.5.6.6). Keep the extra precision through blending.
use super::*;
use taps::*;
mod refine;

#[derive(Clone,Copy)]
struct Axis {
    ratio: i32, origin: i32, low: i32, high: i32, wrap: i32,
    pad: Option<(i32,i32)>,
}

impl Axis {
    fn coordinate(&self, i: usize, bits: u32) -> i32 {
        let pos = self.origin+i as i32*((self.ratio+8)>>4);
        (pos+(1<<(9-bits)))>>(10-bits)
    }

    fn index(&self, mut x: i32) -> usize {
        if let Some((a,b)) = self.pad { x = x.clamp(a,b); }
        if x < 0 { x += self.wrap; } else if x > self.high { x -= self.wrap; }
        x.clamp(self.low,self.high) as usize
    }

    fn filter(&self, frac: usize, luma: bool, half: bool, affine: bool) -> &'static [i32] {
        let level = (self.ratio > 20480) as usize+(self.ratio > 28672) as usize;
        if !luma { return &[&T33,&T34,&T35][level][frac]; }
        if half && !affine && self.ratio == 16384 && frac == 8 { return &HALF; }
        &[&T27,&T28,&T29,&T30,&T31,&T32][level+3*affine as usize][frac]
    }
}

struct Source<'a> {
    plane: &'a [u16], stride: usize, axes: [Axis;2],
    luma: bool, half: bool, affine: bool, depth: u32,
}

impl Source<'_> {
    fn interpolate(&self, w: usize, h: usize) -> Vec<i32> {
        let mut result = vec![0;w*h];
        let [hor,ver] = self.axes;
        let bits = if self.luma { 4 } else { 5 };
        let centre = if self.luma { 3 } else { 1 };
        let shift = (self.depth-8).min(4);
        // At integer displacement the phase-zero filters are impulses.
        // Copy entire rows when the block needs no edge extension.
        if w > 0 && hor.ratio == 16384 && ver.ratio == 16384 {
            let x = hor.coordinate(0,bits);
            let y = ver.coordinate(0,bits);
            if (x|y)&((1<<bits)-1) == 0 {
                let (x,y) = (x>>bits,y>>bits);
                let last = x+w as i32-1;
                let direct = x >= hor.low && last <= hor.high && hor.pad.is_none_or(|(a,b)| a <= x && last <= b);
                for (j,row) in result.chunks_exact_mut(w).enumerate() {
                    let offset = ver.index(y+j as i32)*self.stride;
                    let samples = &self.plane[offset..offset+self.stride];
                    if direct {
                        for (v,&s) in row.iter_mut().zip(&samples[x as usize..]) {
                            *v = (s as i32)<<(6-shift);
                        }
                    } else {
                        for (i,v) in row.iter_mut().enumerate() {
                            *v = (samples[hor.index(x+i as i32)] as i32)<<(6-shift);
                        }
                    }
                }
                return result;
            }
        }
        let mut cols = Vec::with_capacity(w);
        for x in 0..w {
            let u = hor.coordinate(x,bits);
            let frac = (u&((1<<bits)-1)) as usize;
            let f = hor.filter(frac,self.luma,self.half,self.affine);
            let indices: [usize;8] = std::array::from_fn(|j| hor.index((u>>bits)-centre+j as i32));
            cols.push((f,indices,frac == 0 && hor.ratio <= 20480));
        }
        let mut lines = vec![0;8*w];
        let mut tags = [usize::MAX;8];
        for y in 0..h {
            let v = ver.coordinate(y,bits);
            let frac = (v&((1<<bits)-1)) as usize;
            let f = ver.filter(frac,self.luma,self.half,self.affine);
            let row = &mut result[y*w..(y+1)*w];
            for (j,&c) in f.iter().enumerate() {
                if c == 0 { continue; }
                let iy = ver.index((v>>bits)-centre+j as i32);
                let slot = iy%8;
                let line = &mut lines[slot*w..(slot+1)*w];
                if tags[slot] != iy {
                    tags[slot] = iy;
                    let samples = &self.plane[iy*self.stride..(iy+1)*self.stride];
                    for (dst,&(filter,idx,direct)) in line.iter_mut().zip(&cols) {
                        *dst = if direct { (samples[idx[centre as usize]] as i32)<<(6-shift) }
                            else { filter.iter().zip(idx).map(|(&a,i)| a*samples[i] as i32).sum::<i32>()>>shift };
                    }
                }
                for (d,&a) in row.iter_mut().zip(line.iter()) { *d += c*a; }
            }
            for d in row { *d >>= 6; }
        }
        result
    }
}

impl Coding<'_,'_> {
    fn source(&self, r: Rect, m: Motion, list: usize, k: usize, affine: bool) -> R<Source<'_>> {
        let reference = self.reference(list,m.refs[list] as usize-1)?;
        let f = &reference.frame;
        check(f.depths[0] == self.s.depth && f.chroma_format == self.s.format,"incompatible VVC reference format")?;
        let area = self.s.sub.areas[self.sh.sub];
        let scaled = self.p.w != f.width || self.p.h != f.height || self.p.scale != reference.scale;
        check(!scaled || self.s.resample,"VVC reference scaling disabled")?;
        let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
        let axis = |i:usize,sub:usize,start:usize,len:u32,ref_len:u32,off:u32,size:u32| -> R<Axis> {
            let a = &self.p.scale[2*i..];
            let b = &reference.scale[2*i..];
            let cur = len as i64-a[0] as i64-a[1] as i64;
            let prev = ref_len as i64-b[0] as i64-b[1] as i64;
            check(cur <= prev*2 && prev <= cur*8,"invalid VVC scaling ratio")?;
            let ratio = ((prev<<14)+cur/2)/cur;
            let sub = sub as i64;
            let mv = m.mv[list][i] as i64;
            let origin = ((start as i64-a[0] as i64)*16+mv)*2/sub;
            let add = if k > 0 && !self.s.tools.collocated[i] { 8*(ratio-16384) } else { 0 };
            let v = origin*ratio+add;
            let origin = v.signum()*((v.abs()+256)>>9)+(b[0] as i64*1024)/sub;
            let origin = i32::try_from(origin).map_err(|_| bad("VVC reference position overflow"))?;
            let (lo,hi) = if area.separate && self.s.sub.areas.len() > 1 {
                (off<<self.s.ctu,((off+size)<<self.s.ctu).min(ref_len))
            } else { (0,ref_len) };
            check(lo < hi,"VVC reference outside subpicture")?;
            Ok(Axis { pad:None,ratio:ratio as i32,origin,low:(lo as i64/sub) as i32,high:((hi-1) as i64/sub) as i32,
                wrap:if i == 0 && !scaled { (self.p.wrap as i64/sub) as i32 } else { 0 } })
        };
        let hor = axis(0,sx,r.x,self.p.w,f.width,area.x,area.w)?;
        let ver = axis(1,sy,r.y,self.p.h,f.height,area.y,area.h)?;
        Ok(Source { plane:&f.planes[k],stride:f.width as usize/sx,axes:[hor,ver],luma:k==0,
            half:m.half,affine,depth:self.s.depth })
    }

    fn combine_inter(&self, m: Motion, k: usize, samples: [Vec<i32>;2]) -> Vec<i32> {
        let depth = self.s.depth;
        let max = (1<<depth)-1;
        let shift = 6-(depth-8).min(4);
        let weighted = m.bcw == 0 && if self.sh.kind == 1 { self.p.wp } else { self.p.bipred };
        let [a,b] = [0,1].map(|i| {
            let index = m.refs[i].checked_sub(1)?;
            self.sh.weights.0[i].get(index as usize).map(|row| row[k])
        });
        let [mut x,y] = samples;
        if m.refs[0] == 0 || m.refs[1] == 0 {
            if x.is_empty() { x = y; }
            let w = a.or(b).filter(|v| weighted && v.coded);
            let (factor,offset,n) = w.map_or((1,0,shift),|v| (v.factor,v.offset<<(depth-8),shift+v.shift));
            for v in &mut x { *v = (((*v*factor+(1<<(n-1)))>>n)+offset).clamp(0,max); }
        } else if weighted && (a.is_some_and(|v| v.coded) || b.is_some_and(|v| v.coded)) {
            let denom = a.or(b).map_or(0,|v| v.shift);
            let n = denom+shift;
            let [u,v] = [a,b].map(|w| w.map_or(1<<denom,|c| c.factor));
            let offset = (a.unwrap_or_default().offset+b.unwrap_or_default().offset)<<(depth-8);
            for (p,q) in x.iter_mut().zip(y) {
                *p = ((*p*u+q*v+((offset+1)<<n))>>(n+1)).clamp(0,max);
            }
        } else {
            let weight = [4,5,3,10,-2][m.bcw];
            for (p,q) in x.iter_mut().zip(y) {
                *p = (((8-weight)* *p+weight*q+(4<<shift))>>(shift+3)).clamp(0,max);
            }
        }
        x
    }

    pub(super) fn predict_inter(&self, r: Rect, m: Motion, chroma: bool) -> R<Vec<Vec<i32>>> {
        let mut out = Vec::new();
        for k in 0..if chroma { 3 } else { 1 } {
            let rect = if k == 0 { r } else { r.plane(self.sub) };
            let mut data = [Vec::new(),Vec::new()];
            for (list,plane) in data.iter_mut().enumerate() {
                if m.refs[list] > 0 {
                    *plane = self.source(r,m,list,k,false)?.interpolate(rect.w,rect.h);
                }
            }
            let mut plane = self.combine_inter(m,k,data);
            if k == 0 && self.sh.lmcs {
                if let Some(curve) = self.curve {
                    for v in &mut plane { *v = curve.forward(*v,self.s.depth); }
                }
            }
            out.push(plane);
        }
        Ok(out)
    }
}

#[test]
fn interpolation_preserves_constant_samples() {
    for t in [&T27,&T28,&T29,&T30,&T31,&T32] {
        for row in t { assert_eq!(row.iter().sum::<i32>(),64); }
    }
    for t in [&T33,&T34,&T35] {
        for row in t { assert_eq!(row.iter().sum::<i32>(),64); }
    }
    for depth in [8,10,12,16] {
        let axis = Axis { pad:None,ratio:16384,origin:-384,low:0,high:7,wrap:0 };
        let s = Source { plane:&[201;64],stride:8,axes:[axis;2],luma:true,half:false,affine:false,depth };
        assert_eq!(s.interpolate(8,8),vec![201<<(6-(depth-8).min(4));64]);
    }
}

mod geometry;
mod affine_prediction;

#[test]
fn integer_motion_across_edges() {
    let samples: Vec<u16> = (0..32).collect();
    let x = Axis { ratio:16384,origin:2048,low:0,high:7,wrap:0,pad:None };
    let y = Axis { origin:1024,high:3,..x };
    let mut s = Source { plane:&samples,stride:8,axes:[x,y],luma:true,half:false,affine:false,depth:10 };
    assert_eq!(s.interpolate(4,2),[10,11,12,13,18,19,20,21].map(|v| v<<4));
    s.axes[0].pad = Some((2,4));
    assert_eq!(s.interpolate(4,1),[10,11,12,12].map(|v| v<<4));
    s.axes[0].pad = Some((3,4));
    assert_eq!(s.interpolate(4,1),[11,11,12,12].map(|v| v<<4));
    s.axes[0] = Axis { origin:-2048,wrap:8,..x };
    assert_eq!(s.interpolate(4,1),[14,15,8,9].map(|v| v<<4));
}
