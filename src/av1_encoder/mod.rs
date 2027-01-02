//! AV1 encoding in low-overhead OBU format.
use crate::{corrupt, unsupported, R};
mod coeff;
mod levels;
mod palette;
mod lossy;
mod filter;
mod motion;
mod stack;
mod inter;
mod inter_tables;
mod modes;
mod transform;
pub use lossy::LossyEncoder;
mod plane;
mod header;
mod symbol;
mod tables;
use symbol::Writer;

/// Sampling codes 0 through 3 mean monochrome, 4:2:0, 4:2:2 and 4:4:4.
pub struct Encoder {
    depth: usize,
    sampling: usize,
    w: usize,
    h: usize,
}

impl Encoder {
    pub fn new(w: usize, h: usize, depth: usize, sampling: usize) -> R<Self> {
        if w == 0 || h == 0 {
            return Err(corrupt("invalid_bitstream", &format!("AV1 input has size {w}x{h}")));
        }
        if w > 4096 || h > 2304 {
            return Err(unsupported("dimensions_exceeded", &format!("AV1 single tile: {w}x{h} exceeds 4096x2304")));
        }
        if !matches!(depth, 8 | 10 | 12) {
            return Err(unsupported("unsupported_bit_depth", &format!("AV1 input: {depth} bits")));
        }
        if sampling > 3 {
            return Err(unsupported("unsupported_chroma_format", &format!("AV1 input sampling {sampling}")));
        }
        Ok(Self { w, h, depth, sampling })
    }

    fn chroma(&self) -> (usize,usize) {
        match self.sampling {
            0 => (0,0),
            1 => (self.w.div_ceil(2),self.h.div_ceil(2)),
            2 => (self.w.div_ceil(2),self.h),
            _ => (self.w,self.h),
        }
    }

    pub fn frame_bytes(&self) -> usize {
        let (cw,ch) = self.chroma();
        (self.w * self.h + 2 * cw * ch) * self.depth.div_ceil(8)
    }

    /// Encode one to four consecutive pictures, returning one temporal unit per picture.
    pub fn encode_batch(&self, raw: &[u8]) -> R<Vec<Vec<u8>>> {
        let n = self.frame_bytes();
        if raw.is_empty() || !raw.len().is_multiple_of(n) || raw.len() / n > 4 {
            return Err(corrupt("invalid_bitstream", &format!("AV1 batch: {} bytes for 1 to 4 frames of {n} bytes", raw.len())));
        }
        if raw.len() == n { return self.encode(raw).map(|unit| vec![unit]); }
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for (i,picture) in raw.chunks_exact(n).enumerate() {
                let job = std::thread::Builder::new().spawn_scoped(scope, move || self.encode(picture))
                    .map_err(|e| crate::io_err("backend_failure", &format!("AV1 worker {i}: {e}")))?;
                jobs.push(job);
            }
            jobs.into_iter().enumerate().map(|(i,job)| {
                job.join().map_err(|_| crate::io_err("backend_failure", &format!("AV1 worker {i} failed")))?
                    .map_err(|mut e| { e.message = format!("AV1 batch frame {i}: {}", e.message); e })
            }).collect()
        })
    }

    /// One raw planar picture without row padding. Samples above 8 bits are little-endian u16.
    pub fn encode(&self, raw: &[u8]) -> R<Vec<u8>> {
        if raw.len() != self.frame_bytes() {
            return Err(corrupt("invalid_bitstream", &format!("AV1 input: {} bytes, expected {}", raw.len(), self.frame_bytes())));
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
                    return Err(corrupt("invalid_bitstream", &format!("AV1 sample {i}: {v} exceeds {} bits", self.depth)));
                }
                neutral &= i32::from(v) == mid;
            }
            neutral
        };
        let mut planes = Vec::new();
        if !neutral {
            planes.push(plane::Plane::new(raw,self.w,self.h,[2,2],mid));
            if self.sampling != 0 {
                let (cw,ch) = self.chroma();
                let scale = [1 + (self.sampling == 3) as usize, 1 + (self.sampling != 1) as usize];
                for p in 0..2 {
                    let offset = (self.w*self.h + p*cw*ch)*bytes;
                    planes.push(plane::Plane::new(&raw[offset..],cw,ch,scale,mid));
                }
            }
        }
        let cols = self.w.div_ceil(8);
        let rows = self.h.div_ceil(8);
        let mut t = Tile {
            sampling: self.sampling, planes, models: coeff::Models::new(),
            out: Writer::new(), top: vec![8; cols], left: vec![8; rows],
            small: tables::SMALL, large: tables::LARGE, skip: tables::SKIP,
            y: tables::Y, uv: tables::UV, cfl: tables::CFL,
        };
        for r in (0..rows).step_by(8) {
            for c in (0..cols).step_by(8) {
                t.partition(c, r, 8);
            }
        }
        Ok(self.unit(t.out.finish()))
    }
}

struct Tile {
    sampling: usize,
    planes: Vec<plane::Plane>,
    models: coeff::Models,
    out: Writer,
    top: Vec<usize>,
    left: Vec<usize>,
    small: [[u16; 5]; 4],
    large: [[[u16; 11]; 4]; 3],
    skip: [[u16; 3]; 3],
    y: [u16; 14],
    uv: [u16; 14],
    cfl: [u16; 15],
}

impl Tile {
    // Partition in 8x8 units. Split only where a square cannot be signalled.
    fn partition(&mut self, x: usize, y: usize, n: usize) {
        if x >= self.top.len() || y >= self.left.len() { return; }
        let ctx = (self.top[x] < n) as usize + 2 * (self.left[y] < n) as usize;
        let h = n / 2;
        let cols = x + h < self.top.len();
        let rows = y + h < self.left.len();
        if rows && cols {
            if n == 1 {
                self.out.symbol(&mut self.small[ctx], 0);
            } else {
                self.out.symbol(&mut self.large[n.ilog2() as usize - 1][ctx], 0);
            }
            let end_x = (x+n).min(self.top.len());
            let end_y = (y+n).min(self.left.len());
            self.top[x..end_x].fill(n);
            self.left[y..end_y].fill(n);
            let skip = self.planes.is_empty() as usize;
            let ctx = skip * ((x > 0) as usize + (y > 0) as usize);
            self.out.symbol(&mut self.skip[ctx], skip);
            self.out.symbol(&mut self.y, 0);
            if self.sampling == 1 && n == 1 {
                self.out.symbol(&mut self.cfl, 0);
            } else if self.sampling != 0 {
                self.out.symbol(&mut self.uv, 0);
            }
            for (p, plane) in self.planes.iter_mut().enumerate() {
                plane.block(&mut self.out, &mut self.models, p.min(1), x, y, n);
            }
        } else {
            if rows || cols {
                let p = &self.large[n.ilog2() as usize - 1][ctx];
                let set = if cols { [2,3,4,6,7,9] } else { [1,3,4,5,6,8] };
                let sum = set.iter().map(|&i| p[i] - p[i-1]).sum::<u16>();
                self.out.symbol(&mut [32768-sum,32768,0], 1);
            }
            for dy in [0,h] {
                for dx in [0,h] { self.partition(x+dx, y+dy, h); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry() {
        assert!(Encoder::new(usize::MAX, 1, 8, 1).is_err());
        assert!(Encoder::new(1, 0, 8, 1).is_err());
        assert_eq!(Encoder::new(3, 5, 8, 1).unwrap().frame_bytes(), 27);
        assert!(Encoder::new(3, 5, 8, 1).unwrap().encode(&[128;26]).is_err());
    }
}

#[cfg(test)]
mod signals {
    use super::*;

    #[test]
    fn sample_limits() {
        for d in [0,7,9,11,13,usize::MAX] {
            assert!(Encoder::new(1,1,d,0).is_err());
        }
        assert!(Encoder::new(1,1,10,4).is_err());
        let enc = Encoder::new(1,1,10,0).unwrap();
        assert!(enc.encode(&[255,3]).is_ok());
        assert!(enc.encode(&[0,4]).is_err());
    }

    #[test]
    fn odd_sizes() {
        for (s,n) in [15,27,35,45].into_iter().enumerate() {
            assert_eq!(Encoder::new(3,5,12,s).unwrap().frame_bytes(), n*2);
        }
    }
}

#[cfg(test)]
mod parallel {
    use super::*;

    #[test]
    fn identical_in_decode_order() {
        let enc = Encoder::new(17,33,8,2).unwrap();
        let raw: Vec<_> = (0..4*enc.frame_bytes()).map(|i| i as u8).collect();
        let batch = enc.encode_batch(&raw).unwrap();
        assert_eq!(batch.len(), 4);
        for (unit,picture) in batch.iter().zip(raw.chunks_exact(enc.frame_bytes())) {
            assert_eq!(unit, &enc.encode(picture).unwrap());
        }
        assert!(enc.encode_batch(&raw[1..]).is_err());
        assert!(enc.encode_batch(&[]).is_err());
        assert!(enc.encode_batch(&raw.repeat(2)).is_err());
    }
}
