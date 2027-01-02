//! RFC 9043 FFV1. Supply a configuration record and complete frame packets
//! from the container. Raw samples have no left shift or row padding.
mod range;
mod lines;
mod params;
mod read;
mod write;

use crate::{corrupt, unsupported, PErr, R};
use lines::{Plane, State};
use params::Params;
pub use read::{format_of, is_key, Decoder};
pub use write::Encoder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: usize,
    pub height: usize,
    pub depth: u8,
    pub rgb: bool,
    pub chroma: bool,
    pub hsub: u8,
    pub vsub: u8,
    pub alpha: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub format: Format,
    /// Y, optional Cb and Cr, or R, G, B. Alpha comes last.
    pub planes: Vec<Vec<u16>>,
    pub keyframe: bool,
    /// 0 unknown, 1 top first, 2 bottom first, 3 progressive.
    pub picture_structure: u8,
    pub sar: [u32; 2],
}

fn bad(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("FFV1 {message}"))
}

fn invalid(message: &str) -> PErr {
    PErr::new("invalid_argument", "invalid_request", format!("FFV1 {message}"))
}

fn dimensions(w: usize, h: usize) -> R<()> {
    if w == 0 || h == 0 { return Err(invalid("zero frame dimension")); }
    if w > 65535 || h > 65535 || w*h > 1 << 24 {
        return Err(unsupported("unsupported_format", "FFV1 frame exceeds 65535 per axis or 2^24 pixels"));
    }
    Ok(())
}

impl Format {
    fn check(self) -> R<()> {
        dimensions(self.width,self.height)?;
        if !(1..=16).contains(&self.depth) || self.hsub > 4 || self.vsub > 4
            || self.rgb && (!self.chroma || self.hsub != 0 || self.vsub != 0)
        { return Err(invalid("depth, colour or component sampling")); }
        Ok(())
    }

    pub fn plane_count(self) -> usize {
        1 + 2*usize::from(self.chroma) + usize::from(self.alpha)
    }

    fn step(self, plane: usize) -> (usize,usize) {
        if self.chroma && matches!(plane,1|2) { (1 << self.hsub,1 << self.vsub) }
        else { (1,1) }
    }

    /// Only indexes less than plane_count are valid.
    pub fn plane_size(self, plane: usize) -> R<(usize,usize)> {
        self.check()?;
        if plane >= self.plane_count() { return Err(invalid("plane index")); }
        let (dx,dy) = self.step(plane);
        Ok((self.width.div_ceil(dx),self.height.div_ceil(dy)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: usize, y: usize, w: usize, h: usize,
}

impl Rect {
    fn pixels(self, p: &Params, f: Format) -> R<Self> {
        let x = self.x*f.width/p.cols;
        let y = self.y*f.height/p.rows;
        let w = (self.x+self.w)*f.width/p.cols - x;
        let h = (self.y+self.h)*f.height/p.rows - y;
        if w == 0 || h == 0 { return Err(bad("slice contains no pixels")); }
        Ok(Rect { x,y,w,h })
    }

    fn component(self, f: Format, i: usize) -> Self {
        let (dx,dy) = f.step(i);
        Self { x: self.x/dx, y:self.y/dy, w:self.w.div_ceil(dx), h:self.h.div_ceil(dy) }
    }
}

fn states(p: &Params, ids: &[usize]) -> Vec<State> {
    ids.iter().map(|&id| {
        if p.coder == 0 { State::rice(p.initial[id].len()) }
        else { State::Range(p.initial[id].clone()) }
    }).collect()
}

fn slice<'a>(f: Format, p: &'a Params, ids: &[usize], state: &'a mut [State],
             tables: &'a mut Vec<&'a [[i32;256];5]>) -> lines::Slice<'a> {
    tables.extend(ids.iter().map(|&id| &p.quant[id]));
    lines::Slice { depth: f.depth as usize, rgb:f.rgb, tables, states:state }
}

// Sections 3.7.2 and 3.7.2.1. For 9..15 bit RGB without alpha the
// historical channel permutation exchanges blue and green.
fn transform(f: Format, planes: &mut [Plane], inverse: bool) -> R<()> {
    if !f.rgb { return Ok(()); }
    let [red,green,blue,..] = planes else { return Err(bad("missing RGB component")); };
    let swap = (9..16).contains(&f.depth) && !f.alpha;
    let level = 1_i32 << f.depth;
    for ((x,y),z) in red.data.iter_mut().zip(&mut green.data).zip(&mut blue.data) {
        if inverse {
            let (cb,cr) = (*y-level,*z-level);
            let base = *x-((cb+cr)>>2);
            *x = base+cr;
            *y = if swap { base+cb } else { base };
            *z = if swap { base } else { base+cb };
        } else {
            let (base,other) = if swap { (*z,*y) } else { (*y,*z) };
            let (cb,cr) = (other-base,*x-base);
            *x = base+((cb+cr)>>2);
            *y = cb+level;
            *z = cr+level;
        }
    }
    Ok(())
}

// Bound thread count both by independent work and by image size.
// in_order keeps slice and error order even if a helper cannot start.
fn helpers(f: Format, count: usize) -> crate::parallel::Helpers {
    let workers = count.min(8).min(f.width*f.height / 65536);
    let workers = if workers > 1 { workers.min(crate::parallel::processors()) } else { 1 };
    crate::parallel::Helpers::new(workers - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray() -> Format {
        Format { width: 17, height: 9, depth: 8, rgb: false, chroma: false,
            hsub: 0, vsub: 0, alpha: false }
    }

    #[test]
    fn constant_and_ramp_round_trips() {
        for f in [gray(), Format { chroma:true,hsub:1,vsub:1,..gray() },
                  Format { rgb:true,chroma:true,depth:10,..gray() },
                  Format { rgb:true,chroma:true,alpha:true,depth:16,..gray() }] {
            let mut planes: Vec<Vec<u16>> = Vec::new();
            for i in 0..f.plane_count() {
                let (w,h) = f.plane_size(i).unwrap();
                planes.push((0..w*h).map(|n| ((n*257 + i*61) % (1 << f.depth)) as u16).collect());
            }
            for rice in [false,true] {
                if rice && f.depth > 8 { continue; }
                let encoder = Encoder::new(f,rice).unwrap();
                let mut decoder = Decoder::new(f.width,f.height,encoder.configuration()).unwrap();
                for input in [&planes, &planes.iter().map(|p| vec![0;p.len()]).collect()] {
                    let packet = encoder.encode(input).unwrap();
                    let frame = decoder.decode(&packet).unwrap();
                    assert_eq!(frame.format,f);
                    assert!(frame.keyframe);
                    assert_eq!(&frame.planes,input);
                }
            }
        }
    }

    #[test]
    fn slice_boundaries_parity_and_recovery() {
        let f = gray();
        let encoder = Encoder::new(f,false).unwrap();
        let mut decoder = Decoder::new(f.width,f.height,encoder.configuration()).unwrap();
        let data = encoder.encode(&[vec![91;153]]).unwrap();
        for n in 0..data.len() {
            assert!(decoder.decode(&data[..n]).is_err());
            let mut altered = data.clone();
            altered[n] ^= 1;
            assert!(decoder.decode(&altered).is_err());
        }
        assert!(decoder.decode(&data.repeat(2)).is_err());
        assert_eq!(decoder.decode(&data).unwrap().planes[0], [91;153]);
    }

    #[test]
    fn colour_exception_and_input_bounds() {
        let mut f = Format { rgb:true, chroma:true,depth:10,..gray() };
        let mut planes: Vec<_> = [23,42,13].map(|v| Plane { w:1,h:1,data:vec![v] }).into();
        transform(f,&mut planes,false).unwrap();
        assert_eq!(planes.iter().map(|p| p.data[0]).collect::<Vec<_>>(), [22,1053,1034]);
        transform(f,&mut planes,true).unwrap();
        assert_eq!(planes.iter().map(|p| p.data[0]).collect::<Vec<_>>(), [23,42,13]);
        assert!(Encoder::new(f,true).is_err());
        f.width = usize::MAX;
        assert!(Encoder::new(f,false).is_err());
        assert!(Decoder::new(f.width,1,&[]).is_err());
    }
}
