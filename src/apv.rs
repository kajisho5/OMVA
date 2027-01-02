//! RFC 9924. Use AccessUnit for pixel streams and Frame for single-tile
//! 422-10 coefficient editing.
//! Blocks are in MB order, coefficients in scan order within each block.
use crate::{corrupt,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_profile",s) }

pub struct Frame {
    pub width:usize,pub height:usize,pub distance_ms:u8,pub qp:[u8;3],
    pub blocks:[Vec<[i16;64]>;3],
}

fn geometry(w:usize,h:usize) -> R<usize> {
    if w==0 || h==0 || !w.is_multiple_of(2) { return Err(bad("APV 422 requires positive dimensions and even width")); }
    if w>8192 || h>8192 || w*h>1<<23 { return Err(no("APV exceeds 8192 per axis or 2^23 luma samples")); }
    Ok(w.div_ceil(16)*h.div_ceil(16))
}

#[derive(Default)]
struct Writer { data:Vec<u8>,used:u8 }

impl Writer {
    fn put(&mut self,v:u32,n:u32) {
        for shift in (0..n).rev() {
            if self.used==0 { self.data.push(0); }
            let i = self.data.len()-1;
            self.data[i] |= (((v>>shift)&1) as u8)<<(7-self.used);
            self.used = (self.used+1)%8;
        }
    }

    fn symbol(&mut self,v:u32,k:u32) {
        let base = 1<<k;
        if v<base { self.put(1,1); self.put(v,k); }
        else if v<2*base { self.put(0,2); self.put(v-base,k); }
        else {
            self.put(1,2);
            let suffix = v-base;
            let size = suffix.ilog2();
            self.put(1,size-k+1);
            self.put(suffix,size);
        }
    }
}

struct Reader<'a> { data:&'a [u8],pos:usize }

impl<'a> Reader<'a> {
    fn new(data:&'a [u8]) -> Self { Self { data,pos:0 } }

    fn get(&mut self,n:usize) -> R<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.data.get(self.pos/8).ok_or_else(|| bad("truncated APV bits"))?;
            v = (v<<1)|((byte>>(7-self.pos%8))&1) as u32;
            self.pos += 1;
        }
        Ok(v)
    }

    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        if !self.pos.is_multiple_of(8) { return Err(bad("unaligned APV payload")); }
        let start = self.pos/8;
        let block = self.data.get(start..).and_then(|s| s.get(..n)).ok_or_else(|| bad("APV length exceeds parent"))?;
        self.pos += n*8;
        Ok(block)
    }

    fn zero(&mut self,n:usize) -> R<()> {
        if self.get(n)?!=0 { return Err(bad("nonzero APV reserved or alignment bits")); }
        Ok(())
    }

    fn symbol(&mut self,mut k:usize) -> R<u32> {
        if self.get(1)?!=0 { return self.get(k); }
        if self.get(1)?==0 { return Ok((1<<k)+self.get(k)?); }
        let base = 1<<k;
        while self.get(1)?==0 {
            k += 1;
            if k>15 { return Err(bad("APV coefficient prefix exceeds range")); }
        }
        Ok(base+(1<<k)+self.get(k)?)
    }
}

fn encode_component(blocks:&[[i16;64]]) -> Vec<u8> {
    write_blocks(blocks.iter().copied())
}

fn write_blocks(blocks:impl Iterator<Item=[i16;64]>) -> Vec<u8> {
    let mut bits = Writer::default();
    let (mut prev,mut diff,mut first) = (0i32,20u32,0u32);
    for block in blocks {
        let delta = block[0] as i32-prev;
        prev = block[0] as i32;
        bits.symbol(delta.unsigned_abs(),(diff>>1).min(5));
        diff = delta.unsigned_abs();
        if diff!=0 { bits.put(u32::from(delta<0),1); }
        let (mut last_run,mut level,mut start) = (0u32,first,1);
        while start<64 {
            let run = block[start..].iter().take_while(|&&x| x==0).count();
            bits.symbol(run as u32,(last_run>>2).min(2));
            last_run = run as u32;
            let i = start+run;
            if i==64 { break; }
            let mag = block[i].unsigned_abs() as u32;
            bits.symbol(mag-1,(level>>2).min(4));
            bits.put(u32::from(block[i]<0),1);
            if start==1 { first = mag; }
            level = mag;
            start = i+1;
        }
    }
    bits.data
}

fn decode_component(data:&[u8],count:usize) -> R<Vec<[i16;64]>> {
    let mut blocks = Vec::new();
    read_blocks(data,count,|_,b| blocks.push(b))?;
    Ok(blocks)
}

fn read_blocks(data:&[u8],count:usize,mut emit:impl FnMut(usize,[i16;64])) -> R<()> {
    if data.len()*8<count*2 { return Err(bad("too few APV bits for block count")); }
    let mut bits = Reader::new(data);
    let (mut prev,mut diff,mut first) = (0i32,20u32,0u32);
    for index in 0..count {
        let mut block = [0i16;64];
        diff = bits.symbol(((diff>>1).min(5)) as usize)?;
        let sign = if diff!=0 && bits.get(1)?!=0 { -1 } else { 1 };
        prev += sign*diff as i32;
        block[0] = i16::try_from(prev).map_err(|_| bad("APV DC outside signed 16-bit range"))?;
        let (mut last_run,mut level,mut start) = (0u32,first,1usize);
        while start<64 {
            last_run = bits.symbol((last_run>>2).min(2) as usize)?;
            let i = start+last_run as usize;
            if i>64 { return Err(bad("APV zero run exceeds block")); }
            if i==64 { break; }
            level = bits.symbol((level>>2).min(4) as usize)?+1;
            let sign = if bits.get(1)?==0 { 1 } else { -1 };
            block[i] = i16::try_from(sign*level as i32).map_err(|_| bad("APV AC outside signed 16-bit range"))?;
            if start==1 { first = level; }
            start = i+1;
        }
        emit(index,block);
    }
    bits.zero((8-bits.pos%8)%8)?;
    if bits.pos/8!=data.len() { return Err(bad("trailing APV component bytes")); }
    Ok(())
}

impl Frame {
    pub fn neutral(width:usize,height:usize,distance_ms:u8) -> R<Self> {
        let m = geometry(width,height)?;
        Ok(Self { width,height,distance_ms,qp:[12;3],
            blocks:[vec![[0;64];4*m],vec![[0;64];2*m],vec![[0;64];2*m]] })
    }

    fn check(&self) -> R<()> {
        let m = geometry(self.width,self.height)?;
        for (c,b) in self.blocks.iter().enumerate() {
            if b.len()!=m*if c==0 { 4 } else { 2 } || self.qp[c]>63 {
                return Err(bad("APV block count or component QP is invalid"));
            }
        }
        Ok(())
    }

    /// Reconstruct all samples, cropped to the visible 4:2:2 dimensions.
    pub fn pixels(&self) -> R<[Vec<u16>;3]> {
        self.check()?;
        let mut out = [Vec::new(),Vec::new(),Vec::new()];
        for (c,plane) in out.iter_mut().enumerate() {
            let div = if c==0 { 1 } else { 2 };
            let w = self.width/div;
            plane.resize(w*self.height,0);
            let scale = transform::Scale::new(10,self.qp[c],&[16;64]);
            for (i,block) in self.blocks[c].iter().enumerate() {
                let (x,y) = picture::location(i,self.width.div_ceil(16),div);
                picture::place(plane,w,x,y,scale.inverse(block));
            }
        }
        Ok(out)
    }

    /// Raw stream access unit, level 7.1 band 3. Caller controls frame rate.
    pub fn encode(&self) -> R<Vec<u8>> {
        self.check()?;
        let mut out = vec![0;4];
        out.extend(b"aPv1");
        out.extend([0,0,0,0,1,0,1,0,33,213,96]);
        for dim in [self.width,self.height] { out.extend(&(dim as u32).to_be_bytes()[1..]); }
        out.extend([0x22,self.distance_ms,0,0]);
        let mut flags = Writer::default();
        flags.put(0,2);
        flags.put(self.width.div_ceil(16).max(16) as u32,20);
        flags.put(self.height.div_ceil(16).max(8) as u32,20);
        flags.put(0,9);
        out.extend(flags.data);
        let tile = out.len();
        out.extend([0,0,0,0,0,20,0,0]);
        out.extend([0;12]);
        out.extend(self.qp);
        out.push(0);
        for (i,component) in self.blocks.iter().enumerate() {
            let data = encode_component(component);
            let start = tile+8+i*4;
            out[start..start+4].copy_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend(data);
        }
        for pos in [0,8,tile] {
            let len = (out.len()-pos-4) as u32;
            out[pos..pos+4].copy_from_slice(&len.to_be_bytes());
        }
        Ok(out)
    }
}

/// Decode one raw AU and return the unconsumed stream.
pub fn decode(stream:&[u8]) -> R<(Frame,&[u8])> {
    let length = Reader::new(stream).get(32)? as usize;
    if length>128*1024*1024 { return Err(no("APV access unit exceeds 128 MiB")); }
    let unit = stream.get(4..4+length).ok_or_else(|| bad("truncated APV access unit"))?;
    let mut bits = Reader::new(unit);
    if bits.take(4)?!=b"aPv1" { return Err(bad("wrong APV signature")); }
    let pbu = bits.get(32)? as usize;
    if pbu!=length-8 || bits.get(8)?!=1 { return Err(no("requires one primary APV PBU")); }
    if matches!(bits.get(16)?,0|65535) { return Err(bad("invalid primary APV group")); }
    bits.zero(8)?;
    if bits.get(8)?!=33 { return Err(no("only APV 422-10 profile supported")); }
    let level = bits.get(8)?;
    if !(30..=213).contains(&level) || !matches!(level%30,0|3) || bits.get(3)?>3 {
        return Err(bad("invalid APV level or band"));
    }
    bits.zero(5)?;
    let width = bits.get(24)? as usize;
    let height = bits.get(24)? as usize;
    let m = geometry(width,height)?;
    if bits.get(8)?!=0x22 { return Err(bad("APV profile and chroma/depth mismatch")); }
    let distance_ms = bits.get(8)? as u8;
    bits.zero(16)?;
    if bits.get(2)?!=0 { return Err(no("APV color description or custom quantizer")); }
    let tw = bits.get(20)? as usize;
    let th = bits.get(20)? as usize;
    if tw<16 || th<8 { return Err(bad("APV tile below minimum dimensions")); }
    if tw<width.div_ceil(16) || th<height.div_ceil(16) {
        return Err(no("requires one APV tile"));
    }
    // RFC 9924 section 5.3.8. Never use the optional copy as an
    // independent payload length or allocate based on it.
    let repeated = if bits.get(1)?!=0 { Some(bits.get(32)?) } else { None };
    bits.zero(13)?;
    let size = bits.get(32)? as usize;
    if repeated.is_some_and(|n| n as usize!=size) {
        return Err(bad("APV frame and tile sizes disagree"));
    }
    let mut tile = Reader::new(bits.take(size)?);
    if unit[bits.pos/8..].iter().any(|&b| b!=255) { return Err(bad("invalid APV frame filler")); }
    if tile.get(16)?!=20 || tile.get(16)?!=0 { return Err(bad("incorrect APV tile header size or index")); }
    let mut sizes = [0;3];
    for s in &mut sizes { *s = tile.get(32)? as usize; }
    let mut qp = [0;3];
    for q in &mut qp {
        *q = tile.get(8)? as u8;
        if *q>63 { return Err(bad("invalid APV QP")); }
    }
    tile.zero(8)?;
    let mut blocks = [Vec::new(),Vec::new(),Vec::new()];
    for i in 0..3 {
        blocks[i] = decode_component(tile.take(sizes[i])?,m*if i==0 { 4 } else { 2 })?;
    }
    Ok((Frame { width,height,distance_ms,qp,blocks },&stream[4+length..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_tile_size_must_agree() {
        let f = Frame::neutral(256,128,0).unwrap();
        let mut bytes = f.encode().unwrap();
        let size = u32::from_be_bytes(bytes[36..40].try_into().unwrap());
        // Figure 15. The size follows the flag at bit 42 of this header.
        let packed = ((1u64<<32)|u64::from(size))<<13;
        bytes.splice(34..36,packed.to_be_bytes()[2..].iter().copied());
        for pos in [0,8] {
            let n = (bytes.len()-pos-4) as u32;
            bytes[pos..pos+4].copy_from_slice(&n.to_be_bytes());
        }
        let (decoded,tail) = decode(&bytes).unwrap();
        assert!(tail.is_empty());
        assert_eq!(decoded.blocks,f.blocks);
        for pos in [34,35,36,37,38,39,43,45,47,63] {
            let mut bad = bytes.clone();
            bad[pos] ^= 1;
            assert!(decode(&bad).is_err(),"byte {pos}");
        }
    }

    #[test]
    fn geometry_and_neutral_planes() {
        for (w,h) in [(2,1),(18,17),(256,128)] {
            let f = Frame::neutral(w,h,7).unwrap();
            let bytes = f.encode().unwrap();
            let (g,tail) = decode(&bytes).unwrap();
            assert!(tail.is_empty());
            assert_eq!((g.width,g.height,g.distance_ms),(w,h,7));
            assert_eq!(g.pixels().unwrap(),[vec![512;w*h],vec![512;w*h/2],vec![512;w*h/2]]);
            for pos in [4,12,15,16,18,25,28,42,59] {
                let mut bad = bytes.clone();
                bad[pos] ^= 1;
                assert!(decode(&bad).is_err());
            }
        }
        assert!(Frame::neutral(1,1,0).is_err());
    }
}

mod transform;
mod picture;
mod metadata;
mod unit;
pub use picture::{Picture,Format,Color};
pub use metadata::{Metadata,Payload};
pub use unit::{AccessUnit,read_unit};
