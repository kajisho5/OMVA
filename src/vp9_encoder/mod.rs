//! Lossless VP9 video. Planar full-range BT.709, 8, 10 or 12 bits per sample.
use crate::{corrupt, unsupported, R};
mod bool_writer;
mod header;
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

    /// One raw picture in Y, U, V order. Wider samples are little-endian u16.
    pub fn encode(&self, raw: &[u8]) -> R<Vec<u8>> {
        if raw.len() != self.frame_bytes() {
            return Err(corrupt("invalid_bitstream", &format!("VP9 input: {} bytes, expected {}", raw.len(), self.frame_bytes())));
        }
        let neutral = if self.depth == 8 {
            raw.iter().all(|&v| v == 128)
        } else {
            raw.chunks_exact(2).all(|b| u16::from_le_bytes([b[0],b[1]]) == 1 << (self.depth - 1))
        };
        if !neutral { return Err(unsupported("unsupported_profile","VP9 input: only neutral pictures in this stage")); }
        let cols = self.w.div_ceil(8);
        let rows = self.h.div_ceil(8);
        let mut t = Tile { out: Writer::new(), top: vec![8;cols], left: vec![8;rows] };
        for r in (0..rows).step_by(8) {
            for c in (0..cols).step_by(8) {
                t.partition(c,r,8);
            }
        }
        Ok(self.frame(t.out.finish()))
    }
}

struct Tile {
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
            self.out.bit(tables::SKIP[(x > 0) as usize + (y > 0) as usize],true);
            self.out.bit(tables::Y_DC,false);
            self.out.bit(tables::UV_DC,false);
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
