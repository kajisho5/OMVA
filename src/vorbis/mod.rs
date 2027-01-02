//! Vorbis I (Xiph.Org, July 2020), including the Ogg mapping in Appendix A.
use crate::{corrupt,unsupported,PErr,R};

mod ogg;
mod book;
pub use ogg::{packets,Packet};

fn invalid(reason: &str) -> PErr { corrupt("invalid_bitstream",&format!("Vorbis: {reason}")) }
fn feature(reason: &str) -> PErr { unsupported("unsupported_format",&format!("Vorbis: {reason}")) }
fn ilog(x: usize) -> usize { (usize::BITS-x.leading_zeros()) as usize }

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    ended: bool,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data,pos:0,ended:false } }

    fn get(&mut self, n: usize) -> R<usize> {
        if self.ended || self.data.len().saturating_mul(8)-self.pos<n {
            self.ended=true;
            return Err(invalid(&format!("end of packet at bit {} reading {n} bits",self.pos)));
        }
        let mut read=0;
        let mut v=0;
        while read<n {
            let off=self.pos%8;
            let take=(n-read).min(8-off);
            v|=(usize::from(self.data[self.pos/8]>>off)&((1<<take)-1))<<read;
            self.pos+=take;
            read+=take;
        }
        Ok(v)
    }

    fn flag(&mut self) -> R<bool> { Ok(self.get(1)?!=0) }

    fn expect(&mut self, n: usize, v: usize) -> R<()> {
        let x=self.get(n)?;
        if x!=v { return Err(invalid(&format!("expected {v} at bit {}, found {x}",self.pos-n))); }
        Ok(())
    }

    fn index(&mut self, n: usize, len: usize) -> R<usize> {
        let x=self.get(n)?;
        if x>=len { return Err(invalid(&format!("index {x} outside {len} entries at bit {}",self.pos-n))); }
        Ok(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_first() {
        let mut cross=Bits::new(&[0,1]);
        assert_eq!(cross.get(9).unwrap(),256);
        let mut b=Bits::new(&[0x91,0x3e]);
        assert_eq!(b.get(3).unwrap(),1);
        assert_eq!(b.get(9).unwrap(),0x1d2);
        assert_eq!(b.get(4).unwrap(),3);
        assert_eq!(b.get(0).unwrap(),0);
        assert!(b.flag().is_err());
        assert!(b.get(0).is_err());
        assert_eq!([0,1,2,3,4,255].map(ilog),[0,1,2,2,3,8]);
    }
}
mod setup;
mod floor;
mod residue;
pub use setup::Setup;
mod synthesis;
pub use synthesis::{decode,Decoder,Audio};
