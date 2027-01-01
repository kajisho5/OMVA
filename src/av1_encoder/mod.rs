//! Lossless AV1 key frames in low-overhead OBU format.
use crate::{corrupt, unsupported, R};
mod coeff;
mod plane;
mod header;
mod symbol;
mod tables;
use symbol::Writer;

pub struct Encoder {
    w: usize,
    h: usize,
}

impl Encoder {
    pub fn new(w: usize, h: usize) -> R<Self> {
        if w == 0 || h == 0 {
            return Err(corrupt("invalid_bitstream", &format!("AV1 input has size {w}x{h}")));
        }
        if w > 4096 || h > 2304 {
            return Err(unsupported("dimensions_exceeded", &format!("AV1 single tile: {w}x{h} exceeds 4096x2304")));
        }
        Ok(Self { w, h })
    }

    pub fn frame_bytes(&self) -> usize {
        self.w * self.h + 2 * self.w.div_ceil(2) * self.h.div_ceil(2)
    }

    /// One raw planar YUV 4:2:0 picture, without row padding.
    pub fn encode(&self, raw: &[u8]) -> R<Vec<u8>> {
        if raw.len() != self.frame_bytes() {
            return Err(corrupt("invalid_bitstream", &format!("AV1 input: {} bytes, expected {}", raw.len(), self.frame_bytes())));
        }
        let luma = self.w*self.h;
        let (cw,ch) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let mut planes = Vec::new();
        if raw.iter().any(|&v| v != 128) {
            planes.push(plane::Plane::new(raw,self.w,self.h,2));
            planes.push(plane::Plane::new(&raw[luma..],cw,ch,1));
            planes.push(plane::Plane::new(&raw[luma+cw*ch..],cw,ch,1));
        }
        let cols = self.w.div_ceil(8);
        let rows = self.h.div_ceil(8);
        let mut t = Tile {
            planes, models: coeff::Models::new(),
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
            if n == 1 { self.out.symbol(&mut self.cfl, 0); }
            else { self.out.symbol(&mut self.uv, 0); }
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
        assert!(Encoder::new(usize::MAX, 1).is_err());
        assert!(Encoder::new(1, 0).is_err());
        assert_eq!(Encoder::new(3, 5).unwrap().frame_bytes(), 27);
        assert!(Encoder::new(3, 5).unwrap().encode(&[128;26]).is_err());
    }
}
