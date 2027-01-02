//! Coding trees, transform trees and reconstruction (§7.3.8, §8.4 and §8.6).

use super::*;
use std::sync::OnceLock;
use cabac::{Cabac, Contexts};
use tables::*;
mod inter;
mod partitions;
mod filter;
use inter::{Lists, Motion};

#[derive(Default, Clone, Copy)]
struct Block {
    // Maximum tree depth is six. Luma QP is in -48..=51 even at 16 bits.
    depth: u8,
    mode: u8,
    chroma: u8,
    derived: bool,
    qp: i8,
    ready: [bool; 3],
    skip: bool,
    motion: Motion,
    unfiltered: bool,
    nonzero: bool,
    transform: [bool; 2],
    prediction: [bool; 2],
}

// Use the sequence depth once, before entering the block and sample loops.
pub(super) enum Planes {
    Bytes(Vec<Vec<u8>>),
    Words(Vec<Vec<u16>>),
}

pub(super) trait Sample: Copy + Default + Ord + Send + Sync {
    fn word(self) -> u16;
    fn clipped(value: u16) -> Self;
    fn pack(planes: Vec<Vec<Self>>) -> Planes;
    fn unpack(planes: &Planes) -> Option<&[Vec<Self>]>;
}

impl Sample for u8 {
    fn word(self) -> u16 { self as u16 }
    fn clipped(value: u16) -> Self { value as u8 }
    fn pack(planes: Vec<Vec<Self>>) -> Planes { Planes::Bytes(planes) }
    fn unpack(planes: &Planes) -> Option<&[Vec<Self>]> {
        if let Planes::Bytes(data) = planes { Some(data) } else { None }
    }
}

impl Sample for u16 {
    fn word(self) -> u16 { self }
    fn clipped(value: u16) -> Self { value }
    fn pack(planes: Vec<Vec<Self>>) -> Planes { Planes::Words(planes) }
    fn unpack(planes: &Planes) -> Option<&[Vec<Self>]> {
        if let Planes::Words(data) = planes { Some(data) } else { None }
    }
}

struct PictureData<T = u16> {
    width: usize,
    height: usize,
    planes: Vec<Vec<T>>,
    blocks: Vec<Block>,
    ctus: Vec<filter::Ctu>,
}

impl<T: Sample> PictureData<T> {
    fn new(s: &Sps) -> Self {
        let count = if s.format == 0 { 1 } else { 3 };
        Self { width: s.width as usize, height: s.height as usize, planes: vec![Vec::new(); count], blocks: Vec::new(), ctus: Vec::new() }
    }

    // Grow by one CTB row as the data arrive.
    fn row(&mut self, s: &Sps, y: usize) -> R<()> {
        let bottom = (y + s.ctb as usize).min(self.height);
        if self.planes[0].len() >= self.width * bottom { return Ok(()); }
        for (i, plane) in self.planes.iter_mut().enumerate() {
            let (sx, sy) = s.subsampling(i);
            let len = self.width / sx * (bottom / sy);
            plane.try_reserve(len.saturating_sub(plane.len())).map_err(|_| invalid("HEVC plane too large"))?;
            plane.resize(len, T::default());
        }
        let len = self.width / 4 * (bottom / 4);
        self.blocks.try_reserve(len.saturating_sub(self.blocks.len())).map_err(|_| invalid("HEVC grid too large"))?;
        self.blocks.resize(len, Block::default());
        Ok(())
    }

    fn block(&self, x: usize, y: usize) -> Block {
        self.blocks[y / 4 * (self.width / 4) + x / 4]
    }

    fn update(&mut self, x: usize, y: usize, w: usize, h: usize, mut f: impl FnMut(&mut Block)) {
        let stride = self.width / 4;
        for row in y/4..(y+h)/4 {
            let start = row * stride + x/4;
            for b in &mut self.blocks[start..start + w/4] { f(b); }
        }
    }

    fn edges(&mut self, x: usize, y: usize, w: usize, h: usize, transform: bool) {
        self.update(x, y, 4, h, |b| if transform { b.transform[0] = true; } else { b.prediction[0] = true; });
        self.update(x, y, w, 4, |b| if transform { b.transform[1] = true; } else { b.prediction[1] = true; });
    }

    fn write(&mut self, s: &Sps, plane: usize, x: usize, y: usize, w: usize, h: usize, values: &[i32]) {
        let (sx, sy) = s.subsampling(plane);
        let stride = self.width / sx;
        let max = (1 << s.depths[(plane != 0) as usize]) - 1;
        for j in 0..h {
            let start = (y+j)*stride + x;
            for (dst, &src) in self.planes[plane][start..start+w].iter_mut().zip(&values[j*w..]) {
                *dst = T::clipped(src.clamp(0, max) as u16);
            }
        }
        self.update(x*sx, y*sy, w*sx, h*sy, |b| b.ready[plane] = true);
    }

    fn save(self, s: &Sps, poc: i32, irap: bool) -> Saved {
        // Temporal prediction addresses only the top-left sample of each 16x16 region.
        let mut motion = Vec::new();
        for y in (0..self.height).step_by(16) {
            for x in (0..self.width).step_by(16) { motion.push(self.block(x,y).motion); }
        }
        Saved { poc, irap, planes: T::pack(self.planes), motion, width: self.width, height: self.height,
            crop: s.crop, format: s.format, depths: s.depths, color: s.color, aspect: s.aspect }
    }
}

/// A picture that others can refer to before it has been decoded. Whoever needs its
/// samples waits for them.
pub(super) struct Slot {
    pub poc: i32,
    saved: OnceLock<Option<Saved>>,
}

impl Slot {
    pub fn new(poc: i32) -> Arc<Slot> {
        Arc::new(Slot { poc, saved: OnceLock::new() })
    }

    /// `None` if it could not be decoded. What was set first stays.
    pub fn set(&self, saved: Option<Saved>) {
        let _ = self.saved.set(saved);
    }

    pub fn get(&self, helpers: &Helpers) -> R<&Saved> {
        let saved = match self.saved.get() {
            Some(saved) => saved,
            None => helpers.while_waiting(|| self.saved.wait()),
        };
        saved.as_ref().ok_or_else(|| invalid("a picture that this one refers to could not be decoded"))
    }
}

pub(super) struct Saved {
    poc: i32,
    irap: bool,
    planes: Planes,
    motion: Vec<Motion>,
    width: usize,
    height: usize,
    crop: [u32; 4],
    format: u32,
    depths: [u32; 2],
    color: ColorInfo,
    aspect: Option<(u16, u16)>,
}

impl Saved {
    pub(super) fn luma(&self) -> Luma<'_> {
        let [left, right, top, bottom] = self.crop;
        let first = top as usize * self.width + left as usize;
        Luma {
            data: match &self.planes {
                Planes::Bytes(data) => LumaData::Bytes(&data[0][first..]),
                Planes::Words(data) => LumaData::Words(&data[0][first..]),
            },
            stride: self.width,
            width: self.width as u32 - left - right,
            height: self.height as u32 - top - bottom,
            depth: self.depths[0],
            full_range: self.color.full_range,
        }
    }

    pub(super) fn frame(&self, index: u32) -> Frame {
        match &self.planes {
            Planes::Bytes(data) => self.crop_frame(index, data, |v| v as u16),
            Planes::Words(data) => self.crop_frame(index, data, |v| v),
        }
    }

    pub(super) fn native(&self, index: u32) -> NativeFrame {
        match &self.planes {
            Planes::Bytes(data) => NativeFrame::Bytes(self.crop_frame(index, data, |v| v)),
            Planes::Words(data) => NativeFrame::Words(self.crop_frame(index, data, |v| v)),
        }
    }

    fn rows<'a, T>(&self, i: usize, data: &'a [T]) -> impl Iterator<Item = &'a [T]> {
        let [left, right, top, bottom] = self.crop;
        let width = self.width as u32 - left - right;
        let height = self.height as u32 - top - bottom;
        let sx = if i > 0 && self.format != 3 { 2 } else { 1 };
        let sy = if i > 0 && self.format == 1 { 2 } else { 1 };
        let stride = self.width / sx;
        let w = width as usize / sx;
        let h = height as usize / sy;
        let first = top as usize / sy * stride + left as usize / sx;
        (0..h).map(move |y| &data[first+y*stride..][..w])
    }

    pub(super) fn write_planar(&self, out: &mut impl std::io::Write) -> R<()> {
        use crate::output::write_failed;
        match &self.planes {
            Planes::Bytes(data) => {
                for (i, plane) in data.iter().enumerate() {
                    for row in self.rows(i, plane) { out.write_all(row).map_err(write_failed)?; }
                }
            }
            Planes::Words(data) => {
                let mut bytes = Vec::with_capacity(self.width * 2);
                for (i, plane) in data.iter().enumerate() {
                    let wide = self.depths[(i != 0) as usize] > 8;
                    for row in self.rows(i, plane) {
                        bytes.clear();
                        if wide { bytes.extend(row.iter().flat_map(|v| v.to_le_bytes())); }
                        else { bytes.extend(row.iter().map(|&v| v as u8)); }
                        out.write_all(&bytes).map_err(write_failed)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn crop_frame<T: Sample, U>(&self, index: u32, input: &[Vec<T>], change: impl Fn(T) -> U) -> Frame<U> {
        let [left, right, top, bottom] = self.crop;
        let width = self.width as u32 - left - right;
        let height = self.height as u32 - top - bottom;
        let planes = input.iter().enumerate().map(|(i, data)| {
            let mut plane = Vec::with_capacity(data.len());
            for row in self.rows(i, data) { plane.extend(row.iter().map(|&v| change(v))); }
            plane
        }).collect();
        Frame { source_index: index, random_access: self.irap, width, height, depths: self.depths,
            chroma_format: self.format, planes, color: self.color, sample_aspect: self.aspect, is_interlaced: false }
    }
}

struct Tree<'a, T> {
    s: &'a Sps,
    p: &'a Pps,
    slice: &'a Slice,
    lists: Lists<'a, T>,
    region: (usize, usize),
    origin: (usize, usize),
    c: Cabac<'a>,
    data: &'a mut PictureData<T>,
    qp: i32,
    delta_pending: bool,
    chroma_pending: bool,
    offsets: [i32; 2],
}

#[derive(Clone, Copy)]
struct Cu {
    inter: bool,
    split: bool,
    lossless: bool,
}

impl<T: Sample> Tree<'_, T> {
    fn available(&self, x: usize, y: usize) -> bool {
        if x >= self.data.width || y >= self.data.height { return false; }
        let ctb = self.s.ctb as usize;
        let addr = y/ctb * self.data.width.div_ceil(ctb) + x/ctb;
        self.data.ctus.get(addr).is_some_and(|c| (c.slice,c.tile) == self.region)
    }

    fn coding_tree(&mut self, x: usize, y: usize, n: usize, depth: usize) -> R<()> {
        let inside = x+n <= self.data.width && y+n <= self.data.height;
        let split = if !inside {
            require(n > self.s.min_cb, "partial minimum coding block")?;
            true
        } else if n > self.s.min_cb {
            let left = x > 0 && self.available(x-1,y) && self.data.block(x-1,y).depth as usize > depth;
            let above = y > 0 && self.available(x,y-1) && self.data.block(x,y-1).depth as usize > depth;
            self.c.bin(SPLIT + left as usize + above as usize)?
        } else { false };
        let ctb = self.s.ctb as usize;
        let group = ctb >> self.p.delta_depth.unwrap_or(0);
        if n == group || (!split && n > group) {
            self.delta_pending = self.p.delta_depth.is_some();
            let a = if x % ctb == 0 { self.qp } else { self.data.block(x-1,y).qp as i32 };
            let b = if y % ctb == 0 { self.qp } else { self.data.block(x,y-1).qp as i32 };
            self.qp = (a + b + 1) >> 1;
        }
        if n >= ctb >> self.p.offset_depth {
            self.chroma_pending = self.slice.cu_offsets;
            self.offsets = [0; 2];
        }
        if split {
            for i in 0..4 {
                let (u, v) = (x + i%2*(n/2), y + i/2*(n/2));
                if u < self.data.width && v < self.data.height {
                    self.coding_tree(u, v, n/2, depth+1)?;
                }
            }
        } else {
            self.data.update(x, y, n, n, |b| { b.depth = depth as u8; b.mode = 1; });
            self.coding_unit(x, y, n)?;
            self.data.update(x, y, n, n, |b| b.qp = self.qp as i8);
        }
        Ok(())
    }

    fn coding_unit(&mut self, x: usize, y: usize, n: usize) -> R<()> {
        let lossless = self.p.bypass && self.c.bin(BYPASS)?;
        self.data.edges(x, y, n, n, true);
        if lossless { self.data.update(x, y, n, n, |b| b.unfiltered = true); }
        if self.slice.kind != 2 {
            let left = x > 0 && self.available(x-1,y) && self.data.block(x-1,y).skip;
            let above = y > 0 && self.available(x,y-1) && self.data.block(x,y-1).skip;
            let skip = self.c.bin(SKIP + left as usize + above as usize)?;
            if skip || !self.c.bin(PRED)? {
                return self.inter(x, y, n, skip, lossless);
            }
        }
        let split = n == self.s.min_cb && !self.c.bin(PART)?;
        if let Some(pcm) = &self.s.pcm {
            if !split && (pcm.min..=pcm.max).contains(&n) && self.c.terminate()? {
                if pcm.unfiltered { self.data.update(x, y, n, n, |b| b.unfiltered = true); }
                let pad = (8 - self.c.bits.0.position() % 8) % 8;
                require(self.c.bits.u(pad as u32)? == 0, "nonzero PCM alignment")?;
                for i in 0..self.data.planes.len() {
                    let (sx, sy) = self.s.subsampling(i);
                    let (w, h) = (n/sx, n/sy);
                    let channel = (i != 0) as usize;
                    let depth = pcm.depths[channel];
                    let mut samples = Vec::new();
                    for _ in 0..w*h {
                        samples.push((self.c.bits.u(depth)? << (self.s.depths[channel] - depth)) as i32);
                    }
                    self.data.write(self.s, i, x/sx, y/sy, w, h, &samples);
                }
                return self.c.restart();
            }
        }
        let side = if split { n/2 } else { n };
        let parts = if split { 4 } else { 1 };
        let mut flags = [false; 4];
        for flag in &mut flags[..parts] { *flag = self.c.bin(MPM)?; }
        for (i, &flag) in flags[..parts].iter().enumerate() {
            let (u, v) = (x+i%2*side, y+i/2*side);
            let left = if u == 0 || !self.available(u-1,v) { 1 } else { self.data.block(u-1,v).mode };
            let above = if v % self.s.ctb as usize == 0 || !self.available(u,v-1) { 1 } else { self.data.block(u,v-1).mode };
            let mut modes = intra::candidates(left, above);
            let mode = if flag {
                modes[self.c.unary(2)? as usize]
            } else {
                let mut rem = self.c.fixed(5)? as u8;
                modes.sort_unstable();
                for m in modes { if m <= rem { rem += 1; } }
                rem
            };
            self.data.update(u, v, side, side, |b| b.mode = mode);
        }
        if self.s.format != 0 {
            let size = if self.s.format == 3 { side } else { n };
            for i in 0..if size == n { 1 } else { 4 } {
                let (u, v) = (x+i%2*size, y+i/2*size);
                let code = if self.c.bin(CHROMA)? { self.c.fixed(2)? as usize } else { 4 };
                let mode = intra::chroma(code, self.data.block(u,v).mode, self.s.format);
                self.data.update(u, v, size, size, |b| { b.chroma = mode; b.derived = code == 4; });
            }
        }
        self.transform_tree(x, y, n, 0, 0, [false; 4], Cu { split, lossless, inter: false })
    }

    fn quantizer(&mut self, chroma: bool, lossless: bool) -> R<()> {
        if self.delta_pending {
            let mut magnitude = 0;
            while magnitude < 5 && self.c.bin(DELTA_QP + (magnitude != 0) as usize)? { magnitude += 1; }
            if magnitude == 5 { magnitude += residual::exp_golomb(&mut self.c, 0, None)? as i32; }
            let delta = if magnitude > 0 && self.c.bypass()? { -magnitude } else { magnitude };
            let offset = (self.s.depths[0] as i32 - 8) * 6;
            require((-(26 + offset/2)..=25 + offset/2).contains(&delta), "invalid CuQpDeltaVal")?;
            self.qp = (self.qp + delta + 52 + 2*offset) % (52 + offset) - offset;
            self.delta_pending = false;
        }
        if chroma && !lossless && self.chroma_pending {
            if self.c.bin(OFFSET_FLAG)? {
                let mut i = 0;
                while i+1 < self.p.offset_table.len() && self.c.bin(OFFSET_IDX)? { i += 1; }
                self.offsets = *self.p.offset_table.get(i).ok_or_else(|| invalid("empty chroma offset table"))?;
            }
            self.chroma_pending = false;
        }
        Ok(())
    }

    fn transform_tree(&mut self, x: usize, y: usize, n: usize, depth: usize, index: usize,
                      mut cbf: [bool; 4], cu: Cu) -> R<()> {
        let s = self.s;
        let max_depth = if cu.inter { s.hierarchy[0] } else { s.hierarchy[1] + cu.split as usize };
        let forced = n > s.max_tb || (cu.split && depth == 0 && (!cu.inter || max_depth == 0));
        let split = forced || (n > s.min_tb && depth < max_depth &&
            self.c.bin(SPLIT_TU + 5 - n.ilog2() as usize)?);
        if (n > 4 && s.format != 0) || s.format == 3 {
            for i in [0, 2] {
                if depth == 0 || cbf[i] {
                    cbf[i] = self.c.bin(CBF_C + depth)?;
                    if s.format == 2 && (!split || n == 8) { cbf[i+1] = self.c.bin(CBF_C + depth)?; }
                }
            }
        }
        if split {
            require(n > 4, "transform split below four samples")?;
            for i in 0..4 {
                self.transform_tree(x+i%2*(n/2), y+i/2*(n/2), n/2, depth+1, i, cbf, cu)?;
            }
            return Ok(());
        }
        let chroma = cbf.contains(&true);
        let luma = (cu.inter && depth == 0 && !chroma) || self.c.bin(CBF_Y + (depth == 0) as usize)?;
        if depth > 0 { self.data.edges(x, y, n, n, true); }
        if luma { self.data.update(x, y, n, n, |b| b.nonzero = true); }
        if luma || chroma { self.quantizer(chroma, cu.lossless)?; }
        let residual = self.transform_block(0, x, y, n, luma, cu.lossless, &[], 0)?;
        if s.format == 0 || (s.format != 3 && n == 4 && index != 3) { return Ok(()); }
        let (sx, sy) = s.subsampling(1);
        let size = (n / sx).max(4);
        let (u, v) = (x / (size*sx) * size, y / (size*sx) * (size*sx/sy));
        let cross = self.p.cross && luma && (cu.inter || self.data.block(x,y).derived);
        for plane in 1..3 {
            let scale = if cross { self.cross_scale(plane-1)? } else { 0 };
            for t in 0..sx/sy {
                self.transform_block(plane, u, v + t*size, size, cbf[2*(plane-1)+t], cu.lossless, &residual, scale)?;
            }
        }
        Ok(())
    }

    fn cross_scale(&mut self, c: usize) -> R<i32> {
        let mut log = 0;
        while log < 4 && self.c.bin(SCALE + 4*c + log)? { log += 1; }
        if log == 0 { return Ok(0); }
        let scale = 1 << (log-1);
        Ok(if self.c.bin(SCALE_SIGN + c)? { -scale } else { scale })
    }

    fn transform_block(&mut self, plane: usize, x: usize, y: usize, n: usize, coded: bool,
                       lossless: bool, luma_residual: &[i32], scale: i32) -> R<Vec<i32>> {
        let (s, p) = (self.s, self.p);
        let (sx, sy) = s.subsampling(plane);
        let block = self.data.block(x*sx, y*sy);
        let luma = plane == 0;
        let mode = if luma { block.mode } else { block.chroma };
        let depth = s.depths[(!luma) as usize];
        let inter = block.motion != [None; 2];
        let mut values = if inter {
            if !coded && scale == 0 { return Ok(Vec::new()); }
            let stride = self.data.width/sx;
            let mut samples = Vec::with_capacity(n*n);
            for row in y..y+n {
                let at = row*stride + x;
                samples.extend(self.data.planes[plane][at..at+n].iter().map(|&v| v.word() as i32));
            }
            samples
        } else {
            intra::predict(n, mode, depth, luma, (luma || s.format == 3) && !s.range.disable_smoothing,
            s.strong, !(lossless && s.range.implicit && mode != 1), |dx, dy| {
                let u = (x as i32 + dx) as usize;
                let v = (y as i32 + dy) as usize;
                if u >= self.data.width/sx || v >= self.data.planes[plane].len()/(self.data.width/sx) ||
                    !self.available(u*sx,v*sy) || !self.data.block(u*sx,v*sy).ready[plane] ||
                    (p.constrained && self.data.block(u*sx,v*sy).motion != [None; 2]) {
                    None
                } else { Some(self.data.planes[plane][v*(self.data.width/sx)+u].word()) }
            })
        };
        let residual = if coded {
            let skip = !lossless && n <= p.transform_skip && self.c.bin(TS + (!luma) as usize)?;
            let rdpcm = (skip || lossless) && if inter {
                s.range.explicit && self.c.bin(RDPCM + (!luma) as usize)?
            } else { s.range.implicit && matches!(mode, 10 | 26) };
            let vertical = if rdpcm && inter { self.c.bin(RDPCM_DIR + (!luma) as usize)? } else { mode == 26 };
            let mut r = residual::coefficients(&mut self.c, s, p, n, plane, (!inter).then_some(mode), lossless, skip, rdpcm)?;
            let rotate = n == 4 && !inter && s.range.rotate;
            if lossless {
                if rotate { r.reverse(); }
            } else {
                let offset = 6 * (depth as i32 - 8);
                let mut qp = self.qp;
                if !luma {
                    qp = (qp + self.slice.offsets[plane-1] + self.offsets[plane-1]).clamp(-offset, 57);
                    qp = chroma_qp(qp, s.format);
                }
                r = transform::inverse(r, n, plane + 3 * inter as usize, depth, (qp + offset) as u32,
                    p.scaling.as_ref().or(s.scaling.as_ref()), skip, rotate, s.range.extended);
            }
            if rdpcm {
                let step = if vertical { n } else { 1 };
                for i in step..n*n {
                    if step != 1 || i%n != 0 {
                        r[i] = r[i].checked_add(r[i-step]).ok_or_else(|| invalid("RDPCM overflow"))?;
                    }
                }
            }
            r
        } else { Vec::new() };
        for (pred, &add) in values.iter_mut().zip(&residual) {
            *pred = pred.checked_add(add).ok_or_else(|| invalid("sample reconstruction overflow"))?;
        }
        if scale != 0 {
            // Equation 8-324 uses the residual before adding and clipping the luma prediction.
            require(luma_residual.len() == n*n, "missing luma residual for cross prediction")?;
            for (pred, &y) in values.iter_mut().zip(luma_residual) {
                let add = cross_prediction(y, scale, s.depths)?;
                *pred = pred.checked_add(add).ok_or_else(|| invalid("chroma reconstruction overflow"))?;
            }
        }
        self.data.write(s, plane, x, y, n, n, &values);
        Ok(residual)
    }
}

fn cross_prediction(y: i32, scale: i32, depths: [u32; 2]) -> R<i32> {
    let v = ((y as i64) << depths[1]) >> depths[0];
    i32::try_from((scale as i64 * v) >> 3).map_err(|_| invalid("cross-component prediction overflow"))
}

fn chroma_qp(qp: i32, format: u32) -> i32 {
    if format != 1 { return qp.min(51); }
    match qp {
        30..=43 => [29,30,31,32,33,33,34,34,35,35,36,36,37,37][(qp-30) as usize],
        44.. => qp - 6,
        _ => qp,
    }
}

pub(super) fn picture(s: &Sps, p: &Pps, pic: &Picture, index: u32, poc: i32,
                      references: &[Arc<Slot>], helpers: &Helpers) -> R<Saved> {
    if s.separate { return Err(unsupported("unsupported_element", "HEVC separate colour planes")); }
    require(!p.cross || s.format == 3, "cross-component prediction without 4:4:4")?;
    require(p.delta_depth.is_none_or(|d| (s.ctb as usize >> d) >= s.min_cb), "invalid quantization group depth")?;
    if s.depths == [8,8] {
        reconstruct::<u8>(s, p, pic, index, poc, references, helpers)
    } else {
        reconstruct::<u16>(s, p, pic, index, poc, references, helpers)
    }
}

fn reconstruct<T: Sample>(s: &Sps, p: &Pps, pic: &Picture, index: u32, poc: i32,
                          references: &[Arc<Slot>], helpers: &Helpers) -> R<Saved> {
    let mut data = PictureData::<T>::new(s);
    partitions::decode(s, p, pic, poc, references, &mut data, helpers)?;
    data.filter(s, p);
    if let Some(hash) = &pic.hash { hash::check(index, hash, &data.planes, s)?; }
    Ok(data.save(s, poc, pic.nal.irap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_component_precision() {
        assert_eq!(cross_prediction(-9, -8, [10,8]).unwrap(), 3);
        assert_eq!(cross_prediction(9, -4, [8,10]).unwrap(), -18);
        assert_eq!(cross_prediction(-1, 1, [16,16]).unwrap(), -1);
        assert_eq!(cross_prediction(65535, 8, [8,16]).unwrap(), 16776960);
    }
}
