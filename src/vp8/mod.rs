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

// §7.2. The high byte is the code value. The following avail bits
// enter that byte as the decoder doubles the selected interval.
struct Bits<'a> {
    data: &'a [u8],
    next: usize,
    range: u32,
    avail: u32,
    value: u64,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> R<Self> {
        let &head=data.first().ok_or_else(|| invalid("empty partition"))?;
        if head==255 { return Err(invalid("initial code outside interval")); }
        Ok(Self { data,next:1,range:255,avail:0,value:u64::from(head)<<56 })
    }

    fn position(&self) -> u64 { self.next as u64*8-u64::from(self.avail) }

    // Called with at most six bits in reserve. Six more whole bytes
    // always fit, without displacing the current interval or its tail.
    #[inline(never)]
    fn refill(&mut self) -> bool {
        let rest=&self.data[self.next..];
        let (bits,n)=if let Some(bytes)=rest.first_chunk::<8>() {
            (u64::from_be_bytes(*bytes)&!65535,6)
        } else {
            if rest.is_empty() { return false; }
            let mut bytes=[0;8];
            let n=rest.len().min(6);
            bytes[..n].copy_from_slice(&rest[..n]);
            (u64::from_be_bytes(bytes),n)
        };
        self.value|=bits>>(8+self.avail);
        self.avail+=n as u32*8;
        self.next+=n;
        true
    }

    #[cold]
    fn truncated(&mut self, range: u32, adjust: u64) -> PErr {
        self.range=range<<self.avail;
        self.value=self.value.wrapping_sub(adjust)<<self.avail;
        self.avail=0;
        invalid(&format!("partition ends at bit {}",self.position()))
    }

    #[inline(always)]
    fn read(&mut self, p: u8) -> R<bool> {
        let split=1+(self.range.wrapping_sub(1).wrapping_mul(u32::from(p))>>8);
        let boundary=u64::from(split)<<56;
        let one=self.value>=boundary;
        let range=if one {self.range.wrapping_sub(split)} else {split};
        // Both intervals are nonempty. Restoring 128..=255 takes
        // the number of leading zeros in the low byte, at most seven.
        let n=(range as u8).leading_zeros();
        if self.avail<n && !self.refill() {
            return Err(self.truncated(range,if one {boundary} else {0}));
        }
        self.range=range.wrapping_shl(n);
        self.value=self.value.wrapping_sub(if one {boundary} else {0}).wrapping_shl(n);
        self.avail=self.avail.wrapping_sub(n);
        Ok(one)
    }

    #[inline(always)]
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
        assert_eq!((b.range,b.value>>56,b.position()),(254,0,9));
        assert!(!b.read(1).unwrap());
        assert_eq!((b.range,b.value>>56,b.position()),(128,0,16));
        assert!(b.get(8).is_ok());
        assert!(b.flag().is_err());
        assert!(Bits::new(&[255]).is_err());
    }

    #[test]
    fn buffered_intervals_match_serial_bits() {
        let mut seed=7963u32;
        let mut next=|| {
            seed^=seed<<13;
            seed^=seed>>17;
            seed^=seed<<5;
            seed as u8
        };
        for len in 1..=96 {
            let mut data: Vec<_>=(0..len).map(|_| next()).collect();
            data[0]=data[0].min(254);
            let mut b=Bits::new(&data).unwrap();
            let (mut range,mut value,mut at)=(255u32,u32::from(data[0]),8);
            for i in 0..4096 {
                let p=match i%5 {0=>0,1=>255,2=>128,_=>next()};
                let split=1+(((range-1)*u32::from(p))>>8);
                let one=value>=split;
                if one { value-=split; range-=split; } else { range=split; }
                while range<128 && at<len*8 {
                    value=2*value+u32::from((data[at/8]>>(7-at%8))&1);
                    at+=1;
                    range*=2;
                }
                let got=b.read(p);
                assert_eq!((b.range,b.value>>56,b.position()),(range,u64::from(value),at as u64));
                if range<128 {
                    assert_eq!(got.unwrap_err().message,format!("VP8: partition ends at bit {at}"));
                    break;
                }
                assert_eq!(got.unwrap(),one);
            }
        }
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
                *d=(i16::from(*d).saturating_add(v)).clamp(0,255) as u8;
            }
        }
    }
}

mod filter;
mod decode;
pub use decode::{Decoder,Frame};
mod motion;
