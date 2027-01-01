//! HEVC Annex B encoder. Clause numbers refer to H.265 (01/2026).
use crate::{corrupt,unsupported,PErr,R};
mod bits;
mod cabac;
mod headers;
mod tables;
mod residual;
mod intra;
use cabac::{Cabac,State};

fn bad(why: &str) -> PErr { corrupt("invalid_bitstream",why) }

#[derive(Clone,Copy)]
pub struct Format {
    pub width: u32, pub height: u32,
    pub depth: u32, pub chroma_format: u32,
}

impl Format {
    fn sub(self, plane: usize) -> (u32,u32) {
        if plane == 0 { return (1,1); }
        match self.chroma_format { 1 => (2,2),2 => (2,1),_ => (1,1) }
    }

    fn coded(self) -> (u32,u32) { (self.width.next_multiple_of(32),self.height.next_multiple_of(32)) }

    /// Sample counts in display order Y, Cb, Cr. Monochrome has one plane.
    pub fn sizes(self) -> R<Vec<usize>> {
        if !(8..=16).contains(&self.depth) || self.chroma_format > 3 {
            return Err(unsupported("unsupported_codec","HEVC requires 8 to 16 bits and chroma format 0 to 3"));
        }
        if self.width == 0 || self.height == 0 { return Err(bad("empty HEVC picture")); }
        if self.width.max(self.height) > 16888 {
            return Err(unsupported("unsupported_codec","HEVC side exceeds level 6.2"));
        }
        let (w,h) = self.coded();
        if w*h > 35651584 || w.max(h).pow(2) > 8*35651584 {
            return Err(unsupported("unsupported_codec","HEVC picture exceeds level 6.2"));
        }
        let (sx,sy) = self.sub(1);
        if !self.width.is_multiple_of(sx) || !self.height.is_multiple_of(sy) {
            return Err(bad("HEVC dimensions not aligned to chroma samples"));
        }
        let n = (self.width*self.height) as usize;
        let mut sizes = vec![n];
        if self.chroma_format != 0 { sizes.resize(3,n/(sx*sy) as usize); }
        Ok(sizes)
    }

    fn validate(self, planes: &[&[u16]]) -> R<()> {
        let sizes = self.sizes()?;
        if planes.len() != sizes.len() { return Err(bad("wrong number of HEVC planes")); }
        for (k,(&plane,size)) in planes.iter().zip(sizes).enumerate() {
            if plane.len() != size { return Err(bad(&format!("HEVC plane {k}: expected {size} samples, got {}",plane.len()))); }
            if let Some(at) = plane.iter().position(|&v| v as u32 >= 1<<self.depth) {
                return Err(bad(&format!("HEVC plane {k}, sample {at} exceeds {} bits",self.depth)));
            }
        }
        Ok(())
    }

    fn pcm(self, data: &mut bits::Bits, planes: &[&[u16]], x: u32, y: u32) {
        for (k,&plane) in planes.iter().enumerate() {
            let (sx,sy) = self.sub(k);
            let (w,h) = (self.width/sx,self.height/sy);
            for j in y/sy..(y+32)/sy {
                let row = j.min(h-1)*w;
                for i in x/sx..(x+32)/sx {
                    data.put(self.depth,plane[(row+i.min(w-1)) as usize] as u32);
                }
            }
        }
    }

    /// Return one independently decodable access unit with its parameter sets.
    pub fn encode(self, planes: &[&[u16]]) -> R<Vec<u8>> {
        self.validate(planes)?;
        let mut out = Vec::new();
        let mut c = Cabac::new(headers::start(&mut out,self));
        let mut ctx = residual::Contexts::new();
        let (w,h) = self.coded();
        for y in (0..h).step_by(32) {
            let mut left = 1;
            for x in (0..w).step_by(32) {
                left = self.unit(&mut c,&mut ctx,planes,x,y,left);
                c.terminate(x+32 == w && y+32 == h);
            }
        }
        let start = out.len()+4;
        c.stream.nal(&mut out,20);
        let (sx,sy) = self.sub(1);
        let samples = w*h+if planes.len() > 1 { 2*w*h/(sx*sy) } else { 0 };
        stuff(&mut out,start,c.bins,samples as u64*self.depth as u64);
        Ok(out)
    }
}

// §9.3.5.7 counts bytes after emulation prevention, excluding the start code.
fn stuff(out: &mut Vec<u8>, start: usize, bins: u64, raw: u64) {
    let minimum = (3*(32*bins).saturating_sub(raw)).div_ceil(1024);
    while ((out.len()-start) as u64) < minimum { out.extend([0,0,3]); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format() -> Format { Format { width:34,height:18,depth:10,chroma_format:1 } }

    #[test]
    fn plane_sizes_and_cropping() {
        let mut f = format();
        assert_eq!(f.sizes().unwrap(),[612,153,153]);
        assert_eq!(f.coded(),(64,32));
        f.chroma_format = 2;
        assert_eq!(f.sizes().unwrap(),[612,306,306]);
        f.chroma_format = 3;
        assert_eq!(f.sizes().unwrap(),[612,612,612]);
        f.chroma_format = 0;
        assert_eq!(f.sizes().unwrap(),[612]);
    }

    #[test]
    fn reject_before_reading_planes() {
        for width in [0,1,4097,16888,u32::MAX] {
            assert!(Format { width,..format() }.sizes().is_err());
        }
        let f = format();
        assert!(f.encode(&[&[0;612]]).is_err());
        assert!(f.encode(&[&[0;612],&[0;153],&[0;154]]).is_err());
        assert!(f.encode(&[&[1024;612],&[0;153],&[0;153]]).is_err());
        assert!(f.encode(&[&[1023;612],&[0;153],&[0;153]]).is_ok());
    }
}

#[test]
fn stuffing_after_encapsulation() {
    let mut bytes = vec![1;7];
    stuff(&mut bytes,4,64,1024);
    assert_eq!(bytes.len(),7);
    stuff(&mut bytes,4,65,1024);
    assert_eq!(&bytes[7..],&[0,0,3]);
}
