//! Planar video processing and timestamped filter chains.
pub mod color;
pub mod compose;
pub mod deinterlace;
pub mod geometry;
pub mod motion;
pub mod pixels;
pub mod restore;
pub mod scopes;
pub mod spatial;
pub mod test_sources;

use crate::{corrupt, unsupported, PErr, R};

fn bad(reason: &str) -> PErr { corrupt("invalid_bitstream", reason) }
fn limit(reason: &str) -> PErr { unsupported("unsupported_format", reason) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Rgb, Yuv444, Yuv422, Yuv420 }

impl Layout {
    pub fn sampling(self, channel: usize) -> (usize,usize) {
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
    pub fn check(self) -> R<()> {
        if !(8..=16).contains(&self.depth) { return Err(limit("expected 8 through 16 bits per sample")); }
        if self.width == 0 || self.height == 0 { return Err(bad("empty image dimensions")); }
        if self.width > (1<<25)/self.height { return Err(limit("image exceeds 32 Mi pixels")); }
        Ok(())
    }

    pub fn shape(self,c:usize) -> (usize,usize) {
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

mod catalog;
mod effects;
mod planes;
mod time;
mod spool;
mod chain;
pub mod recipe;
pub use catalog::{catalog,catalog_json,Arg,Config,Kind,Spec};
pub use chain::{Chain,Timed};
use catalog::Group;

#[cfg(test)]
mod integration;
