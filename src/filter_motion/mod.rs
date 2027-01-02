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
    // Work in sample units throughout. Normalizing and rescaling can
    // move an exact half step below its rounding boundary.
    fn pixel(&self,x:usize,y:usize) -> [f64;3] {
        let f = self.format;
        std::array::from_fn(|c| {
            let (sx,sy) = f.layout.sampling(c);
            f64::from(self.planes[c][(y/sy)*f.width.div_ceil(sx)+x/sx])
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
    let pack = |v:f64| v.clamp(0.0,f64::from(f.peak())).round() as u16;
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

#[derive(Clone,Copy)]
pub enum Method {
    Blend,
    /// Exhaustive symmetric block matching on RGB or luma.
    Motion { block:usize, radius:usize },
}

fn check(method:Method) -> R<()> {
    if let Method::Motion { block,radius } = method {
        if !(2..=128).contains(&block) || radius>32 { return Err(limit("expected blocks 2..128 and radius 0..32")); }
    }
    Ok(())
}

fn mix(a:[f64;3],b:[f64;3],t:f64) -> [f64;3] {
    std::array::from_fn(|i| a[i]+t*(b[i]-a[i]))
}

fn sample(f:&Frame,x:f64,y:f64) -> [f64;3] {
    let (w,h) = (f.format.width-1,f.format.height-1);
    let (x,y) = (x.clamp(0.0,w as f64),y.clamp(0.0,h as f64));
    let (u,v) = (x as usize,y as usize);
    let row = |j| mix(f.pixel(u,j),f.pixel((u+1).min(w),j),x-u as f64);
    mix(row(v),row((v+1).min(h)),y-v as f64)
}

fn vector(a:&Frame,b:&Frame,origin:(usize,usize),block:usize,radius:usize,t:f64) -> (f64,f64) {
    let f = a.format;
    let (x,y) = origin;
    let channels = if f.layout==Layout::Rgb { 3 } else { 1 };
    let mut best = (u64::MAX,usize::MAX,0,0);
    let r = radius as isize;
    let offset = |p:usize,d:isize,n:usize| p.saturating_add_signed(d).min(n-1);
    // Anchor the comparison at the requested output time. The two source
    // windows always differ by the complete candidate displacement.
    for dy in -r..=r {
        'candidate: for dx in -r..=r {
            let u = -(t*dx as f64).round() as isize;
            let v = -(t*dy as f64).round() as isize;
            let mut sad = 0u64;
            for j in y..(y+block).min(f.height) {
                let row_a = f.width*offset(j,v,f.height);
                let row_b = f.width*offset(j,v+dy,f.height);
                for i in x..(x+block).min(f.width) {
                    let p = row_a+offset(i,u,f.width);
                    let q = row_b+offset(i,u+dx,f.width);
                    for c in 0..channels {
                        sad += u64::from(a.planes[c][p].abs_diff(b.planes[c][q]));
                    }
                    if sad>best.0 { continue 'candidate; }
                }
            }
            best = best.min((sad,dx.unsigned_abs()+dy.unsigned_abs(),dx,dy));
        }
    }
    (best.2 as f64,best.3 as f64)
}

pub fn interpolate(a:&Frame,b:&Frame,t:f64,method:Method) -> R<Frame> {
    a.validate()?;
    b.validate()?;
    check(method)?;
    if a.format!=b.format { return Err(bad("interpolation formats differ")); }
    if !(0.0..=1.0).contains(&t) { return Err(bad("time must be between zero and one")); }
    if t==0.0 { return Ok(a.clone()); }
    if t==1.0 { return Ok(b.clone()); }
    let f = a.format;
    let Method::Motion { block,radius } = method else {
        let planes = std::array::from_fn(|c| {
            a.planes[c].iter().zip(&b.planes[c]).map(|(&x,&y)| {
                let x = f64::from(x);
                (x+t*(f64::from(y)-x)).round() as u16
            }).collect()
        });
        return Ok(Frame { format:f,planes });
    };
    // Cache one block row. Chroma cells can straddle block boundaries,
    // so cache the last two rows and tag each position.
    let mut rows = vec![(usize::MAX,(0.0,0.0));2*f.width.div_ceil(block).min(1<<18)];
    render(f,|x,y| {
        let (i,j) = (x/block,y/block);
        let k = (2*i+j%2)%rows.len();
        let id = j*f.width+i;
        if rows[k].0!=id {
            rows[k] = (id,vector(a,b,(i*block,j*block),block,radius,t));
        }
        let (dx,dy) = rows[k].1;
        let (x,y) = (x as f64,y as f64);
        mix(sample(a,x-t*dx,y-t*dy),sample(b,x+(1.0-t)*dx,y+(1.0-t)*dy),t)
    })
}

/// Speed is numerator / denominator, at a fixed output frame rate.
/// Generate frames on demand and hold the last sample up to the clip end.
pub struct Playback<'a> {
    frames:&'a [Frame],
    method:Method,
    reverse:bool,
    numerator:u32,
    denominator:u32,
    period:u64,
    count:u64,
}

impl<'a> Playback<'a> {
    pub fn new(frames:&'a [Frame],speed:(u32,u32),reverse:bool,repeats:u32,method:Method) -> R<Self> {
        check(method)?;
        let (numerator,denominator) = speed;
        if frames.is_empty() || numerator==0 || denominator==0 || repeats==0 {
            return Err(bad("empty clip, zero speed or zero repeat count"));
        }
        for f in frames {
            f.validate()?;
            if frames[0].format!=f.format { return Err(bad("mixed playback formats")); }
        }
        let period = (frames.len() as u128*u128::from(denominator)).div_ceil(u128::from(numerator));
        let count = u64::try_from(period*u128::from(repeats)).map_err(|_| limit("playback duration overflow"))?;
        Ok(Self {frames,method,reverse,numerator,denominator,period:period as u64,count})
    }

    pub fn frame_count(&self) -> u64 { self.count }

    pub fn frame(&self,n:u64) -> R<Frame> {
        if n>=self.count { return Err(bad("output frame outside playback")); }
        let time = u128::from(n%self.period)*u128::from(self.numerator);
        let scale = u128::from(self.denominator);
        let at = (time/scale) as usize;
        let frac = (time%scale) as f64/scale as f64;
        let last = self.frames.len()-1;
        let get = |i| &self.frames[if self.reverse { last-i } else { i }];
        interpolate(get(at),get((at+1).min(last)),frac,self.method)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(v:[u8;9]) -> Frame {
        Frame::read(Format {width:9,height:3,depth:8,layout:Layout::Rgb},&v.repeat(9)).unwrap()
    }

    #[test]
    fn translation() {
        let a = line([0,0,200,0,0,0,0,0,0]);
        let b = line([0,0,0,0,200,0,0,0,0]);
        let m = Method::Motion {block:9,radius:2};
        assert_eq!(interpolate(&a,&b,0.5,m).unwrap(),line([0,0,0,200,0,0,0,0,0]));
        assert_eq!(interpolate(&a,&b,0.25,m).unwrap(),line([0,0,100,100,0,0,0,0,0]));
        assert_eq!(interpolate(&a,&b,0.5,Method::Blend).unwrap(),line([0,0,100,0,100,0,0,0,0]));
        assert!(interpolate(&a,&b,f64::NAN,m).is_err());
    }

    #[test]
    fn block_is_anchored_at_output_time() {
        let a = line([0,10,20,30,40,50,60,70,80]);
        let b = line([0,0,0,10,20,30,255,255,255]);
        // Only the centred windows [2,3] and [4,5] agree.
        assert_eq!(vector(&a,&b,(3,0),2,2,0.5),(2.0,0.0));
    }

    #[test]
    fn sample_rounding() {
        let frames = [1,32].map(|n| line([n;9]));
        assert_eq!(interpolate(&frames[0],&frames[1],0.5,Method::Blend).unwrap(),line([17;9]));
        let m = Method::Motion { block:8,radius:1 };
        assert_eq!(interpolate(&frames[0],&frames[1],0.5,m).unwrap(),line([17;9]));
        let play = Playback::new(&frames,(1,2),false,1,Method::Blend).unwrap();
        assert_eq!(play.frame(1).unwrap(),line([17;9]));
    }

    #[test]
    fn timeline() {
        let frames = [0,20,40].map(|n| line([n;9]));
        let p = Playback::new(&frames,(1,2),true,2,Method::Blend).unwrap();
        assert_eq!(p.frame_count(),12);
        let data:Vec<_> = (0..12).map(|i| p.frame(i).unwrap().planes[0][0]).collect();
        assert_eq!(data,[40,30,20,10,0,0].repeat(2));
        assert!(p.frame(12).is_err());
        let q = Playback::new(&frames,(2,1),false,1,Method::Blend).unwrap();
        assert_eq!(q.frame(1).unwrap(),frames[2]);
        assert!(Playback::new(&frames,(0,1),false,1,Method::Blend).is_err());
        assert!(Playback::new(&frames,(1,u32::MAX),false,u32::MAX,Method::Blend).is_err());
    }
}
