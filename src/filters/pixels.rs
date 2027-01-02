//! Planar full-range samples. Spatial operations use the native component grid.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s: &str) -> PErr { corrupt("invalid_bitstream",s) }

use super::Layout;

#[derive(Clone,Copy)]
pub struct Plane<'a> { w:usize,h:usize,peak:u16,p:&'a [u16] }

#[derive(Clone,Copy)]
pub struct View<'a> { layout:Layout,planes:[Plane<'a>;3],weights:[u32;3] }

fn sampling(layout:Layout) -> (usize,usize) {
    match layout { Layout::Yuv420 => (2,2),Layout::Yuv422 => (2,1),_ => (1,1) }
}

impl<'a> View<'a> {
    pub fn join(layout:Layout,w:usize,h:usize,bits:u8,data:[&'a [u16];3]) -> R<Self> {
        let (sx,sy) = sampling(layout);
        let (cw,ch) = (w.div_ceil(sx),h.div_ceil(sy));
        Ok(Self { layout, weights:BT709, planes:[Plane::new(w,h,bits,data[0])?,
            Plane::new(cw,ch,bits,data[1])?, Plane::new(cw,ch,bits,data[2])?] })
    }

    /// The shares of R, G and B in Y, in ten-thousandths.
    pub fn with_weights(self,weights:[u32;3]) -> Self { Self { weights,..self } }

    // Cr and Cb reach half of this distance from grey.
    fn spans(self) -> (f64,f64) {
        let [r,_,b] = self.weights.map(|w| f64::from(w)/10000.);
        (2.*(1.-r),2.*(1.-b))
    }

    fn luma(self,rgb:[f64;3]) -> f64 {
        rgb.iter().zip(self.weights).map(|(v,w)| v*(f64::from(w)/10000.)).sum()
    }

    pub fn split(self) -> [Plane<'a>;3] { self.planes }

    fn rgb(self,x:usize,y:usize) -> [f64;3] {
        let [a,b,c] = self.planes;
        let (sx,sy) = sampling(self.layout);
        let i = y/sy*b.w+x/sx;
        let max = a.peak as f64;
        let l = a.p[y*a.w+x] as f64/max;
        let (u,v) = (b.p[i] as f64,c.p[i] as f64);
        if self.layout==Layout::Rgb { return [l,u/max,v/max]; }
        let mid = (max+1.)/2.;
        let (u,v) = ((u-mid)/max,(v-mid)/max);
        let (red,blue) = self.spans();
        let [wr,wg,wb] = self.weights.map(f64::from);
        [l+red*v,l-(wb*blue*u+wr*red*v)/wg,l+blue*u].map(|s| s.clamp(0.,1.))
    }

    fn matches(self,key:Key,x:usize,y:usize) -> bool {
        let [a,b,c] = self.planes;
        let i = y*a.w+x;
        match key {
            Key::Luma(lo,hi) => {
                let weighted = if self.layout==Layout::Rgb {
                    let [wr,wg,wb] = self.weights;
                    wr*u32::from(a.p[i])+wg*u32::from(b.p[i])+wb*u32::from(c.p[i])
                } else { 10000*u32::from(a.p[i]) };
                (lo..=hi).contains(&(f64::from(weighted)/(10000.*f64::from(a.peak))))
            }
            Key::Hsv{hue,radius,min_s,min_v} => {
                let [h,s,v] = hsv(self.rgb(x,y));
                let d = (h-hue).abs();
                d.min(360.-d)<=radius && s>=min_s && v>=min_v
            }
        }
    }

    /// Return a full-size mask. Luma uses the original Y plane or the weights for RGB. Hue is in degrees, saturation and value in [0,1].
    pub fn key(self,key:Key) -> R<Vec<u16>> {
        let a = self.planes[0];
        key.check()?;
        a.map(|x,y,_| if self.matches(key,x,y) { a.peak as f64 } else { 0. })
    }

    /// Transform RGB triples, then box-average chroma in partial edge cells.
    pub fn color(self,op:Color<'_>) -> R<[Vec<u16>;3]> {
        let [a,b,_] = self.planes;
        match op {
            Color::Keep(key) => key.check()?,
            Color::Vibrance(v) if !(-1.0..=1.).contains(&v) => return Err(bad("vibrance outside -1 to 1")),
            Color::Palette(p) if p.is_empty() || p.len()>256 ||
                p.iter().flatten().any(|&v| v>a.peak) => return Err(bad("invalid RGB palette")),
            _ => {}
        }
        let (sx,sy) = sampling(self.layout);
        let max = a.peak as f64;
        if matches!(op,Color::Vibrance(0.)) {
            return Ok(self.planes.map(|p| p.p.to_vec()));
        }
        // Desaturation leaves Y intact. Average original or neutral chroma
        // over the actual cell without clipping through the RGB gamut.
        if self.layout!=Layout::Rgb && matches!(op,Color::Mono|Color::Keep(_)) {
            let mid = (a.peak/2)+1;
            let mut out = [a.p.to_vec(),vec![mid;b.p.len()],vec![mid;b.p.len()]];
            if let Color::Keep(k) = op {
                for cy in 0..b.h {
                    for cx in 0..b.w {
                        let (mut kept,mut n) = (0u32,0u32);
                        for y in cy*sy..((cy+1)*sy).min(a.h) {
                            for x in cx*sx..((cx+1)*sx).min(a.w) {
                                kept += u32::from(self.matches(k,x,y));
                                n += 1;
                            }
                        }
                        let i = cy*b.w+cx;
                        for (dst,p) in out[1..].iter_mut().zip(&self.planes[1..]) {
                            let sum = kept*u32::from(p.p[i])+(n-kept)*u32::from(mid);
                            dst[i] = ((sum+n/2)/n) as u16;
                        }
                    }
                }
            }
            return Ok(out);
        }
        let mut out = [vec![0;a.p.len()],vec![0;b.p.len()],vec![0;b.p.len()]];
        for cy in 0..b.h {
            for cx in 0..b.w {
                let (mut u,mut v,mut n) = (0.,0.,0.);
                for y in cy*sy..((cy+1)*sy).min(a.h) {
                    for x in cx*sx..((cx+1)*sx).min(a.w) {
                        let rgb = self.rgb(x,y);
                        let l = self.luma(rgb);
                        let [r,g,blue] = match op {
                            Color::Keep(k) if self.matches(k,x,y) => rgb,
                            Color::Keep(_) | Color::Mono => [l;3],
                            Color::Vibrance(amount) => {
                                let factor = 1.+amount*(1.-hsv(rgb)[1]);
                                rgb.map(|z| (l+(z-l)*factor).clamp(0.,1.))
                            }
                            Color::Pseudo => [l,1.-(2.*l-1.).abs(),1.-l],
                            Color::Palette(colors) => {
                                let mut best = (f64::INFINITY,[0.;3]);
                                for color in colors {
                                    let q = color.map(|s| s as f64/max);
                                    let d = rgb.iter().zip(q).map(|(x,y)| (x-y)*(x-y)).sum();
                                    if d<best.0 { best = (d,q); }
                                }
                                best.1
                            }
                        };
                        let z = if self.layout==Layout::Rgb {
                            u += g*max; v += blue*max; r
                        } else {
                            let y = self.luma([r,g,blue]);
                            let spans = self.spans();
                            u += (blue-y)*max/spans.1+(max+1.)/2.;
                            v += (r-y)*max/spans.0+(max+1.)/2.;
                            y
                        };
                        out[0][y*a.w+x] = (z*max).round() as u16;
                        n += 1.;
                    }
                }
                out[1][cy*b.w+cx] = (u/n).round().clamp(0.,max) as u16;
                out[2][cy*b.w+cx] = (v/n).round().clamp(0.,max) as u16;
            }
        }
        Ok(out)
    }
}

const BT709:[u32;3] = [2126,7152,722];

fn hsv([r,g,b]:[f64;3]) -> [f64;3] {
    let m = r.max(g).max(b);
    let c = m-r.min(g).min(b);
    if c==0. { return [0.,0.,m]; }
    let h = if m==r { (g-b)/c } else if m==g { (b-r)/c+2. } else { (r-g)/c+4. };
    [(h+6.)%6.*60.,c/m,m]
}

#[derive(Clone,Copy)]
pub enum Key {
    Luma(f64,f64),
    Hsv { hue:f64, radius:f64, min_s:f64, min_v:f64 },
}

impl Key {
    fn check(self) -> R<()> {
        let unit = |v| (0.0..=1.).contains(&v);
        let valid = match self {
            Self::Luma(a,b) => unit(a) && unit(b) && a<=b,
            Self::Hsv{hue,radius,min_s,min_v} => (0.0..360.).contains(&hue) &&
                (0.0..=180.).contains(&radius) && unit(min_s) && unit(min_v),
        };
        if valid { Ok(()) } else { Err(bad("invalid color key interval")) }
    }


}

pub enum Color<'a> { Mono,Keep(Key),Pseudo,Vibrance(f64),Palette(&'a [[u16;3]]) }
pub enum Spatial { Dilate,Erode,Median,Convolve([f64;9]),SobelL1 }

impl<'a> Plane<'a> {
    pub fn new(w:usize,h:usize,bits:u8,p:&'a [u16]) -> R<Self> {
        if !(8..=16).contains(&bits) || p.len()>32*1024*1024 {
            return Err(unsupported("unsupported_format","pixel plane requires 8–16 bits and at most 32 Mi samples"));
        }
        let peak = ((1u32<<bits)-1) as u16;
        if p.is_empty() || w.checked_mul(h)!=Some(p.len()) || p.iter().any(|&x| x>peak) {
            return Err(bad("invalid pixel plane dimensions or value"));
        }
        Ok(Self {w,h,peak,p})
    }

    pub fn samples(self) -> &'a [u16] { self.p }

    /// Evaluate an expression in sample units and round to nearest, ties up.
    pub fn map(self,mut f:impl FnMut(usize,usize,u16)->f64) -> R<Vec<u16>> {
        let mut out = Vec::with_capacity(self.p.len());
        for (i,&v) in self.p.iter().enumerate() {
            let z = f(i%self.w,i/self.w,v);
            if !z.is_finite() { return Err(bad("nonfinite pixel expression")); }
            out.push(z.round().clamp(0.,self.peak as f64) as u16);
        }
        Ok(out)
    }

    pub fn lut(self,table:&[u16]) -> R<Vec<u16>> {
        if table.len()!=self.peak as usize+1 || table.iter().any(|&v| v>self.peak) {
            return Err(bad("LUT disagrees with sample depth"));
        }
        self.map(|_,_,v| table[v as usize] as f64)
    }

    pub fn spatial(self,op:Spatial) -> R<Vec<u16>> {
        self.map(|x,y,_| {
            let mut p = [0.;9];
            for (i,s) in p.iter_mut().enumerate() {
                let col = (x+i%3).saturating_sub(1).min(self.w-1);
                let row = (y+i/3).saturating_sub(1).min(self.h-1);
                *s = self.p[row*self.w+col] as f64;
            }
            match op {
                Spatial::Convolve(k) => p.iter().rev().zip(k).map(|(v,w)| v*w).sum(),
                Spatial::SobelL1 => (p[2]+2.*p[5]+p[8]-p[0]-2.*p[3]-p[6]).abs()
                    +(p[6]+2.*p[7]+p[8]-p[0]-2.*p[1]-p[2]).abs(),
                _ => {
                    p.sort_unstable_by(f64::total_cmp);
                    match op { Spatial::Dilate => p[8], Spatial::Erode => p[0], _ => p[4] }
                }
            }
        })
    }

    pub fn blend(self,other:Self,mask:Self) -> R<Vec<u16>> {
        if [other,mask].iter().any(|p| (p.w,p.h,p.peak)!=(self.w,self.h,self.peak)) {
            return Err(bad("blend grids or depths differ"));
        }
        self.map(|x,y,v| {
            let i = y*self.w+x;
            v as f64+(other.p[i] as f64-v as f64)*mask.p[i] as f64/self.peak as f64
        })
    }

    pub fn exposure(self,stops:f64) -> R<Vec<u16>> {
        if !(-32.0..=32.).contains(&stops) { return Err(bad("exposure outside 32 stops")); }
        let gain = math::exp2(stops);
        self.map(|_,_,v| v as f64*gain)
    }

    pub fn stretch(self) -> R<Vec<u16>> {
        let lo = self.p.iter().copied().min().unwrap_or(0);
        let hi = self.p.iter().copied().max().unwrap_or(0);
        if hi==lo { return Ok(self.p.to_vec()); }
        self.map(|_,_,v| (v-lo) as f64*self.peak as f64/(hi-lo) as f64)
    }

    pub fn noise(self,mut seed:u32,amplitude:u16) -> R<Vec<u16>> {
        self.map(|_,_,v| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            v as f64+((seed>>8) as f64/8388608.-1.)*amplitude as f64
        })
    }

    pub fn mosaic(self,size:usize) -> R<Vec<u16>> {
        if size==0 { return Err(bad("zero mosaic size")); }
        let mut out = self.p.to_vec();
        for y in (0..self.h).step_by(size) {
            for x in (0..self.w).step_by(size) {
                let end = x.saturating_add(size).min(self.w);
                let bottom = y.saturating_add(size).min(self.h);
                let mut sum = 0u64;
                for row in y..bottom {
                    for &v in &self.p[row*self.w+x..row*self.w+end] { sum += v as u64; }
                }
                let n = ((bottom-y)*(end-x)) as u64;
                for row in y..bottom {
                    out[row*self.w+x..row*self.w+end].fill(((sum+n/2)/n) as u16);
                }
            }
        }
        Ok(out)
    }
}

impl View<'_> {
    /// Mean RGB of the most populated 5-bit cells. Break ties by cell index.
    pub fn palette(self,limit:usize) -> R<Vec<[u16;3]>> {
        if !(1..=256).contains(&limit) { return Err(bad("palette size outside 1 to 256")); }
        let a = self.planes[0];
        let mut bins = vec![[0u64;4];32768];
        for i in 0..a.p.len() {
            let rgb = self.rgb(i%a.w,i/a.w);
            let k = rgb.iter().fold(0usize,|k,&v| k*32+((v*32.) as usize).min(31));
            bins[k][3] += 1;
            for (sum,v) in bins[k].iter_mut().zip(rgb) {
                *sum += (v*a.peak as f64).round() as u64;
            }
        }
        bins.retain(|b| b[3]>0);
        bins.sort_by_key(|b| std::cmp::Reverse(b[3]));
        Ok(bins.iter().take(limit).map(|b| {
            std::array::from_fn(|i| ((b[i]+b[3]/2)/b[3]) as u16)
        }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_range_chroma_does_not_change_native_luma() {
        let frame = View::join(Layout::Yuv420,3,1,8,[&[0,128,255],&[255,0],&[255,0]]).unwrap();
        assert_eq!(frame.key(Key::Luma(0.,0.)).unwrap(),[255,0,0]);
        assert_eq!(frame.key(Key::Luma(1.,1.)).unwrap(),[0,0,255]);
        let keep = frame.color(Color::Keep(Key::Luma(0.,0.))).unwrap();
        assert_eq!(keep,[vec![0,128,255],vec![192,128],vec![192,128]]);
        let mono = frame.color(Color::Mono).unwrap();
        assert_eq!(mono,[vec![0,128,255],vec![128;2],vec![128;2]]);
    }

    #[test]
    fn identity_preserves_codes_outside_rgb_gamut() {
        for bits in 8..=16 {
            let peak = ((1u32<<bits)-1) as u16;
            let y = [0,peak,0,peak,peak,0,peak,0,peak];
            for (layout,n) in [(Layout::Yuv420,4),(Layout::Yuv422,6),(Layout::Yuv444,9)] {
                let data = [&y[..],&y[..n],&y[..n]];
                let f = View::join(layout,3,3,bits,data).unwrap();
                for op in [Color::Vibrance(0.),Color::Keep(Key::Luma(0.,1.))] {
                    assert_eq!(f.color(op).unwrap(),data.map(|p| p.to_vec()));
                }
            }
        }
    }

    #[test]
    fn grey_key_includes_both_endpoints() {
        for value in 0..=255 {
            let sample = [value];
            let f = View::join(Layout::Rgb,1,1,8,[&sample;3]).unwrap();
            let y = f64::from(value)/255.;
            assert_eq!(f.key(Key::Luma(y,y)).unwrap(),[255]);
        }
    }
}
