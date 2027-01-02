//! VP8 elementary pictures (RFC 6386).
use crate::{PErr,R,corrupt,unsupported};
mod tables;
mod header;

fn invalid(s: &str) -> PErr { corrupt("invalid_bitstream",&format!("VP8: {s}")) }
fn feature(s: &str) -> PErr { unsupported("unsupported_format",&format!("VP8: {s}")) }

/// Iterate the coded frames in a VP80 IVF file. Walk the actual bytes,
/// never allocating from the declared count.
pub fn ivf(data: &[u8], mut frame: impl FnMut(&[u8]) -> R<()>) -> R<()> {
    if data.len()<32 || &data[..12]!=b"DKIF\0\0\x20\0VP80" { return Err(invalid("expected VP80 IVF header")); }
    let mut offset=32;
    if data.len()==offset { return Err(invalid("empty IVF stream")); }
    while offset<data.len() {
        let rest=&data[offset..];
        if rest.len()<12 { return Err(invalid(&format!("truncated IVF header at {offset}"))); }
        let size=u32::from_le_bytes([rest[0],rest[1],rest[2],rest[3]]) as usize;
        if size==0 || size>rest.len()-12 { return Err(invalid(&format!("bad IVF size {size} at {offset}"))); }
        frame(&rest[12..12+size])?;
        offset+=12+size;
    }
    Ok(())
}

/// Whether decoding can begin with a picture: a key frame that is shown (§9.1).
pub fn is_key(data: &[u8]) -> bool {
    data.first().is_some_and(|first| first&17==16)
}

/// The size that a key frame states, shown or not.
pub fn key_size(data: &[u8]) -> Option<(u32,u32)> {
    let size=|at: usize| data.get(at..at+2).map(|b| u32::from(u16::from_le_bytes([b[0],b[1]])&16383));
    if data.first()?&1!=0 || data.get(3..6)?!=[0x9d,1,0x2a] { return None; }
    Some((size(6)?,size(8)?))
}

// §7.2. Keep the upper eight bits of the code value. Fetch another
// input bit only when the current interval has to be doubled.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    value: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> R<Self> {
        let &head=data.first().ok_or_else(|| invalid("empty partition"))?;
        if head==255 { return Err(invalid("initial code outside interval")); }
        Ok(Self { data,pos:8,range:255,value:u32::from(head) })
    }

    fn read(&mut self, p: u8) -> R<bool> {
        let split=1+(((self.range-1)*u32::from(p))>>8);
        let one=self.value>=split;
        if one {
            self.value-=split;
            self.range-=split;
        } else {
            self.range=split;
        }
        while self.range<128 {
            let byte=self.data.get(self.pos/8).ok_or_else(|| invalid(&format!("partition ends at bit {}",self.pos)))?;
            self.value=2*self.value+u32::from((byte>>(7-self.pos%8))&1);
            self.pos+=1;
            self.range*=2;
        }
        Ok(one)
    }

    fn flag(&mut self) -> R<bool> { self.read(128) }

    fn get(&mut self, n: usize) -> R<u8> {
        let mut v=0;
        for _ in 0..n { v=(v<<1)|u8::from(self.flag()?); }
        Ok(v)
    }

    fn signed(&mut self, n: usize) -> R<i32> {
        let v=i32::from(self.get(n)?);
        Ok(if self.flag()? {-v} else {v})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals() {
        let mut b=Bits::new(&[128,0,0]).unwrap();
        assert!(b.flag().unwrap());
        assert_eq!((b.range,b.value,b.pos),(254,0,9));
        assert!(!b.read(1).unwrap());
        assert_eq!((b.range,b.value,b.pos),(128,0,16));
        assert!(b.get(8).is_ok());
        assert!(b.flag().is_err());
        assert!(Bits::new(&[255]).is_err());
    }

    #[test]
    fn framing() {
        let mut data=[0;45];
        data[..12].copy_from_slice(b"DKIF\0\0\x20\0VP80");
        data[32]=1;
        data[44]=73;
        let mut n=0;
        ivf(&data,|v| { assert_eq!(v,[73]); n+=1; Ok(()) }).unwrap();
        assert_eq!(n,1);
        for i in 0..45 { assert!(ivf(&data[..i],|_| Ok(())).is_err()); }
        data[35]=255;
        assert!(ivf(&data,|_| Ok(())).is_err());
    }
}

mod residual;
mod intra;

struct Plane {
    stride: usize,
    pixels: Vec<u8>,
}

impl Plane {
    fn new(width: usize, height: usize) -> Self {
        Self { stride:width,pixels:vec![0;width*height] }
    }

    fn add(&mut self, x: usize, y: usize, block: &residual::Block) {
        for j in 0..4 {
            let start=(y+j)*self.stride+x;
            for (d,&v) in self.pixels[start..start+4].iter_mut().zip(&block[j*4..]) {
                *d=(i32::from(*d)+v).clamp(0,255) as u8;
            }
        }
    }
}

mod filter;
mod decode;
pub use decode::{Decoder,Frame};
mod motion;
