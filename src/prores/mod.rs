//! Apple ProRes, SMPTE RDD 36:2015. The input unit is one complete icpf frame.
use crate::{corrupt, unsupported, PErr, R};
mod layout;
mod scan;
mod vlc;
mod encode;
pub use encode::Encoder;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("ProRes: {message}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: usize,
    pub height: usize,
    /// 2 for 4:2:2, 3 for 4:4:4.
    pub chroma: u8,
    /// 0 for progressive, 1 for top field first, 2 for bottom field first.
    pub interlace: u8,
    /// 0, 8 or 16 bits.
    pub alpha: u8,
}

impl Format {
    fn check(&self) -> R<()> {
        if self.width == 0 || self.height == 0 || (self.interlace != 0 && self.height < 2) {
            return Err(invalid("empty frame or field"));
        }
        if self.width > 8192 || self.height > 4320 {
            return Err(unsupported("dimensions_exceeded",
                &format!("ProRes {}x{} exceeds 8192x4320", self.width,self.height)));
        }
        if !matches!(self.chroma,2|3) || self.interlace > 2 || !matches!(self.alpha,0|8|16) {
            return Err(invalid(&format!("reserved frame format {self:?}")));
        }
        Ok(())
    }
}

/// Read the format and check the sizes of both fields and every slice before allocation.
pub fn inspect(frame: &[u8]) -> R<Format> {
    Ok(layout::parse(frame)?.format)
}

mod transform;

pub struct Frame {
    pub format: Format,
    pub depth: u8,
    /// Y, Cb, Cr and optional alpha in raster order, all at the output depth.
    pub planes: Vec<Vec<u16>>,
}

impl Format {
    fn stride(&self, p: usize) -> usize {
        if self.chroma == 2 && matches!(p,1|2) { self.width.div_ceil(2) } else { self.width }
    }

    fn block(&self, p: usize, b: usize) -> (usize,usize) {
        // Figures 6–8 use different orders for luma and 4:4:4 chroma.
        if p == 0 { (b%2 + (b/4)*2, b/2%2) } else { (b/2,b%2) }
    }
}

/// Reconstruct 8, 10 or 12 bit planes using the video limits of §7.5.1.
pub fn decode(data: &[u8], depth: u8) -> R<Frame> {
    if !matches!(depth,8|10|12) {
        return Err(unsupported("unsupported_bit_depth", &format!("ProRes output depth {depth}")));
    }
    let layout = layout::parse(data)?;
    let f = layout.format;
    let step = if f.interlace == 0 { 1 } else { 2 };
    let mut planes: Vec<_> = (0..3+(f.alpha!=0) as usize)
        .map(|p| vec![0; f.stride(p)*f.height]).collect();
    let mut rest: Vec<_> = planes.iter_mut().map(Vec::as_mut_slice).collect();
    let group = rows_per_group(f.height,16*step);
    let mut jobs = Vec::new();
    for start in (0..f.height).step_by(group) {
        let end = (start+group).min(f.height);
        let section: Vec<_> = rest.iter_mut().enumerate().map(|(p,b)| {
            let (current,tail) = std::mem::take(b).split_at_mut((end-start)*f.stride(p));
            *b = tail;
            current
        }).collect();
        jobs.push((start,end,section));
    }
    parallel(jobs, |(start,end,mut section)| {
        reconstruct(&layout,depth,start,end,&mut section)
    })?;
    Ok(Frame { format: f, depth, planes })
}

fn rows_per_group(height: usize, alignment: usize) -> usize {
    if height < 256 { return height; }
    height.div_ceil(4).next_multiple_of(alignment)
}

fn parallel<T: Send,U: Send>(jobs: Vec<T>, work: impl Fn(T) -> R<U> + Sync) -> R<Vec<U>> {
    if jobs.len() < 2 { return jobs.into_iter().map(work).collect(); }
    std::thread::scope(|scope| {
        let work = &work;
        let mut handles = Vec::new();
        for job in jobs {
            let h = std::thread::Builder::new().spawn_scoped(scope, move || work(job))
                .map_err(|e| crate::io_err("backend_failure",&format!("ProRes worker: {e}")))?;
            handles.push(h);
        }
        handles.into_iter().map(|h| {
            h.join().map_err(|_| crate::io_err("backend_failure","ProRes worker failed"))?
        }).collect()
    })
}

fn reconstruct(layout: &layout::Layout<'_>, depth: u8, start: usize, end: usize, planes: &mut [&mut [u16]]) -> R<()> {
    let f = layout.format;
    let step = if f.interlace == 0 { 1 } else { 2 };
    let scan = if step == 1 { &scan::FRAME } else { &scan::FIELD };
    for (index,s) in layout.slices.iter().enumerate() {
        if s.y < start || s.y >= end { continue; }
        for (p,plane) in planes[..3].iter_mut().enumerate() {
            let stride = f.stride(p);
            let half = p != 0 && f.chroma == 2;
            let count = s.mbs * if half { 2 } else { 4 };
            let mut blocks = [[0;64];32];
            vlc::coefficients(s.components[p],&mut blocks[..count],scan).map_err(|mut e| {
                e.message = format!("slice {index}, plane {p}: {}",e.message);
                e
            })?;
            for (i,q) in blocks[..count].iter().enumerate() {
                let (bx,by) = f.block(p,i);
                let x = (s.x >> half as usize) + 8*bx;
                if x >= stride || 8*by >= s.rows { continue; }
                let v = transform::samples(q,&layout.weights[p.min(1)],s.scale,depth);
                let n = (stride-x).min(8);
                for y in 0..(s.rows-8*by).min(8) {
                    let pos = (s.y-start+(8*by+y)*step)*stride+x;
                    plane[pos..pos+n].copy_from_slice(&v[8*y..8*y+n]);
                }
            }
        }
        if f.alpha != 0 {
            let mut alpha = [0;2048];
            let width = s.mbs*16;
            vlc::alpha(s.components[3],f.alpha,&mut alpha[..width*s.rows]).map_err(|mut e| {
                e.message = format!("slice {index}: {}",e.message);
                e
            })?;
            let max = (1u32 << f.alpha)-1;
            let out = (1u32 << depth)-1;
            for y in 0..s.rows {
                let start = (s.y-start+y*step)*f.width+s.x;
                for x in 0..width.min(f.width-s.x) {
                    planes[3][start+x] = ((u32::from(alpha[y*width+x])*out+max/2)/max) as u16;
                }
            }
        }
    }
    Ok(())
}
