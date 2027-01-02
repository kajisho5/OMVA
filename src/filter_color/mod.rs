//! Colour adjustments in normalized nonlinear RGB and Y'CbCr.
mod cube;
pub use cube::Cube;
use crate::math::{turn,exp2,log10};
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
        let count = self.planes.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(count*usize::from(self.format.depth.div_ceil(8)));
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

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Matrix { Bt601, Bt709, Bt2020 }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Encoding {
    pub matrix: Matrix,
    pub limited: bool,
}

type Pixel = [f64;3];

impl Matrix {
    fn weights(self) -> (f64,f64) {
        match self {
            Self::Bt601 => (0.299,0.114),
            Self::Bt709 => (0.2126,0.0722),
            Self::Bt2020 => (0.2627,0.0593),
        }
    }

    fn components(self,[r,g,b]:Pixel) -> Pixel {
        let (kr,kb) = self.weights();
        let y = kr*r+(1.0-kr-kb)*g+kb*b;
        [y,(b-y)/(2.0*(1.0-kb)),(r-y)/(2.0*(1.0-kr))]
    }

    fn rgb(self,[y,u,v]:Pixel) -> Pixel {
        let (kr,kb) = self.weights();
        let r = y+2.0*(1.0-kr)*v;
        let b = y+2.0*(1.0-kb)*u;
        [r,(y-kr*r-kb*b)/(1.0-kr-kb),b]
    }
}

impl Encoding {
    fn range(self,f:Format) -> (Pixel,Pixel) {
        let unit = (1u32<<(f.depth-8)) as f64/f64::from(f.peak());
        let (black,white,color) = if self.limited { (16.0*unit,219.0*unit,224.0*unit) } else { (0.0,1.0,1.0) };
        if f.layout==Layout::Rgb { ([black;3],[white;3]) }
        else { ([black,128.0*unit,128.0*unit],[white,color,color]) }
    }
}

#[derive(Clone,Copy,Debug)]
pub enum Hdr { Pq, Hlg }

pub enum Operation {
    Brightness(f64),
    Contrast(f64),
    Saturation(f64),
    HueDegrees(f64),
    Gamma(f64),
    /// Piecewise linear input and output pairs, from 0 through 1.
    Curve(Vec<(f64,f64)>),
    Balance(Pixel),
    TemperatureKelvin(f64),
    Mixer([Pixel;3]),
    Levels { black:f64, white:f64, low:f64, high:f64 },
    Lut(Cube),
    ToSdr(Hdr),
}

fn power(x:f64,p:f64) -> f64 {
    if x==0.0 { 0.0 } else { exp2(log10(x)*p/std::f64::consts::LOG10_2) }
}

fn clip(v:f64) -> f64 { v.clamp(0.0,1.0) }

// Planck spectral radiance sampled at three wavelengths, relative to
// a neutral 6500 K and normalized at green. This is a creative gain.
fn temperature(k:f64) -> Pixel {
    let ratio = |w:f64| {
        let s = 14_387_769.0*std::f64::consts::LOG2_E/w;
        (exp2(s/6500.0)-1.0)/(exp2(s/k)-1.0)
    };
    [610.0,550.0,460.0].map(|w| ratio(w)/ratio(550.0))
}

fn display(rgb:Pixel,hdr:Hdr) -> Pixel {
    match hdr {
        Hdr::Pq => rgb.map(|v| {
            let p = power(v,1.0/78.84375);
            10.0*power((p-0.8359375).max(0.0)/(18.8515625-18.6875*p),16384.0/2610.0)
        }),
        Hdr::Hlg => {
            let scene = rgb.map(|v| if v<=0.5 { v*v/3.0 } else {
                (exp2((v-0.55991073)*std::f64::consts::LOG2_E/0.17883277)+0.28466892)/12.0
            });
            let gain = power(Matrix::Bt2020.components(scene)[0],0.2);
            scene.map(|v| gain*v)
        }
    }
}

// BT.2446-1 Method A, 1000 cd/m² mastering peak to 100 cd/m² SDR.
fn sdr(rgb:Pixel,hdr:Hdr) -> Pixel {
    let [y,u,v] = Matrix::Bt2020.components(display(rgb,hdr).map(|x| power(clip(x),1.0/2.4)));
    if y<=0.0 { return [0.0;3]; }
    let rho = |peak| 1.0+32.0*power(peak,1.0/2.4);
    let p = log10(1.0+(rho(0.1)-1.0)*y)/log10(rho(0.1));
    let c = if p<=0.7399 { 1.077*p } else if p<0.9909 {
        -1.151*p*p+2.7811*p-0.6302
    } else { 0.5*p+0.5 };
    let target = (power(rho(0.01),c)-1.0)/(rho(0.01)-1.0);
    let scale = target/(1.1*y);
    Matrix::Bt2020.rgb([target-(0.1*scale*v).max(0.0),scale*u,scale*v])
}

impl Operation {
    fn check(&self) -> R<()> {
        let finite = |x:&f64| x.is_finite() && x.abs()<=1e6;
        let valid = match self {
            Self::Brightness(x)|Self::Contrast(x)|Self::Saturation(x)|Self::HueDegrees(x) => finite(x),
            Self::Gamma(x) => (0.001..=1000.0).contains(x),
            Self::TemperatureKelvin(k) => (1000.0..=40000.0).contains(k),
            Self::Mixer(m) => m.iter().flatten().all(finite),
            Self::Balance(b) => b.iter().all(finite),
            Self::Curve(points) => points.first().is_some_and(|p| p.0==0.0)
                && points.last().is_some_and(|p| p.0==1.0)
                && points.windows(2).all(|p| p[0].0<p[1].0) && points.iter().all(|p| finite(&p.1)),
            Self::Levels { black,white,low,high } =>
                *black>=0.0 && *white<=1.0 && black<white && finite(low) && finite(high),
            _ => true,
        };
        if !valid { return Err(bad("invalid colour parameter, level interval or curve")); }
        Ok(())
    }

    fn apply(&self,x:Pixel,m:Matrix) -> Pixel {
        match self {
            Self::Brightness(b) => x.map(|v| v+b),
            Self::Contrast(c) => x.map(|v| 0.5+(v-0.5)*c),
            Self::Saturation(s) => {
                let [y,u,v] = m.components(x);
                m.rgb([y,u*s,v*s])
            }
            Self::HueDegrees(d) => {
                let (cos,sin) = turn(d/180.0);
                let [y,u,v] = m.components(x);
                m.rgb([y,u*cos-v*sin,u*sin+v*cos])
            }
            Self::Gamma(g) => x.map(|v| power(v,1.0/g)),
            Self::Curve(points) => x.map(|v| {
                let i = points.partition_point(|p| p.0<v).max(1);
                let (a,b) = points[i-1];
                let (c,d) = points[i];
                b+(d-b)*((v-a)/(c-a))
            }),
            Self::Balance(b) => std::array::from_fn(|i| x[i]+b[i]),
            Self::TemperatureKelvin(k) => {
                let gain = temperature(*k);
                std::array::from_fn(|i| x[i]*gain[i])
            }
            Self::Mixer(rows) => rows.map(|p| p[0]*x[0]+p[1]*x[1]+p[2]*x[2]),
            Self::Levels { black,white,low,high } => x.map(|v| low+(high-low)*clip((v-black)/(white-black))),
            Self::Lut(cube) => cube.sample(x),
            Self::ToSdr(hdr) => sdr(x,*hdr),
        }
    }
}

/// Convert non-constant-luminance matrices and ranges. RGB primaries
/// are unchanged. The optional HDR operation produces BT.2020 SDR.
pub fn process(input:&Frame,source:Encoding,output:Format,target:Encoding,ops:&[Operation]) -> R<Frame> {
    input.validate()?;
    output.check()?;
    let f = input.format;
    if (f.width,f.height)!=(output.width,output.height) { return Err(limit("colour conversion cannot resize")); }
    for (i,op) in ops.iter().enumerate() {
        op.check()?;
        if matches!(op,Operation::ToSdr(_)) && (i!=0 || source.matrix!=Matrix::Bt2020) {
            return Err(limit("HDR conversion requires BT.2020 input and must be first"));
        }
    }
    if ops.is_empty() && source==target && f==output { return Ok(input.clone()); }
    let (a,b) = source.range(f);
    let (c,d) = target.range(output);
    render(output,|x,y| {
        let pixel = input.pixel(x,y);
        let raw = std::array::from_fn(|i| (pixel[i]-a[i])/b[i]);
        let mut rgb = if f.layout==Layout::Rgb { raw } else { source.matrix.rgb(raw) };
        for op in ops { rgb = op.apply(rgb.map(clip),source.matrix); }
        let result = if output.layout==Layout::Rgb { rgb } else { target.matrix.components(rgb) };
        std::array::from_fn(|i| c[i]+d[i]*result[i])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::*;

    #[test]
    fn neutral_and_primary() {
        for (m,y) in [(Matrix::Bt601,0.299),(Matrix::Bt709,0.2126),(Matrix::Bt2020,0.2627)] {
            let p = m.components([1.0,0.0,0.0]);
            assert_eq!(p[0],y);
            assert_eq!(p[2],0.5);
            assert!((m.rgb(p)[2]).abs()<1e-12);
            let gray = Saturation(0.0).apply([1.0,0.0,0.0],m);
            assert!(gray.iter().all(|x| (x-y).abs()<1e-12));
        }
    }

    #[test]
    fn controls() {
        let m = Matrix::Bt709;
        let gray = [0.25;3];
        assert_eq!(Brightness(0.25).apply(gray,m),[0.5;3]);
        assert_eq!(Contrast(2.0).apply(gray,m),[0.0;3]);
        assert!((Gamma(2.0).apply(gray,m)[0]-0.5).abs()<1e-12);
        assert_eq!(Curve(vec![(0.0,0.0),(0.5,1.0),(1.0,0.0)]).apply(gray,m),[0.5;3]);
        assert_eq!(Balance([0.25,0.0,-0.25]).apply(gray,m),[0.5,0.25,0.0]);
        assert_eq!(Mixer([[0.0,1.0,0.0];3]).apply([1.0,0.0,0.0],m),[0.0;3]);
        assert_eq!(temperature(6500.0),[1.0;3]);
        assert!(temperature(3000.0)[2]<1.0);
        let yuv = m.components(HueDegrees(90.0).apply(m.rgb([0.5,0.1,0.0]),m));
        assert!((yuv[2]-0.1).abs()<1e-12);
        assert_eq!(Levels { black:0.25,white:0.75,low:0.0,high:1.0 }.apply(gray,m),[0.0;3]);
        assert!(Gamma(0.0).check().is_err());
        assert!(Curve(vec![(0.0,0.0),(0.0,1.0),(1.0,0.0)]).check().is_err());
    }

    #[test]
    fn hdr_anchor_points() {
        assert!((display([0.5080784215;3],Hdr::Pq)[0]-0.1).abs()<1e-8);
        for hdr in [Hdr::Pq,Hdr::Hlg] {
            assert_eq!(sdr([0.0;3],hdr),[0.0;3]);
            assert!((sdr([1.0;3],hdr)[0]-1.0).abs()<1e-6);
        }
    }

    #[test]
    fn video_levels() {
        let f = Format { width:3,height:1,depth:10,layout:Layout::Rgb };
        let a = Encoding { matrix:Matrix::Bt709,limited:false };
        let src = Frame { format:f,planes:std::array::from_fn(|_| vec![0,1023,1023]) };
        let dst = process(&src,a,Format { layout:Layout::Yuv420,..f },Encoding { limited:true,..a },&[]).unwrap();
        assert_eq!(dst.planes,[vec![64,940,940],vec![512,512],vec![512,512]]);
    }
}
