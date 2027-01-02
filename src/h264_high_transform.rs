//! H.264 §8.5. The entropy decoder supplies one coefficient at a time.
//! Store each block in raster order, with the scaling list applied at the
//! same spatial position regardless of the scan used for the levels.
use super::{invalid_bitstream, tables, ScalingLists};
use crate::R;

pub struct LevelScale {
    by4: [[[u16;16];6];6],
    by8: [[[u16;64];6];6],
}

impl LevelScale {
    pub fn new(lists: &ScalingLists) -> Self {
        let mut scale = Self { by4:[[[0;16];6];6], by8:[[[0;64];6];6] };
        for list in 0..6 {
            for m in 0..6 {
                for (k, at) in tables::ZIGZAG_4X4.into_iter().enumerate() {
                    let class = [[0,2],[2,1]][at/4%2][at%2];
                    scale.by4[list][m][at] = u16::from(lists.l4[list][k]) * tables::LEVEL_SCALE_4X4[m][class] as u16;
                }
                for (k, at) in tables::ZIGZAG_8X8.into_iter().enumerate() {
                    scale.by8[list][m][at] = u16::from(lists.l8[list][k]) * tables::LEVEL_SCALE_8X8[m][at/8][at%8] as u16;
                }
            }
        }
        scale
    }
}

// Tables 8-13 and 8-14. Only coefficient levels follow the field
// scan. Scaling lists always use zig-zag order (§§8.5.6 and 8.5.7).
const FIELD_4X4: [usize; 16] = [
    0, 4, 1, 8, 12, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15,
];
const FIELD_8X8: [usize; 64] = [
    0, 8, 16, 1, 9, 24, 32, 17, 2, 25, 40, 48, 56, 33, 10, 3,
    18, 41, 49, 57, 26, 11, 4, 19, 34, 42, 50, 58, 27, 12, 5, 20,
    35, 43, 51, 59, 28, 13, 6, 21, 36, 44, 52, 60, 29, 14, 22, 37,
    45, 53, 61, 30, 7, 15, 38, 46, 54, 62, 23, 31, 39, 47, 55, 63,
];

#[derive(Clone, Copy)]
pub struct Quantiser {
    pub inter: bool,
    /// Primed QPs, including the bit-depth offsets (§8.5.8).
    pub qp: [i32;3],
    pub bypass: bool,
    pub depth: u32,
    pub chroma_depth: u32,
}

impl Quantiser {
    fn depth(self, plane: usize) -> u32 {
        if plane == 0 { self.depth } else { self.chroma_depth }
    }

    fn list4(self, plane: usize) -> usize { plane + 3 * usize::from(self.inter) }
}

pub struct Block<'a, const N: usize> {
    coeffs: &'a mut [i32;N],
    factors: Option<&'a [u16;N]>,
    shift: u32,
    bound: i32,
    invalid: bool,
}

impl<'a, const N: usize> Block<'a,N> {
    fn new(coeffs: &'a mut [i32;N], factors: Option<&'a [u16;N]>, qp: u32, depth: u32) -> Self {
        Self { coeffs, factors, shift:qp/6, bound:1 << (depth+7), invalid:false }
    }

    pub fn put_scanned(&mut self, field: bool, scan: usize, level: i32) {
        if scan >= N || self.shift > 14 || !(-self.bound..self.bound).contains(&level) {
            self.invalid = true;
            return;
        }
        let at = match N {
            64 => if field { FIELD_8X8[scan] } else { tables::ZIGZAG_8X8[scan] },
            16 => if field { FIELD_4X4[scan] } else { tables::ZIGZAG_4X4[scan] },
            // Chroma DC has its own order, independent of field coding
            // (equations 8-304 and 8-305).
            8 => [0,2,1,4,6,3,5,7][scan],
            _ => scan,
        };
        let value = if let Some(factors) = self.factors {
            // §§8.5.12.1, 8.5.13.1. At 14 bits the product needs up
            // to 21 + 14 + 14 magnitude bits before rounding.
            let bits = if N == 64 { 6 } else { 4 };
            let product = i64::from(level) * i64::from(factors[at]);
            let d = ((product << self.shift) + (1 << (bits-1))) >> bits;
            let bound = i64::from(self.bound);
            if !(-bound..bound).contains(&d) {
                self.invalid = true;
                return;
            }
            d as i32
        } else { level };
        self.coeffs[at] = value;
    }

    pub fn finish(self) -> R<()> {
        if self.invalid {
            return Err(invalid_bitstream("invalid H.264 scan index or coefficient outside the bit-depth bound"));
        }
        Ok(())
    }
}

fn dc<const N: usize>(depth: u32, read: impl FnOnce(&mut Block<N>) -> R<()>) -> R<[i32;N]> {
    let mut data = [0;N];
    let mut block = Block::new(&mut data,None,0,depth);
    read(&mut block)?;
    block.finish()?;
    Ok(data)
}

pub struct Coefficients {
    /// Each quadrant is one 8x8 block or four 4x4 blocks. Subsampled
    /// chroma uses the first four or eight 4x4 blocks in raster order.
    data: [[[i32;64];4];3],
    used: [u16;3],
}

impl Coefficients {
    pub fn new() -> Self { Self { data:[[[0;64];4];3], used:[0;3] } }

    pub fn clear(&mut self) {
        for (mask, data) in self.used.iter_mut().zip(&mut self.data) {
            if *mask != 0 { *data = [[0;64];4]; *mask = 0; }
        }
    }

    pub fn luma4<'a>(&'a mut self, plane: usize, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a,16> {
        let qp = q.qp[plane] as u32;
        let factors = &scale.by4[q.list4(plane)][(qp%6) as usize];
        let coeffs = &mut self.data[plane][block/4].as_chunks_mut().0[block%4];
        Block::new(coeffs,(!q.bypass).then_some(factors),qp,q.depth(plane))
    }

    pub fn luma8<'a>(&'a mut self, plane: usize, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a,64> {
        let qp = q.qp[plane] as u32;
        let factors = &scale.by8[2*plane+usize::from(q.inter)][(qp%6) as usize];
        Block::new(&mut self.data[plane][block],(!q.bypass).then_some(factors),qp,q.depth(plane))
    }

    pub fn chroma<'a>(&'a mut self, c: usize, block: usize, scale: &'a LevelScale, q: Quantiser) -> Block<'a,16> {
        self.luma4(c+1,block,scale,q)
    }

    pub fn use_luma(&mut self, plane: usize, block: usize, _ac: bool) {
        self.used[plane] |= 1 << block;
    }

    pub fn use_chroma(&mut self, c: usize, block: usize) {
        self.use_luma(c+1,block,true);
    }

    pub fn luma_dc(&mut self, plane: usize, scale: &LevelScale, q: Quantiser,
        read: impl FnOnce(&mut Block<16>) -> R<()>) -> R<()> {
        let levels = dc(q.depth(plane),read)?;
        let values = if q.bypass { levels } else { hadamard4x4(levels) };
        self.store_dc(plane,scale,q,values)
    }

    pub fn chroma_dc(&mut self, c: usize, scale: &LevelScale, q: Quantiser,
        read: impl FnOnce(&mut Block<4>) -> R<()>) -> R<()> {
        let levels = dc(q.chroma_depth,read)?;
        let values = if q.bypass { levels } else { hadamard2x2(levels) };
        self.store_dc(c+1,scale,q,values)
    }

    pub fn chroma_dc422(&mut self, c: usize, scale: &LevelScale, q: Quantiser,
        read: impl FnOnce(&mut Block<8>) -> R<()>) -> R<()> {
        let mut levels = dc(q.chroma_depth,read)?;
        if !q.bypass {
            // The 4x2 matrix product in equation 8-325.
            for row in levels.as_chunks_mut::<2>().0 {
                let (a,b) = (row[0],row[1]);
                row[0] = a+b;
                row[1] = a-b;
            }
            for col in 0..2 {
                let [a,b,c,d] = std::array::from_fn(|j| levels[2*j+col]);
                for (i,v) in [a+b+c+d,a+b-c-d,a-b-c+d,a-b+c-d].into_iter().enumerate() {
                    levels[2*i+col] = v;
                }
            }
        }
        self.store_dc(c+1,scale,q,levels)
    }

    fn store_dc<const N: usize>(&mut self, plane: usize, scale: &LevelScale, q: Quantiser, values: [i32;N]) -> R<()> {
        // §8.5.11.2 uses qPDC = QP'C + 3 for both the normalization
        // index and the shift of the 2x4 transform.
        if !(0..=87).contains(&q.qp[plane]) { return Err(invalid_bitstream("H.264 QP outside primed range")); }
        let qp = q.qp[plane] as usize + if N == 8 { 3 } else { 0 };
        let factor = i64::from(scale.by4[q.list4(plane)][qp%6][0]);
        let bound = 1i64 << (7+q.depth(plane));
        for (i,v) in values.into_iter().enumerate() {
            let mut v = i64::from(v);
            if !(-bound..bound).contains(&v) { return Err(invalid_bitstream("H.264 DC transform overflow")); }
            if !q.bypass {
                let product = (v*factor) << (qp/6);
                v = if N == 4 { product >> 5 } else { (product+32) >> 6 };
                if !(-bound..bound).contains(&v) { return Err(invalid_bitstream("H.264 DC scaling overflow")); }
            }
            if v != 0 {
                let block = if N == 16 { block_at(i%4,i/4) } else { i };
                self.data[plane][block/4][block%4*16] = v as i32;
                self.used[plane] |= 1 << block;
            }
        }
        Ok(())
    }

    pub fn residual(&self, plane: usize, q: Quantiser, by8: bool, subsampled: bool) -> R<Residual> {
        let depth = q.depth(plane);
        let mut residual = Residual { samples:[0;256], peak:(1 << depth)-1, bypass:q.bypass };
        let bound = 1 << (7+depth);
        let mut mask = self.used[plane];
        while mask != 0 {
            let block = mask.trailing_zeros() as usize;
            mask &= mask-1;
            let quadrant = &self.data[plane][block/4];
            if by8 {
                let x = block/4%2*8;
                let y = block/8*8;
                let rows = std::array::from_fn(|r| std::array::from_fn(|c| quadrant[8*r+c]));
                residual.put(x,y,rows,bound,pass8)?;
            } else {
                let (x,y) = if subsampled { (block%2,block/2) } else { super::luma4_pos(block) };
                let rows = std::array::from_fn(|r| std::array::from_fn(|c| quadrant[block%4*16+4*r+c]));
                residual.put(x*4,y*4,rows,bound,pass4)?;
            }
        }
        Ok(residual)
    }

    #[cfg(test)]
    pub fn has_same_levels(&self, other: &Self) -> bool { self.data == other.data }
}

pub fn block_at(x: usize, y: usize) -> usize {
    y/2*8 + x/2*4 + y%2*2 + x%2
}

pub struct Residual {
    samples: [i32;256],
    peak: i32,
    bypass: bool,
}

impl Residual {
    fn put<const N: usize>(&mut self, x: usize, y: usize, mut rows: [[i32;N];N],
        bound: i32, pass: fn([i32;N],i32) -> R<[i32;N]>) -> R<()> {
        if !self.bypass {
            // §§8.5.12–13. Round once, after the vertical pass.
            for row in &mut rows { *row = pass(*row,bound)?; }
            for c in 0..N {
                let column = pass(std::array::from_fn(|r| rows[r][c]),bound)?;
                for (r,v) in column.into_iter().enumerate() {
                    if v >= bound-32 { return Err(invalid_bitstream("H.264 residual rounding exceeds transform bound")); }
                    rows[r][c] = (v+32) >> 6;
                }
            }
        }
        for (r,row) in rows.into_iter().enumerate() {
            let start = (y+r)*16+x;
            self.samples[start..start+N].copy_from_slice(&row);
        }
        Ok(())
    }

    /// §8.5.15. Accumulate before clipping and across 4x4 boundaries
    /// when the prediction covers a whole luma or chroma macroblock.
    pub fn add(&mut self, plane: &mut [u16], at: usize, stride: usize, area: [usize;4], mode: Option<u8>) -> R<()> {
        let [x,y,w,h] = area;
        for r in 0..h {
            let dest = &mut plane[at+r*stride..at+r*stride+w];
            for (c,pixel) in dest.iter_mut().enumerate() {
                let index = (y+r)*16+x+c;
                if self.bypass {
                    let prev = match mode {
                        Some(0) if r != 0 => self.samples[index-16],
                        Some(1) if c != 0 => self.samples[index-1],
                        _ => 0,
                    };
                    self.samples[index] += prev;
                }
                let sample = i32::from(*pixel)+self.samples[index];
                if self.bypass && !(0..=self.peak).contains(&sample) {
                    return Err(invalid_bitstream("H.264 transform bypass would require sample clipping"));
                }
                *pixel = sample.clamp(0,self.peak) as u16;
            }
        }
        Ok(())
    }
}

// Inputs to each stage have at most 22 signed bits. Check all intermediate
// arrays as required by §§8.5.12.2 and 8.5.13.2 before the next stage.
fn checked<const N: usize>(values: [i32;N], bound: i32) -> R<[i32;N]> {
    if values.iter().any(|v| !(-bound..bound).contains(v)) {
        return Err(invalid_bitstream("H.264 inverse transform exceeds bit-depth bound"));
    }
    Ok(values)
}

fn pass4([a,b,c,d]: [i32;4], bound: i32) -> R<[i32;4]> {
    let [e0,e1,e2,e3] = checked([a+c,a-c,(b>>1)-d,b+(d>>1)],bound)?;
    checked([e0+e3,e1+e2,e1-e2,e0-e3],bound)
}

fn pass8([a,b,c,d,e,f,g,h]: [i32;8], bound: i32) -> R<[i32;8]> {
    let [e0,e1,e2,e3,e4,e5,e6,e7] = checked([
        a+e, f-d-h-(h>>1), a-e, b+h-d-(d>>1),
        (c>>1)-g, h-b+f+(f>>1), c+(g>>1), d+f+b+(b>>1),
    ],bound)?;
    let [f0,f1,f2,f3,f4,f5,f6,f7] = checked([
        e0+e6, e1+(e7>>2), e2+e4, e3+(e5>>2),
        e2-e4, (e3>>2)-e5, e0-e6, e7-(e1>>2),
    ],bound)?;
    checked([f0+f7,f2+f5,f4+f3,f6+f1,f6-f1,f4-f3,f2-f5,f0-f7],bound)
}

/// §8.5.10. The transform is its own transpose, so the result has its rows and
/// columns exchanged if the levels have.
fn hadamard4x4(levels: [i32; 16]) -> [i32; 16] {
    let pass = |m: [i32; 16]| -> [i32; 16] {
        std::array::from_fn(|i| {
            let [a, b, c, d] = std::array::from_fn(|k| m[4 * k + i % 4]);
            [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d][i / 4]
        })
    };
    let turned = |m: [i32; 16]| -> [i32; 16] { std::array::from_fn(|i| m[i % 4 * 4 + i / 4]) };
    turned(pass(turned(pass(levels))))
}

/// §8.5.11.1
fn hadamard2x2([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale() -> LevelScale {
        LevelScale::new(&ScalingLists { l4:[[16;16];6], l8:[[16;64];6] })
    }

    const Q: Quantiser = Quantiser { inter:false, qp:[0;3], bypass:false, depth:14, chroma_depth:14 };

    #[test]
    fn field_scaling_uses_component_and_raster_location() {
        let mut lists = ScalingLists { l4:[[16;16];6], l8:[[16;64];6] };
        lists.l4[2][2] = 32;
        lists.l8[4][2] = 64;
        let s = LevelScale::new(&lists);
        let mut t = Coefficients::new();
        let mut small = t.luma4(2,0,&s,Q);
        small.put_scanned(true,1,1);
        small.finish().unwrap();
        assert_eq!(t.data[2][0][4],26);
        let mut big = t.luma8(2,1,&s,Q);
        big.put_scanned(true,1,-1);
        big.finish().unwrap();
        assert_eq!(t.data[2][1][8],-19);
        let mut overflow = t.luma4(0,1,&s,Quantiser { qp:[87;3],..Q });
        overflow.put_scanned(false,0,1 << 20);
        assert!(overflow.finish().is_err());
    }

    #[test]
    fn chroma_422_dc() {
        let s = scale();
        let mut t = Coefficients::new();
        // Column one, row two of c. Its Hadamard signs are +--+ down
        // the first column and the opposite down the second column.
        t.chroma_dc422(1,&s,Q,|b| { b.put_scanned(false,6,64); Ok(()) }).unwrap();
        let r = t.residual(2,Q,false,true).unwrap();
        // qPDC=3, level scale=14*16, then (224+32)>>6.
        for y in 0..16 {
            for x in 0..8 {
                let sign = if (4..12).contains(&y) != (x>=4) { -1 } else { 1 };
                assert_eq!(r.samples[y*16+x],if sign > 0 { 4 } else { -3 });
            }
        }
    }

    #[test]
    fn bypass_accumulates_across_blocks() {
        let s = scale();
        let mut t = Coefficients::new();
        let q = Quantiser { bypass:true,..Q };
        t.chroma_dc422(0,&s,q,|b| {
            b.put_scanned(true,0,6);
            b.put_scanned(true,3,-1);
            Ok(())
        }).unwrap();
        let mut r = t.residual(1,q,false,true).unwrap();
        let mut image = [500;128];
        r.add(&mut image,0,8,[0,0,8,16],Some(0)).unwrap();
        for y in 0..16 {
            assert_eq!(image[8*y],if y < 8 { 506 } else { 505 });
        }
        t.clear();
        assert!(t.has_same_levels(&Coefficients::new()));
        t.luma_dc(0,&s,q,|b| { b.put_scanned(false,0,-1); Ok(()) }).unwrap();
        let mut r = t.residual(0,q,false,false).unwrap();
        assert!(r.add(&mut [0;256],0,16,[0,0,16,16],Some(1)).is_err());
    }
}
