//! RFC 6386 VP8. Use Encoder for video or keyframe for the original DC-only preview.
use crate::{corrupt,unsupported,R};

// Probability data from RFC 6386 section 13.4, plane/band/context order.
const UPDATE:[[u8;11];96] = [
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [176, 246, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [223, 241, 252, 255, 255, 255, 255, 255, 255, 255, 255],
    [249, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 244, 252, 255, 255, 255, 255, 255, 255, 255, 255],
    [234, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 246, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [239, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 248, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [251, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [251, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 254, 253, 255, 254, 255, 255, 255, 255, 255, 255],
    [250, 255, 254, 255, 254, 255, 255, 255, 255, 255, 255],
    [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [217, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [225, 252, 241, 253, 255, 255, 254, 255, 255, 255, 255],
    [234, 250, 241, 250, 253, 255, 253, 254, 255, 255, 255],
    [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [223, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [238, 253, 254, 254, 255, 255, 255, 255, 255, 255, 255],
    [255, 248, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [249, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [247, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [252, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 254, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [250, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [186, 251, 250, 255, 255, 255, 255, 255, 255, 255, 255],
    [234, 251, 244, 254, 255, 255, 255, 255, 255, 255, 255],
    [251, 251, 243, 253, 254, 255, 254, 255, 255, 255, 255],
    [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [236, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [251, 253, 253, 254, 254, 255, 255, 255, 255, 255, 255],
    [255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [248, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [250, 254, 252, 254, 255, 255, 255, 255, 255, 255, 255],
    [248, 254, 249, 253, 255, 255, 255, 255, 255, 255, 255],
    [255, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [246, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [252, 254, 251, 254, 254, 255, 255, 255, 255, 255, 255],
    [255, 254, 252, 255, 255, 255, 255, 255, 255, 255, 255],
    [248, 254, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [253, 255, 254, 254, 255, 255, 255, 255, 255, 255, 255],
    [255, 251, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [245, 251, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [253, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 251, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [252, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 252, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [249, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    [250, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
    [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
];

struct Interval { data:Vec<u8>,partial:u8,used:u8,low:u16,range:u16 }

impl Interval {
    fn new() -> Self { Self { data:Vec::new(),partial:0,used:0,low:0,range:255 } }

    fn emit(&mut self,bit:u8) {
        self.partial = (self.partial<<1)|bit;
        self.used += 1;
        if self.used==8 {
            self.data.push(self.partial);
            self.partial = 0;
            self.used = 0;
        }
    }

    fn write(&mut self,bit:bool,prob:u8) {
        let split = 1+(((self.range-1)*prob as u16)>>8);
        if bit {
            self.low += split;
            self.range -= split;
            if self.low>=256 {
                self.low -= 256;
                let sum = self.partial as u16+1;
                if sum==1<<self.used {
                    self.partial = 0;
                    for b in self.data.iter_mut().rev() {
                        *b = b.wrapping_add(1);
                        if *b!=0 { break; }
                    }
                } else { self.partial = sum as u8; }
            }
        } else { self.range = split; }
        while self.range<128 {
            self.emit((self.low>>7) as u8);
            self.low = (self.low<<1)&255;
            self.range *= 2;
        }
    }

    fn literal(&mut self,v:u32,bits:usize) {
        for k in (0..bits).rev() { self.write(v&(1<<k)!=0,128); }
    }

    fn finish(mut self) -> Vec<u8> {
        for k in (0..8).rev() { self.emit(((self.low>>k)&1) as u8); }
        while self.used!=0 { self.emit(0); }
        self.data.extend([0;2]);
        self.data
    }

    fn residual(&mut self,diff:i32) {
        // Index zero gives four units per DC level. A constant 4x4
        // residual needs eight times its value in the scaled DCT.
        let mag = diff.unsigned_abs()*2;
        if mag==0 { self.literal(0,1); return; }
        let (path,n,base,extra):(u32,usize,u32,&[u8]) = match mag {
            2 => (0b11100,5,2,&[]),
            4 => (0b111011,6,4,&[]),
            5..=6 => (0b111100,6,5,&[159]),
            7..=10 => (0b111101,6,7,&[165,145]),
            11..=18 => (0b1111100,7,11,&[173,148,140]),
            19..=34 => (0b1111101,7,19,&[176,155,140,135]),
            35..=66 => (0b1111110,7,35,&[180,157,141,134,130]),
            _ => (0b1111111,7,67,&[254,254,243,230,196,177,153,140,133,130,129]),
        };
        self.literal(path,n);
        for (k,&p) in extra.iter().rev().enumerate().rev() {
            self.write((mag-base)&(1<<k)!=0,p);
        }
        self.write(diff<0,128);
        self.write(false,128);
    }
}

fn average(p:&[u8],w:usize,h:usize,x:usize,y:usize) -> i32 {
    let mut sum = 0;
    for j in y..y+4 {
        for i in x..x+4 {
            sum += p[j.min(h-1)*w+i.min(w-1)] as i32;
        }
    }
    (sum+8)/16
}

/// Emit a single raw VP8 key frame from 8-bit planar YUV420.
pub fn keyframe(w:usize,h:usize,planes:[&[u8];3]) -> R<Vec<u8>> {
    if w==0 || h==0 || w>16383 || h>16383 || w*h>1<<24 {
        return Err(unsupported("unsupported_format","VP8 size outside 14-bit dimensions or 16 Mi pixels"));
    }
    let (cw,ch) = (w.div_ceil(2),h.div_ceil(2));
    if planes[0].len()!=w*h || planes[1].len()!=cw*ch || planes[2].len()!=cw*ch {
        return Err(corrupt("invalid_bitstream","VP8 420 plane size mismatch"));
    }
    let mut header = Interval::new();
    // Color and clamping, no segmentation or filtering, one partition,
    // zero quantizer and deltas, no persistent entropy changes.
    header.literal(0,29);
    for (row,probs) in UPDATE.iter().enumerate() {
        // Uniform token trees for the two bands reachable with DC alone.
        let replace = row/24>=2 && row%24<6;
        for &p in probs {
            header.write(replace,p);
            if replace { header.literal(128,8); }
        }
    }
    header.write(false,128);
    let mut tokens = Interval::new();
    let (cols,rows) = (w.div_ceil(16),h.div_ceil(16));
    let mut above = [vec![127;4*cols],vec![0;2*cols],vec![0;2*cols]];
    for my in 0..rows {
        let mut left = [[129;4];3];
        for mx in 0..cols {
            header.write(false,145);
            for _ in 0..16 { header.write(false,231); }
            header.write(false,142);
            for c in 0..3 {
                let (width,height,side) = if c==0 { (w,h,4) } else { (cw,ch,2) };
                let start = mx*side;
                let mut sum = 0;
                let mut n = 0;
                if my!=0 { sum += above[c][start]+above[c][start+1]; n+=2; }
                if mx!=0 { sum += left[c][0]+left[c][1]; n+=2; }
                let chroma = if n==0 { 128 } else { (sum+n/2)/n };
                for j in 0..side {
                    for i in 0..side {
                        let value = average(planes[c],width,height,4*(start+i),4*(my*side+j));
                        let pred = if c==0 { (above[c][start+i]+left[c][j]+1)/2 } else { chroma };
                        tokens.residual(value-pred);
                        above[c][start+i] = value;
                        left[c][j] = value;
                    }
                }
            }
        }
    }
    let first = header.finish();
    assemble(w,h,first,tokens.finish())
}

fn assemble(w:usize,h:usize,first:Vec<u8>,mut bytes:Vec<u8>) -> R<Vec<u8>> {
    if first.len()>=1<<19 { return Err(unsupported("unsupported_format","VP8 first partition too large")); }
    // The token partition dominates large frames. Shift it in its own
    // allocation instead of keeping two complete copies during assembly.
    let prefix = 10+first.len();
    let len = bytes.len();
    bytes.resize(len+prefix,0);
    bytes.copy_within(..len,prefix);
    bytes[..3].copy_from_slice(&((first.len() as u32*32+16).to_le_bytes())[..3]);
    bytes[3..6].copy_from_slice(&[0x9d,1,0x2a]);
    bytes[6..8].copy_from_slice(&(w as u16).to_le_bytes());
    bytes[8..10].copy_from_slice(&(h as u16).to_le_bytes());
    bytes[10..prefix].copy_from_slice(&first);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembly_reuses_spare_token_capacity() {
        let mut tokens = Vec::with_capacity(2048);
        tokens.resize(1024,43);
        let storage = tokens.as_ptr();
        let packet = assemble(1,1,vec![9;2],tokens).unwrap();
        assert_eq!(packet.as_ptr(),storage);
        assert_eq!(&packet[..12], &[80,0,0,157,1,42,1,0,1,0,9,9]);
        assert_eq!(&packet[12..], &[43;1024]);
        assert!(assemble(1,1,vec![0;1<<19],vec![]).is_err());
    }

    #[test]
    fn edge_extension_and_keyframe_layout() {
        assert_eq!(average(&[0,1,2,3],2,2,0,0),2);
        assert_eq!(average(&[0,1],2,1,0,0),1);
        let flat = keyframe(256,256,[&[128;65536],&[128;16384],&[128;16384]]).unwrap();
        assert_eq!(&flat[..3], &[176,47,0]);
        assert_eq!(average(&[0,1,2,3],2,2,4,4),3);
        let pixel = [&[128][..];3];
        assert!(keyframe(0,1,[&[];3]).is_err());
        assert!(keyframe(usize::MAX,1,pixel).is_err());
        assert!(keyframe(1,1,pixel).is_ok());
        assert!(keyframe(3,1,[&[0;3],&[0],&[0;2]]).is_err());
        let y:Vec<_> = (0..33*17).map(|i| ((i%33/4)*29+(i/33/4)*3) as u8).collect();
        let u:Vec<_> = (0..17*9).map(|i| ((i%17/4)*60) as u8).collect();
        let packet = keyframe(33,17,[&y,&u,&[150;153]]).unwrap();
        // Regression bytes of the example checked by an independent decoder.
        assert_eq!(packet.len(),469);
        assert_eq!(&packet[14..22], &[11,179,182,19,192,127,128,255]);
        assert_eq!(&packet[..10], &[176,31,0,157,1,42,33,0,17,0]);
        assert_eq!(&packet[263..271], &[254,210,49,226,66,2,91,52]);
        assert_eq!(&packet[461..], &[17,115,247,175,141,128,0,0]);
    }
}

mod tables;
mod transform;
mod motion;
mod stream;
mod entropy;
pub use stream::{Encoder,FrameInfo,LoopFilter,Rate};
