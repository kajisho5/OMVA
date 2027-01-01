//! HEVC Annex B encoder. Clause numbers refer to H.265 (01/2026).
use crate::{corrupt,unsupported,PErr,R};
mod bits;
mod cabac;
mod headers;
mod tables;
mod quant_tables;
mod quant;
mod lossy;
pub use lossy::LossyEncoder;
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
        Ok(self.picture(planes,&[],0))
    }

    fn picture(self, planes: &[&[u16]], reference: &[&[u16]], poc: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let mut c = Cabac::new(headers::start(&mut out,self,poc));
        let mut ctx = residual::Contexts::new(poc != 0);
        let (w,h) = self.coded();
        let mut above = vec![false;(w/32) as usize];
        for y in (0..h).step_by(32) {
            let mut left = 1;
            let mut skipped = false;
            for x in (0..w).step_by(32) {
                let top = &mut above[(x/32) as usize];
                let neighbours = *top as usize+skipped as usize;
                (left,skipped) = self.unit(&mut c,&mut ctx,planes,reference,(x,y),left,neighbours);
                *top = skipped;
                c.terminate(x+32 == w && y+32 == h);
            }
        }
        let start = out.len()+4;
        c.stream.nal(&mut out,if poc == 0 { 20 } else { 1 });
        let (sx,sy) = self.sub(1);
        let samples = w*h+if planes.len() > 1 { 2*w*h/(sx*sy) } else { 0 };
        stuff(&mut out,start,c.bins,samples as u64*self.depth as u64);
        out
    }
}

/// Consecutive raw frames, with an IDR every 256 pictures. Depths above
/// twelve use the intra-only range extension profile.
pub struct Encoder {
    format: Format, previous: Vec<Vec<u16>>, poc: u8,
}

impl Encoder {
    pub fn new(format: Format) -> R<Self> {
        format.sizes()?;
        Ok(Self { format,previous:Vec::new(),poc:0 })
    }

    pub fn encode(&mut self, planes: &[&[u16]]) -> R<Vec<u8>> {
        let mut result = self.encode_batch(&[planes])?;
        Ok(result.remove(0))
    }

    /// Encode in display order. A lossless reference is identical to the
    /// preceding input, so the pictures may be coded concurrently. Validate
    /// the whole batch before a worker can read another picture's samples.
    pub fn encode_batch(&mut self, frames: &[&[&[u16]]]) -> R<Vec<Vec<u8>>> {
        for &frame in frames { self.format.validate(frame)?; }
        let Some(&planes) = frames.last() else { return Ok(Vec::new()); };
        let previous: Vec<_> = self.previous.iter().map(Vec::as_slice).collect();
        let encode = |i:usize| {
            let poc = if self.format.depth > 12 { 0 } else { self.poc.wrapping_add(i as u8) };
            let reference = if poc == 0 { &[][..] } else if i == 0 { &previous[..] } else { frames[i-1] };
            self.format.picture(frames[i],reference,poc)
        };
        let workers = if frames.len() == 1 || self.format.width*self.format.height < 65536 { 1 }
            else { std::thread::available_parallelism().map_or(1,|v| v.get().min(4)) };
        let mut out = Vec::with_capacity(frames.len());
        for start in (0..frames.len()).step_by(workers) {
            let end = (start+workers).min(frames.len());
            if start+1 == end { out.push(encode(start)); continue; }
            std::thread::scope(|scope| {
                let tasks: Vec<_> = (start+1..end).map(|i| {
                    std::thread::Builder::new().spawn_scoped(scope,move || encode(i))
                }).collect();
                out.push(encode(start));
                for (i,task) in (start+1..end).zip(tasks) {
                    out.push(match task {
                        Ok(handle) => handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
                        Err(_) => encode(i),
                    });
                }
            });
        }
        if self.format.depth <= 12 {
            self.poc = self.poc.wrapping_add(frames.len() as u8);
            if self.poc == 0 { self.previous.clear(); }
            else if self.previous.is_empty() { self.previous = planes.iter().map(|p| p.to_vec()).collect(); }
            else {
                for (prev,p) in self.previous.iter_mut().zip(planes) { prev.copy_from_slice(p); }
            }
        }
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

#[test]
fn skip_and_refresh() {
    let f = Format { width:64,height:32,depth:8,chroma_format:0 };
    let mut e = Encoder::new(f).unwrap();
    let plane = [47;2048];
    let idr = e.encode(&[&plane]).unwrap();
    assert_eq!(idr[4]>>1,32);
    for i in 1..=255 {
        assert_eq!(e.poc,i);
        let p = e.encode(&[&plane]).unwrap();
        assert_eq!(p[4]>>1,1);
        assert!(p.len() < 20);
    }
    assert_eq!(e.encode(&[&plane]).unwrap(),idr);
}

#[test]
fn failed_frame_keeps_reference() {
    let mut e = Encoder::new(Format { width:32,height:32,depth:10,chroma_format:0 }).unwrap();
    let mut other = Encoder::new(e.format).unwrap();
    let plane = [400;1024];
    for enc in [&mut e,&mut other] { enc.encode(&[&plane]).unwrap(); }
    assert!(e.encode(&[&[1024;1024]]).is_err());
    assert_eq!(e.encode(&[&plane]).unwrap(),other.encode(&[&plane]).unwrap());
}

#[test]
fn compare_every_plane_before_skip() {
    let f = Format { width:34,height:34,depth:8,chroma_format:1 };
    let p = vec![vec![0;1156],vec![1;289],vec![2;289]];
    let mut other = p.clone();
    other[2][288] = 3;
    let planes = [&p[0][..],&p[1][..],&p[2][..]];
    let other = [&other[0][..],&other[1][..],&other[2][..]];
    assert!(f.unchanged(&planes,&other,0,0));
    assert!(!f.unchanged(&planes,&other,32,32));
}

#[test]
fn batches_match_sequential_across_idr() {
    let mut e = Encoder::new(Format { width:256,height:256,depth:8,chroma_format:0 }).unwrap();
    let mut seq = Encoder::new(e.format).unwrap();
    let a = vec![15;65536];
    let b = vec![17;65536];
    for enc in [&mut e,&mut seq] {
        enc.encode(&[&a]).unwrap();
        enc.poc = 254;
    }
    let frames: [&[&[u16]];5] = [&[&a],&[&b],&[&b],&[&b],&[&a]];
    assert!(e.encode_batch(&[frames[0],&[&a[..64]]]).is_err());
    assert_eq!(e.poc,254);
    let expected: Vec<_> = frames.iter().map(|p| seq.encode(p).unwrap()).collect();
    assert_eq!(e.encode_batch(&frames).unwrap(),expected);
    assert_eq!(e.encode(&[&a]).unwrap(),seq.encode(&[&a]).unwrap());
}
