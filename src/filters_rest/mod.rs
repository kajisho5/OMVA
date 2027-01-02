//! In-memory filters. Plane coordinates use that component's own sample grid.
//! Time values are integer ticks in one caller-supplied time base.
use crate::{corrupt,unsupported,PErr,R};
mod temporal;
mod spatial;
mod spectrum;
mod audio;
mod lines;
pub use temporal::*;
pub use spatial::*;
pub use spectrum::*;
pub use audio::*;
pub use lines::*;

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",&format!("filters: {s}")) }
fn limit(s:&str) -> PErr { unsupported("unsupported_format",&format!("filters: {s}")) }

const MAX:usize = 16_777_216;
fn area(w:usize,h:usize) -> R<usize> {
    w.checked_mul(h).filter(|n| (1..=MAX).contains(n)).ok_or_else(|| limit("empty or oversized plane"))
}

#[derive(Clone,Copy)]
pub enum Chroma { C420,C422,C444 }

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Plane {
    w:usize,
    h:usize,
    depth:u8,
    data:Vec<u16>,
}
impl Plane {
    pub fn new(w:usize,h:usize,depth:u8,data:Vec<u16>) -> R<Self> {
        if area(w,h)?!=data.len() || !(8..=16).contains(&depth) { return Err(bad("sample count or depth")); }
        if data.iter().any(|&x| u32::from(x)>=1<<depth) { return Err(bad("sample exceeds depth")); }
        Ok(Self {w,h,depth,data})
    }
    pub fn size(&self) -> (usize,usize) { (self.w,self.h) }
    pub fn samples(&self) -> &[u16] { &self.data }
    fn max(&self) -> u16 { ((1u32<<self.depth)-1) as u16 }
    fn at(&self,x:usize,y:usize) -> u16 { self.data[y*self.w+x] }
    fn same(&self,b:&Self) -> R<()> {
        if self.size()!=b.size() || self.depth!=b.depth { return Err(bad("incompatible planes")); }
        Ok(())
    }
    fn map(&self,mut f:impl FnMut(usize,usize)->f64) -> Self {
        let mut out = self.clone();
        for (i,x) in out.data.iter_mut().enumerate() {
            *x = f(i%self.w,i/self.w).round().clamp(0.0,self.max().into()) as u16;
        }
        out
    }
}

pub fn yuv(y:Plane,u:Plane,v:Plane,format:Chroma) -> R<[Plane;3]> {
    u.same(&v)?;
    let w = if matches!(format,Chroma::C444) {y.w} else {y.w.div_ceil(2)};
    let h = if matches!(format,Chroma::C420) {y.h.div_ceil(2)} else {y.h};
    if u.size()!=(w,h) || y.depth!=u.depth { return Err(bad("chroma grid or bit depth")); }
    Ok([y,u,v])
}

#[cfg(test)]
mod tests;
