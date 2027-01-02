//! Colour adjustments in normalized nonlinear RGB and Y'CbCr.
mod cube;
pub use cube::Cube;
use crate::math::{turn,exp2,log10};
use super::{bad,limit,Frame,Format,Layout,R,render};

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
