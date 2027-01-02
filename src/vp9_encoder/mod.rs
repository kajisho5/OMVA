//! VP9 video. Planar full-range BT.709, 8, 10 or 12 bits per sample.
use crate::{corrupt, unsupported, R};
mod bool_writer;
mod header;
mod coeff;
mod plane;
mod lossy;
mod lossy_tables;
mod inter;
mod transform;
mod filter;
mod motion;
pub use lossy::LossyEncoder;
mod tables;
use bool_writer::Writer;

/// Sampling codes 1, 2, 3 and 4 select 4:2:0, 4:2:2, 4:4:4 and 4:4:0.
pub struct Encoder {
    w: usize,
    h: usize,
    depth: usize,
    sampling: usize,
}

impl Encoder {
    pub fn new(w: usize, h: usize, depth: usize, sampling: usize) -> R<Self> {
        if w == 0 || h == 0 {
            return Err(corrupt("invalid_bitstream", &format!("VP9 input has size {w}x{h}")));
        }
        if w > 4096 || h > 2304 {
            return Err(unsupported("dimensions_exceeded", &format!("VP9 single tile: {w}x{h} exceeds 4096x2304")));
        }
        if !matches!(depth, 8 | 10 | 12) {
            return Err(unsupported("unsupported_bit_depth", &format!("VP9 input: {depth} bits")));
        }
        if !(1..=4).contains(&sampling) {
            return Err(unsupported("unsupported_chroma_format", &format!("VP9 input sampling {sampling}")));
        }
        Ok(Self { w, h, depth, sampling })
    }

    fn chroma(&self) -> (usize,usize) {
        let w = if self.sampling <= 2 { self.w.div_ceil(2) } else { self.w };
        let h = if matches!(self.sampling,1|4) { self.h.div_ceil(2) } else { self.h };
        (w,h)
    }

    pub fn frame_bytes(&self) -> usize {
        let (cw,ch) = self.chroma();
        (self.w * self.h + 2 * cw * ch) * self.depth.div_ceil(8)
    }

    /// One to four consecutive pictures. Each batch starts with a key frame.
    pub fn encode_batch(&self, raw: &[u8]) -> R<Vec<Vec<u8>>> {
        let n = self.frame_bytes();
        if raw.is_empty() || !raw.len().is_multiple_of(n) || raw.len() / n > 4 {
            return Err(corrupt("invalid_bitstream", &format!("VP9 batch: {} bytes for 1 to 4 frames of {n} bytes", raw.len())));
        }
        if raw.len() == n { return self.encode(raw).map(|v| vec![v]); }
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for (i,picture) in raw.chunks_exact(n).enumerate() {
                let job = if i != 0 && picture == &raw[(i-1)*n..i*n] {
                    None
                } else {
                    Some(std::thread::Builder::new().spawn_scoped(scope, move || self.encode(picture))
                        .map_err(|e| crate::io_err("backend_failure", &format!("VP9 worker {i}: {e}")))?)
                };
                jobs.push(job);
            }
            jobs.into_iter().enumerate().map(|(i,job)| {
                let Some(job) = job else { return Ok(self.repeat()); };
                job.join().map_err(|_| crate::io_err("backend_failure", &format!("VP9 worker {i} failed")))?
                    .map_err(|mut e| { e.message = format!("VP9 batch frame {i}: {}", e.message); e })
            }).collect()
        })
    }

    /// One raw picture in Y, U, V order. Wider samples are little-endian u16.
    pub fn encode(&self, raw: &[u8]) -> R<Vec<u8>> {
        if raw.len() != self.frame_bytes() {
            return Err(corrupt("invalid_bitstream", &format!("VP9 input: {} bytes, expected {}", raw.len(), self.frame_bytes())));
        }
        let bytes = self.depth.div_ceil(8);
        let mid = 1 << (self.depth - 1);
        let neutral = if bytes == 1 {
            raw.iter().all(|&v| v == 128)
        } else {
            let mut neutral = true;
            for (i,b) in raw.chunks_exact(2).enumerate() {
                let v = u16::from_le_bytes([b[0],b[1]]);
                if v >= 1 << self.depth {
                    return Err(corrupt("invalid_bitstream", &format!("VP9 sample {i}: {v} exceeds {} bits", self.depth)));
                }
                neutral &= i32::from(v) == mid;
            }
            neutral
        };
        let mut planes = Vec::new();
        if !neutral {
            planes.push(plane::Plane::new(raw,self.w,self.h,[2,2],mid));
            let (cw,ch) = self.chroma();
            let scale = [1 + (self.sampling > 2) as usize, 1 + matches!(self.sampling,2|3) as usize];
            for p in 0..2 {
                let offset = (self.w*self.h + p*cw*ch)*bytes;
                planes.push(plane::Plane::new(&raw[offset..],cw,ch,scale,mid));
            }
        }
        let cols = self.w.div_ceil(8);
        let rows = self.h.div_ceil(8);
        let mut t = Tile { planes, depth: self.depth, out: Writer::new(), top: vec![8;cols], left: vec![8;rows] };
        for r in (0..rows).step_by(8) {
            for c in (0..cols).step_by(8) {
                t.partition(c,r,8);
            }
        }
        Ok(self.frame(t.out.finish()))
    }
}

struct Tile {
    planes: Vec<plane::Plane>,
    depth: usize,
    out: Writer,
    top: Vec<usize>,
    left: Vec<usize>,
}

impl Tile {
    fn partition(&mut self, x: usize, y: usize, n: usize) {
        if x >= self.top.len() || y >= self.left.len() { return; }
        let end_x = (x+n).min(self.top.len());
        let end_y = (y+n).min(self.left.len());
        let a = self.top[x..end_x].iter().any(|&v| v < n);
        let l = self.left[y..end_y].iter().any(|&v| v < n);
        let ctx = 4*n.ilog2() as usize + 2*l as usize + a as usize;
        let p = tables::PARTITION[ctx];
        let h = n/2;
        let cols = x+h < self.top.len();
        let rows = y+h < self.left.len();
        if rows && cols {
            self.out.bit(p[0], false);
            self.top[x..end_x].fill(n);
            self.left[y..end_y].fill(n);
            let skip = self.planes.is_empty();
            let ctx = if skip { (x > 0) as usize + (y > 0) as usize } else { 0 };
            self.out.bit(tables::SKIP[ctx],skip);
            self.out.bit(tables::Y_DC,false);
            self.out.bit(tables::UV_DC,false);
            for (p,plane) in self.planes.iter_mut().enumerate() {
                plane.block(&mut self.out,self.depth,p.min(1),x,y,n);
            }
        } else {
            if cols { self.out.bit(p[1],true); }
            if rows { self.out.bit(p[2],true); }
            for dy in [0,h] {
                for dx in [0,h] { self.partition(x+dx,y+dy,h); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        for (s,n) in [27,35,33,45].into_iter().enumerate() {
            let code = [1,2,4,3][s];
            let enc = Encoder::new(3,5,10,code).unwrap();
            assert_eq!(enc.frame_bytes(), 2*n);
            assert!(enc.encode(&vec![0;n]).is_err());
        }
        assert!(Encoder::new(0,2,8,1).is_err());
        assert!(Encoder::new(usize::MAX,2,8,1).is_err());
        assert!(Encoder::new(1,1,11,1).is_err());
        assert!(Encoder::new(1,1,12,0).is_err());
    }
}

#[cfg(test)]
mod batch {
    use super::*;

    #[test]
    fn repeat_only_after_exact_match() {
        for (d,s,header) in [(8,1,&[0x88][..]), (8,2,&[0xa8]), (10,1,&[0x98]), (12,3,&[0xb4,0])] {
            let enc = Encoder::new(5,7,d,s).unwrap();
            let n = enc.frame_bytes();
            let mut raw = vec![0;4*n];
            raw[3*n-1] = 1;
            let batch = enc.encode_batch(&raw).unwrap();
            assert_eq!(batch[0], enc.encode(&raw[..n]).unwrap());
            assert_eq!(batch[1], header);
            assert_eq!(batch[2], enc.encode(&raw[2*n..3*n]).unwrap());
            assert_eq!(batch[3], batch[0]);
            assert!(enc.encode_batch(&raw[1..]).is_err());
            assert!(enc.encode_batch(&[]).is_err());
            assert!(enc.encode_batch(&raw.repeat(2)).is_err());
        }
    }

    #[test]
    fn high_bits() {
        let enc = Encoder::new(1,1,10,1).unwrap();
        assert!(enc.encode(&[255,3,0,0,0,0]).is_ok());
        assert!(enc.encode(&[0,4,0,0,0,0]).is_err());
    }
}
