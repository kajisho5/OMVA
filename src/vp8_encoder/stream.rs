use crate::{R,corrupt,unsupported};
use super::{entropy,motion::{self,Mode,Neighbors,Patch,PLANES},tables::AC,transform::{self,Levels}};

/// Quality is the VP8 base quantizer index, from 0 (finest) to 127.
/// Bitrate targets a long-run number of bits per second at fps_num / fps_den.
#[derive(Clone,Copy,Debug)]
pub enum Rate {
    Quality(u8),
    Bitrate { bits_per_second:u32, fps_num:u32, fps_den:u32 },
}

/// Select a simple luma filter strength (0 disables it) or compare the
/// reconstructed error with and without filtering each frame.
#[derive(Clone,Copy,Debug)]
pub enum LoopFilter { Level(u8), Auto }

#[derive(Clone,Copy,Debug,Default)]
pub struct FrameInfo {
    pub key:bool, pub quantizer:u8, pub filter_level:u8,
    pub intra:usize, pub moving:usize, pub split:usize, pub skipped:usize,
}

pub(super) struct Plane {
    pub data:Vec<u8>,pub stride:usize,pub height:usize,
}
pub(super) type Picture = [Plane;3];

pub(super) struct Macroblock { pub mode:Mode,pub levels:Levels,pub skip:bool }

pub(super) fn neighbors(blocks:&[Macroblock],i:usize,cols:usize) -> Neighbors {
    let above = i>=cols;
    let left = !i.is_multiple_of(cols);
    Neighbors {
        top:above.then(|| blocks[i-cols].mode),
        left:left.then(|| blocks[i-1].mode),
        corner:(above && left).then(|| blocks[i-cols-1].mode),
    }
}

fn picture(cols:usize,rows:usize) -> Picture {
    PLANES.map(|(_,n)| Plane { data:vec![0;cols*rows*n*n],stride:cols*n,height:rows*n })
}

fn reconstruct(src:&Patch,pred:Patch,mode:Mode,q:u8) -> (Macroblock,Patch) {
    let mut blocks = [[0;16];24];
    let order = |idx:usize| {
        let (base,n) = PLANES[if idx<16 { 0 } else if idx<20 { 1 } else { 2 }];
        let k = if idx<16 { idx } else { idx%4 };
        let p = base+k/(n/4)*4*n+k%(n/4)*4;
        [0,1,2,3].map(|i| p+i*n)
    };
    for (idx,block) in blocks.iter_mut().enumerate() {
        for (j,p) in order(idx).into_iter().enumerate() {
            for i in 0..4 { block[j*4+i] = i32::from(src[p+i])-i32::from(pred[p+i]); }
        }
    }
    let levels = transform::code(&mut blocks,q as usize,mode.split(),!matches!(mode,Mode::Intra(..)));
    let skip = levels.iter().flatten().all(|&v| v==0);
    let mut out = pred;
    for (idx,block) in blocks.iter().enumerate() {
        for (j,p) in order(idx).into_iter().enumerate() {
            for i in 0..4 { out[p+i] = (i32::from(pred[p+i])+block[j*4+i]).clamp(0,255) as u8; }
        }
    }
    (Macroblock { mode,levels,skip },out)
}

fn smooth(data:&mut [u8],stride:usize,blocks:&[Macroblock],level:u8) {
    let cols = stride/16;
    for (id,mb) in blocks.iter().enumerate() {
        let (x,y) = (id%cols,id/cols);
        for (across,along,pos) in [(1,stride,x),(stride,1,y)] {
            let end = if mb.skip && !mb.mode.split() { 1 } else { 4 };
            for edge in usize::from(pos==0)..end {
                let limit = 3*i32::from(level)+if edge==0 { 4 } else { 0 };
                for i in 0..16 {
                    let q = (y*stride+x)*16+edge*4*across+i*along;
                    let p = q-across;
                    let inner = i32::from(data[q])-i32::from(data[p]);
                    let outer = i32::from(data[p-across])-i32::from(data[q+across]);
                    if inner.abs()*2+outer.abs()/2<=limit {
                        let f = (3*inner+outer.clamp(-128,127)).clamp(-128,127);
                        data[p] = (i32::from(data[p])+( (f+3).min(127)>>3 )).clamp(0,255) as u8;
                        data[q] = (i32::from(data[q])-( (f+4).min(127)>>3 )).clamp(0,255) as u8;
                    }
                }
            }
        }
    }
}

fn filter(pic:&mut Plane,src:&Plane,blocks:&[Macroblock],q:u8,setting:LoopFilter) -> u8 {
    if let LoopFilter::Level(level) = setting {
        if level>0 { smooth(&mut pic.data,pic.stride,blocks,level); }
        return level;
    }
    let error = |data:&[u8]| -> u64 {
        data.iter().zip(&src.data).map(|(&a,&b)| u64::from(a.abs_diff(b)).pow(2)).sum()
    };
    let mut best = (error(&pic.data),0,None);
    for level in [q/8+1,q/3+1] {
        let mut trial = pic.data.clone();
        smooth(&mut trial,pic.stride,blocks,level);
        let loss = error(&trial);
        if loss<best.0 { best = (loss,level,Some(trial)); }
    }
    if let Some(data) = best.2 { pic.data = data; }
    best.1
}

/// Single-reference VP8 version 1. Dimensions are fixed until a new encoder
/// is created. The encoder retains only the previous reconstructed frame.
pub struct Encoder {
    w:usize,h:usize,rate:Rate,filter:LoopFilter,
    last:Option<Picture>,info:FrameInfo,debt:i64,
}

impl Encoder {
    pub fn new(w:usize,h:usize,rate:Rate,filter:LoopFilter) -> R<Self> {
        if w==0 || h==0 || w>16383 || h>16383 || w*h>1<<24 {
            return Err(unsupported("unsupported_format","VP8 dimensions outside 14 bits or 16 Mi pixels"));
        }
        if matches!(rate,Rate::Quality(128..)) || matches!(filter,LoopFilter::Level(64..)) {
            return Err(corrupt("invalid_bitstream","VP8 quantizer exceeds 127 or loop filter exceeds 63"));
        }
        if let Rate::Bitrate { bits_per_second,fps_num,fps_den } = rate {
            if bits_per_second==0 || fps_num==0 || fps_den==0 {
                return Err(corrupt("invalid_bitstream","VP8 bitrate and frame rate must be positive"));
            }
        }
        Ok(Self { w,h,rate,filter,last:None,info:FrameInfo::default(),debt:0 })
    }

    pub fn info(&self) -> Option<FrameInfo> { self.last.as_ref().map(|_| self.info) }

    /// Copy the visible reference samples to a packed planar 4:2:0 frame.
    pub fn reconstruction(&self) -> Option<Vec<u8>> {
        let picture = self.last.as_ref()?;
        let mut out = Vec::with_capacity(self.w*self.h+2*self.w.div_ceil(2)*self.h.div_ceil(2));
        for (i,p) in picture.iter().enumerate() {
            let d = if i==0 { 1 } else { 2 };
            for row in p.data.chunks_exact(p.stride).take(self.h.div_ceil(d)) {
                out.extend_from_slice(&row[..self.w.div_ceil(d)]);
            }
        }
        Some(out)
    }

    /// Encode one complete frame. The first frame is always a key frame.
    /// A rejected input leaves the reference and the rate controller intact.
    pub fn encode(&mut self,planes:[&[u8];3],force_key:bool) -> R<Vec<u8>> {
        let (w,h) = (self.w,self.h);
        let chroma = w.div_ceil(2)*h.div_ceil(2);
        if planes.map(<[u8]>::len)!=[w*h,chroma,chroma] {
            return Err(corrupt("invalid_bitstream","VP8 input does not contain exactly one Y, U and V plane"));
        }
        let mut src = picture(w.div_ceil(16),h.div_ceil(16));
        for (i,(plane,input)) in src.iter_mut().zip(planes).enumerate() {
            let d = if i==0 { 1 } else { 2 };
            let width = w.div_ceil(d);
            for (j,row) in plane.data.chunks_exact_mut(plane.stride).enumerate() {
                let offset = j.min(h.div_ceil(d)-1)*width;
                row[..width].copy_from_slice(&input[offset..offset+width]);
                row[width..].fill(input[offset+width-1]);
            }
        }
        let key = force_key || self.last.is_none();
        let (bytes,pic,info) = match self.rate {
            Rate::Quality(q) => self.trial(&src,key,q)?,
            Rate::Bitrate { bits_per_second,fps_num,fps_den } => {
                let per_frame = (u64::from(bits_per_second)*u64::from(fps_den)/u64::from(fps_num))
                    .clamp(1,1<<32) as i64;
                // Amortize an expensive key frame over the next second.
                let horizon = fps_num.div_ceil(fps_den).clamp(2,120) as i64;
                let target = if key { per_frame*(horizon/3).clamp(1,8) }
                             else { (per_frame-self.debt/horizon).clamp(per_frame/4,2*per_frame) };
                let mut q = if key { 42 } else { i32::from(self.info.quantizer) };
                let (mut lo,mut hi) = (0,127);
                let mut best = self.trial(&src,key,q as u8)?;
                let mut actual = best.0.len() as i64*8;
                for k in 0..if key { 7 } else { 2 } {
                    let error = actual-target;
                    if error.abs()*10<=target { break; }
                    if error>0 { lo = q+1; } else { hi = q-1; }
                    if lo>hi { break; }
                    q = if key || k==1 && hi-lo<16 { (lo+hi)/2 } else {
                        (q+(error*14/target.max(1)).clamp(-12,18) as i32).clamp(lo,hi)
                    };
                    let trial = self.trial(&src,key,q as u8)?;
                    actual = trial.0.len() as i64*8;
                    if (actual-target).abs()<(best.0.len() as i64*8-target).abs() { best = trial; }
                }
                self.debt = (self.debt+best.0.len() as i64*8-per_frame).clamp(-per_frame*horizon,per_frame*horizon);
                best
            }
        };
        self.info = info;
        self.last = Some(pic);
        Ok(bytes)
    }

    fn trial(&self,src:&Picture,key:bool,q:u8) -> R<(Vec<u8>,Picture,FrameInfo)> {
        let (cols,rows) = (self.w.div_ceil(16),self.h.div_ceil(16));
        let prev = if key { None } else { self.last.as_ref() };
        let mut pic = picture(cols,rows);
        let mut blocks = Vec::with_capacity(cols*rows);
        let mut info = FrameInfo { key,quantizer:q,..FrameInfo::default() };
        for y in 0..rows {
            for x in 0..cols {
                let orig = motion::extract(src,x,y);
                let n = neighbors(&blocks,blocks.len(),cols);
                let (mode,pred) = motion::choose(&orig,&pic,prev,x,y,&n,AC[q as usize]);
                let (mb,out) = reconstruct(&orig,pred,mode,q);
                match mode {
                    Mode::Intra(..) => info.intra+=1,
                    Mode::Quarters(_) => info.split+=1,
                    Mode::Whole(v) => info.moving+=usize::from(v!=[0,0]),
                }
                info.skipped+=usize::from(mb.skip);
                for (plane,(start,n)) in pic.iter_mut().zip(PLANES) {
                    for j in 0..n {
                        let p = (y*n+j)*plane.stride+x*n;
                        plane.data[p..p+n].copy_from_slice(&out[start+j*n..start+j*n+n]);
                    }
                }
                blocks.push(mb);
            }
        }
        info.filter_level = filter(&mut pic[0],&src[0],&blocks,q,self.filter);
        let (first,mut tokens) = entropy::partitions(&blocks,cols,key,q,info.filter_level);
        if first.len()>=1<<19 { return Err(unsupported("unsupported_format","VP8 first partition exceeds 19 bits")); }
        let mut packet = if key { super::assemble(self.w,self.h,first,tokens)? } else {
            let prefix = 3+first.len();
            let len = tokens.len();
            tokens.resize(len+prefix,0);
            tokens.copy_within(..len,prefix);
            tokens[..3].copy_from_slice(&(first.len() as u32*32+17).to_le_bytes()[..3]);
            tokens[3..prefix].copy_from_slice(&first);
            tokens
        };
        packet[0]|=2; // Version 1 selects bilinear motion compensation.
        Ok((packet,pic,info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_damaged_planes_without_advancing() {
        let mut enc = Encoder::new(17,19,Rate::Quality(18),LoopFilter::Auto).unwrap();
        let data = [128;324];
        let planes = [&data[..323],&data[..90],&data[..90]];
        let first = enc.encode(planes,false).unwrap();
        assert_eq!(first[0]&31,18);
        assert_eq!(enc.reconstruction().unwrap(),vec![128;503]);
        for k in 0..4096usize {
            let mut broken = planes;
            let c = k%3;
            let len = broken[c].len();
            broken[c] = &data[..if k%5==0 { len+1 } else { (k*13)%len }];
            assert!(enc.encode(broken,k%2==0).is_err());
            assert!(enc.info().unwrap().key);
        }
        let second = enc.encode(planes,false).unwrap();
        assert_eq!(second[0]&31,19);
        assert_eq!(enc.info().unwrap().skipped,4);
        assert_eq!(first,enc.encode(planes,true).unwrap());
    }

    #[test]
    fn corrupted_pixels_have_bounded_output() {
        let mut enc = Encoder::new(13,11,Rate::Quality(34),LoopFilter::Auto).unwrap();
        let mut seed = 13u32;
        for i in 0..2048 {
            let mut raw = [128;227];
            for _ in 0..1+i%127 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                raw[(seed as usize)%227]^=(seed>>24) as u8;
            }
            let packet = enc.encode([&raw[..143],&raw[143..185],&raw[185..]],i%37==0).unwrap();
            assert!(packet.len()<4096);
            assert_eq!(enc.reconstruction().unwrap().len(),227);
        }
    }

    #[test]
    fn invalid_settings() {
        let q = Rate::Quality(0);
        let f = LoopFilter::Auto;
        for (w,h) in [(usize::MAX,1),(1,0),(16384,8),(8192,8192)] {
            assert!(Encoder::new(w,h,q,f).is_err());
        }
        assert!(Encoder::new(1,1,Rate::Quality(128),f).is_err());
        assert!(Encoder::new(1,1,q,LoopFilter::Level(64)).is_err());
        for (bits_per_second,fps_num,fps_den) in [(0,1,1),(1,0,1),(1,1,0)] {
            assert!(Encoder::new(1,1,Rate::Bitrate { bits_per_second,fps_num,fps_den },f).is_err());
        }
    }
}
