use crate::{corrupt, unsupported, PErr, R};

fn bad(reason: &str) -> PErr { corrupt("invalid_bitstream", reason) }
fn limit(reason: &str) -> PErr { unsupported("unsupported_format", reason) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Rgb, Yuv444, Yuv422, Yuv420 }

impl Layout {
    fn sampling(self, channel: usize) -> (usize,usize) {
        match (self,channel) {
            (_,0) => (1,1),
            (Self::Yuv422,_) => (2,1),
            (Self::Yuv420,_) => (2,2),
            _ => (1,1),
        }
    }
}

/// Planar R/G/B or Y/Cb/Cr. Partial chroma cells include the last column or row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: usize,
    pub height: usize,
    pub depth: u8,
    pub layout: Layout,
}

impl Format {
    fn check(self) -> R<()> {
        if !(8..=16).contains(&self.depth) { return Err(limit("expected 8 through 16 bits per sample")); }
        if self.width == 0 || self.height == 0 { return Err(bad("empty image dimensions")); }
        if self.width > (1<<25)/self.height { return Err(limit("image exceeds 32 Mi pixels")); }
        Ok(())
    }

    fn shape(self,c:usize) -> (usize,usize) {
        let (sx,sy) = self.layout.sampling(c);
        (self.width.div_ceil(sx),self.height.div_ceil(sy))
    }

    fn peak(self) -> u16 { ((1u32<<self.depth)-1) as u16 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub format: Format,
    pub planes: [Vec<u16>;3],
}

impl Frame {
    pub fn validate(&self) -> R<()> {
        let f = self.format;
        f.check()?;
        for (c,p) in self.planes.iter().enumerate() {
            let (w,h) = f.shape(c);
            if p.len()!=w*h { return Err(bad("plane length disagrees with sampling and dimensions")); }
            if p.iter().any(|&x| x>f.peak()) { return Err(bad("plane sample exceeds declared depth")); }
        }
        Ok(())
    }

    /// One byte per sample at 8 bits, otherwise one little-endian word.
    pub fn read(format: Format, bytes: &[u8]) -> R<Self> {
        format.check()?;
        let size = usize::from(format.depth.div_ceil(8));
        let counts: [usize;3] = std::array::from_fn(|i| {
            let (w,h) = format.shape(i);
            w*h
        });
        if counts.iter().sum::<usize>()*size != bytes.len() { return Err(bad("raw frame length mismatch")); }
        let mut data = bytes.chunks_exact(size).map(|p| if size==1 { u16::from(p[0]) }
            else { u16::from_le_bytes([p[0],p[1]]) });
        let frame = Self { format, planes:counts.map(|n| data.by_ref().take(n).collect()) };
        frame.validate()?;
        Ok(frame)
    }

    pub fn bytes(&self) -> R<Vec<u8>> {
        self.validate()?;
        let mut out = Vec::new();
        for &v in self.planes.iter().flatten() {
            if self.format.depth==8 { out.push(v as u8); }
            else { out.extend_from_slice(&v.to_le_bytes()); }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod storage {
    use super::*;

    #[test]
    fn odd_planes_and_depths() {
        for depth in 8..=16 {
            for (layout,n) in [(Layout::Rgb,45),(Layout::Yuv444,45),(Layout::Yuv422,33),(Layout::Yuv420,27)] {
                let f = Format { width:5,height:3,layout,depth };
                let bytes = vec![1;n*if depth==8 { 1 } else { 2 }];
                assert_eq!(Frame::read(f,&bytes).unwrap().bytes().unwrap(),bytes);
                assert!(Frame::read(f,&bytes[1..]).is_err());
                assert!(Frame::read(Format { width:usize::MAX,..f },&bytes).is_err());
                if depth>8 && depth<16 { assert!(Frame::read(f,&vec![255;bytes.len()]).is_err()); }
            }
        }
    }
}

impl Frame {
    fn pixel(&self,x:usize,y:usize) -> [f64;3] {
        let f = self.format;
        std::array::from_fn(|c| {
            let (sx,sy) = f.layout.sampling(c);
            f64::from(self.planes[c][(y/sy)*f.width.div_ceil(sx)+x/sx])/f64::from(f.peak())
        })
    }
}

// Work one chroma cell at a time, including partial cells at odd edges.
fn render(f:Format, mut at:impl FnMut(usize,usize)->[f64;3]) -> R<Frame> {
    f.check()?;
    let mut planes = std::array::from_fn(|c| {
        let (w,h) = f.shape(c);
        vec![0;w*h]
    });
    let (sx,sy) = f.layout.sampling(1);
    let pack = |v:f64| (v.clamp(0.0,1.0)*f64::from(f.peak())).round() as u16;
    for y in (0..f.height).step_by(sy) {
        for x in (0..f.width).step_by(sx) {
            let mut sum = [0.0;2];
            let mut count = 0.0;
            for j in y..(y+sy).min(f.height) {
                for i in x..(x+sx).min(f.width) {
                    let [a,b,c] = at(i,j);
                    if ![a,b,c].iter().all(|v| v.is_finite()) { return Err(bad("non-finite pixel result")); }
                    planes[0][j*f.width+i] = pack(a);
                    sum[0] += b;
                    sum[1] += c;
                    count += 1.0;
                }
            }
            let k = (y/sy)*f.width.div_ceil(sx)+x/sx;
            planes[1][k] = pack(sum[0]/count);
            planes[2][k] = pack(sum[1]/count);
        }
    }
    Ok(Frame { format:f,planes })
}

use crate::math::{turn,exp2};

fn weight(distance:f64) -> f64 {
    exp2((-distance*std::f64::consts::LOG2_E).max(-1000.0))
}

#[derive(Clone,Copy)]
pub enum Kernel { Box, Gaussian(f64) }

fn index(i:usize,d:isize,n:usize) -> usize { i.saturating_add_signed(d).min(n-1) }

/// Radius is in samples of each plane. Replicate the edge and quantize once.
pub fn blur(input:&Frame,radius:usize,kernel:Kernel) -> R<Frame> {
    input.validate()?;
    if radius>128 { return Err(limit("blur radius exceeds 128")); }
    if let Kernel::Gaussian(s) = kernel {
        if !(0.001..=1000.0).contains(&s) { return Err(bad("invalid Gaussian sigma")); }
    }
    let r = radius as isize;
    let taps = (-r..=r).map(|d| (d,match kernel {
        Kernel::Box=>1.0,Kernel::Gaussian(s)=>weight((d*d) as f64/(2.0*s*s)),
    })).collect::<Vec<_>>();
    let total = taps.iter().map(|t| t.1).sum::<f64>();
    let mut out = input.clone();
    for (c,p) in input.planes.iter().enumerate() {
        let (w,h) = input.format.shape(c);
        let mut row = vec![0.0;p.len()];
        for (i,v) in row.iter_mut().enumerate() {
            *v = taps.iter().map(|&(d,a)| a*f64::from(p[i/w*w+index(i%w,d,w)])).sum::<f64>();
        }
        for (i,v) in out.planes[c].iter_mut().enumerate() {
            let sum = taps.iter().map(|&(d,a)| a*row[index(i/w,d,h)*w+i%w]).sum::<f64>();
            *v = (sum/(total*total)).round() as u16;
        }
    }
    Ok(out)
}

pub fn sharpen(input:&Frame,radius:usize,sigma:f64,gain:f64) -> R<Frame> {
    if !(0.0..=16.0).contains(&gain) { return Err(bad("invalid sharpening gain")); }
    let mut out = blur(input,radius,Kernel::Gaussian(sigma))?;
    for (p,q) in out.planes.iter_mut().flatten().zip(input.planes.iter().flatten()) {
        let v = f64::from(*q);
        *p = (v+gain*(v-f64::from(*p))).clamp(0.0,f64::from(input.format.peak())).round() as u16;
    }
    Ok(out)
}

/// Spatial bilateral filtering with optional temporal neighbours. The
/// range sigma is a fraction of full scale. The centre has unit weight.
pub fn denoise(input:&Frame,neighbours:&[&Frame],radius:usize,sigma:f64) -> R<Frame> {
    if radius>8 || neighbours.len()>8 { return Err(limit("denoising window exceeds 17 by 17 by 9")); }
    for frame in neighbours {
        if frame.format!=input.format { return Err(bad("temporal frame format mismatch")); }
        frame.validate()?;
    }
    average(input,neighbours,radius,None,sigma)
}

/// Pixelwise non-local means with a square search and mean squared patch error.
pub fn non_local_means(input:&Frame,search:usize,patch:usize,strength:f64) -> R<Frame> {
    if search>16 || patch>5 { return Err(limit("search or patch radius exceeds 16 or 5")); }
    average(input,&[],search,Some(patch),strength)
}

fn average(input:&Frame,others:&[&Frame],search:usize,patch:Option<usize>,strength:f64) -> R<Frame> {
    input.validate()?;
    if !(0.000001..=1.0).contains(&strength) { return Err(bad("invalid noise strength")); }
    let mut out = input.clone();
    let r = patch.unwrap_or(0) as isize;
    let scale = strength*f64::from(input.format.peak());
    let count = ((2*r+1)*(2*r+1)) as f64;
    for (c,p) in input.planes.iter().enumerate() {
        let (w,h) = input.format.shape(c);
        for (i,value) in out.planes[c].iter_mut().enumerate() {
            let (x,y) = (i%w,i/w);
            let (mut sum,mut total) = (0.0,0.0);
            for frame in std::iter::once(input).chain(others.iter().copied()) {
                let q = &frame.planes[c];
                for v in y.saturating_sub(search)..=(y+search).min(h-1) {
                    for u in x.saturating_sub(search)..=(x+search).min(w-1) {
                        let mut error = 0.0;
                        for j in -r..=r {
                            for k in -r..=r {
                                let a = p[index(y,j,h)*w+index(x,k,w)];
                                let b = q[index(v,j,h)*w+index(u,k,w)];
                                let d = f64::from(a)-f64::from(b);
                                error += d*d;
                            }
                        }
                        let distance = if patch.is_some() { error/(count*scale*scale) } else {
                            let d = x.abs_diff(u)*x.abs_diff(u)+y.abs_diff(v)*y.abs_diff(v);
                            error/(2.0*scale*scale)+d as f64/(2.0*(search*search).max(1) as f64)
                        };
                        let a = weight(distance);
                        sum += a*f64::from(q[v*w+u]);
                        total += a;
                    }
                }
            }
            *value = (sum/total).round() as u16;
        }
    }
    Ok(out)
}

fn mix(a:[f64;3],b:[f64;3],t:f64) -> [f64;3] {
    std::array::from_fn(|i| a[i]+t*(b[i]-a[i]))
}

/// Inverse homography from output to source pixel centres. Fill outside
/// the source with normalized plane values. Reject a pole across the image.
pub fn perspective(input:&Frame,m:[[f64;3];3],fill:[f64;3]) -> R<Frame> {
    input.validate()?;
    let f = input.format;
    // Normalize rows for the rank test only. A common scale has no
    // geometric meaning but its cube can overflow or underflow.
    let [a,b,c] = m.map(|row| {
        let scale = row.into_iter().map(f64::abs).fold(0.0,f64::max);
        if scale==0.0 { row } else { row.map(|x| x/scale) }
    });
    let det = a[0]*(b[1]*c[2]-b[2]*c[1])+a[1]*(b[2]*c[0]-b[0]*c[2])+a[2]*(b[0]*c[1]-b[1]*c[0]);
    // Bound cancellation against the six unsigned triple products.
    let magnitude = (0..3).map(|i| {
        let (j,k) = ((i+1)%3,(i+2)%3);
        a[i].abs()*((b[j]*c[k]).abs()+(b[k]*c[j]).abs())
    }).sum::<f64>();
    if !det.is_normal() || det.abs()<=16.0*f64::EPSILON*magnitude || !fill.iter().all(|v| (0.0..=1.0).contains(v)) {
        return Err(bad("invalid homography or outside colour"));
    }
    let [a,b,c] = m;
    let (w,h) = ((f.width-1) as f64,(f.height-1) as f64);
    let dot = |p:[f64;3],x:f64,y:f64| p[0]*x+p[1]*y+p[2];
    for (x,y) in [(0.0,0.0),(0.0,h),(w,0.0),(w,h)] {
        let z = dot(c,x,y);
        if z==0.0 || (z>0.0)!=(c[2]>0.0) || !z.is_finite()
            || !(dot(a,x,y)/z).is_finite() || !(dot(b,x,y)/z).is_finite() {
            return Err(bad("projection crosses infinity"));
        }
    }
    render(f,|x,y| {
        let (x,y) = (x as f64,y as f64);
        let z = dot(c,x,y);
        let (u,v) = (dot(a,x,y)/z,dot(b,x,y)/z);
        if !(0.0..=w).contains(&u) || !(0.0..=h).contains(&v) { return fill; }
        let (i,j) = (u as usize,v as usize);
        let line = |k| mix(input.pixel(i,k),input.pixel((i+1).min(f.width-1),k),u-i as f64);
        mix(line(j),line((j+1).min(f.height-1)),v-j as f64)
    })
}

pub fn rotate(input:&Frame,degrees:f64,fill:[f64;3]) -> R<Frame> {
    input.format.check()?;
    if !degrees.is_finite() { return Err(bad("invalid angle")); }
    let (c,s) = turn((degrees%360.0)/180.0);
    let x = (input.format.width-1) as f64*0.5;
    let y = (input.format.height-1) as f64*0.5;
    perspective(input,[[c,s,x-c*x-s*y],[-s,c,y+s*x-c*y],[0.0,0.0,1.0]],fill)
}

/// Interpolate the surrounding rows and columns through a rectangular mask.
pub fn remove_logo(input:&Frame,(x,y,w,h):(usize,usize,usize,usize)) -> R<Frame> {
    input.validate()?;
    let f = input.format;
    if w==0 || h==0 || w>f.width || h>f.height || x>f.width-w || y>f.height-h {
        return Err(bad("logo rectangle outside frame"));
    }
    let mut out = input.clone();
    for (c,p) in input.planes.iter().enumerate() {
        let (sx,sy) = f.layout.sampling(c);
        let (cols,rows) = f.shape(c);
        let (a,b,l,r) = (x/sx,(x+w).div_ceil(sx),y/sy,(y+h).div_ceil(sy));
        if a==0 && b==cols && l==0 && r==rows { return Err(limit("logo covers entire plane")); }
        for j in l..r {
            for i in a..b {
                let (mut sum,mut total) = (0.0,0.0);
                let mut add = |u,v,d:usize| {
                    sum += f64::from(p[v*cols+u])/d as f64;
                    total += 1.0/d as f64;
                };
                if a>0 { add(a-1,j,i-a+1); }
                if b<cols { add(b,j,b-i); }
                if l>0 { add(i,l-1,j-l+1); }
                if r<rows { add(i,r,r-j); }
                out.planes[c][j*cols+i] = (sum/total).round() as u16;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const F:Format = Format { width:5,height:3,depth:8,layout:Layout::Rgb };
    fn flat(x:u8) -> Frame { Frame::read(F,&[x;45]).unwrap() }

    #[test]
    fn impulse() {
        let mut f = flat(0);
        f.planes[0][7] = 180;
        let b = blur(&f,1,Kernel::Box).unwrap();
        assert_eq!(b.planes[0],[0,20,20,20,0].repeat(3));
        let g = blur(&f,1,Kernel::Gaussian(1.0)).unwrap();
        assert_eq!(g.planes[0][7],37);
        assert_eq!(sharpen(&f,1,1.0,0.5).unwrap().planes[0][7],252);
        assert_eq!(remove_logo(&f,(2,1,1,1)).unwrap(),flat(0));
        assert!(remove_logo(&f,(1,1,usize::MAX,3)).is_err());
        assert_eq!(blur(&flat(17),128,Kernel::Box).unwrap(),flat(17));
        assert!(blur(&f,usize::MAX,Kernel::Box).is_err());
    }

    #[test]
    fn similar_patches() {
        let mut f = flat(100);
        f.planes[0][7] = 110;
        let a = non_local_means(&f,1,1,0.1).unwrap();
        assert_eq!(a.planes[0][7],101);
        assert_eq!(denoise(&flat(100),&[&flat(110)],0,1.0).unwrap(),flat(105));
        assert_eq!(denoise(&flat(0),&[&flat(255)],0,0.01).unwrap(),flat(0));
        assert_eq!(denoise(&f,&[],1,0.1).unwrap().planes[0][7],102);
        assert!(non_local_means(&f,2,2,0.0).is_err());
    }

    #[test]
    fn homography_rank_and_scale() {
        let f = flat(23);
        let row = [0.3,0.7,0.4];
        assert!(perspective(&f,[row,row,[0.1,0.2,1.0]],[0.0;3]).is_err());
        for k in [1e-200,1e200,-1e200] {
            let m = [[k,0.0,0.0],[0.0,k,0.0],[0.0,0.0,k]];
            assert_eq!(perspective(&f,m,[0.0;3]).unwrap(),f);
        }
    }

    #[test]
    fn geometry() {
        let f = Frame::read(F,&(0..45).collect::<Vec<_>>()).unwrap();
        assert_eq!(rotate(&f,180.0,[0.0;3]).unwrap().planes[0],(0..15).rev().collect::<Vec<u16>>());
        let g = rotate(&f,90.0,[0.0;3]).unwrap();
        assert_eq!(&g.planes[0][..5],&[0,11,6,1,0]);
        let m = [[1.0,0.0,0.0],[0.0,1.0,0.0],[0.25,0.0,1.0]];
        assert_eq!(perspective(&f,m,[0.0;3]).unwrap().planes[0][14],7);
        assert!(perspective(&f,[[0.0;3];3],[0.0;3]).is_err());
    }
}
