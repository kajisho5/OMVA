//! MPEG-2 video elementary streams. ITU-T H.262 (02/2000).
use crate::{PErr,R,corrupt,unsupported};
mod tables;
mod syntax;
mod block;
pub use syntax::Sequence;

fn invalid(s: &str) -> PErr { corrupt("invalid_bitstream",&format!("MPEG-2: {s}")) }
fn feature(s: &str) -> PErr { unsupported("unsupported_format",&format!("MPEG-2: {s}")) }

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn get(&mut self, mut n: usize) -> R<usize> {
        let mut v = 0;
        while n!=0 {
            let x=*self.data.get(self.pos/8).ok_or_else(|| invalid(&format!("unexpected end at bit {}",self.pos)))?;
            let left=8-self.pos%8;
            let take=left.min(n);
            v=(v<<take)|(usize::from(x>>(left-take))&((1<<take)-1));
            self.pos+=take;
            n-=take;
        }
        Ok(v)
    }

    fn bit(&mut self) -> R<bool> { Ok(self.get(1)?!=0) }

    fn expect(&mut self, n: usize, value: usize) -> R<()> {
        let actual=self.get(n)?;
        if actual!=value {
            return Err(invalid(&format!("expected {value}, found {actual} at bit {}",self.pos-n)));
        }
        Ok(())
    }

    fn end(&self) -> bool {
        let mut rest=&self.data[self.pos/8..];
        if self.pos%8!=0 {
            if rest[0]<<(self.pos%8)!=0 { return false; }
            rest=&rest[1..];
        }
        rest.iter().all(|&x| x==0)
    }

    fn padding(&self) -> R<()> {
        if !self.end() { return Err(invalid(&format!("nonzero padding at bit {}",self.pos))); }
        Ok(())
    }
}

/// Read one start code and its payload, leaving the next prefix intact.
pub fn unit<'a>(data: &mut &'a [u8]) -> R<(u8,&'a [u8])> {
    let prefix=data.iter().position(|&x| x!=0).ok_or_else(|| invalid("missing start code"))?;
    if prefix<2 || data[prefix]!=1 || prefix+1>=data.len() { return Err(invalid("invalid start code prefix")); }
    let code=data[prefix+1];
    let buf=&data[prefix+2..];
    let n=buf.windows(3).position(|w| w==[0,0,1]).unwrap_or(buf.len());
    let (payload,tail)=buf.split_at(n);
    *data=tail;
    Ok((code,payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries() {
        let mut bytes=&[0,0,0,1,0xb3,9,8,0,0,1,0xb7][..];
        assert_eq!(unit(&mut bytes).unwrap(),(0xb3,&[9,8][..]));
        assert_eq!(unit(&mut bytes).unwrap(),(0xb7,&[][..]));
        assert!(unit(&mut bytes).is_err());
        for mut bad in [&[0,1,3][..],&[0,0,1],&[0,0,2,3]] { assert!(unit(&mut bad).is_err()); }
    }
}

mod motion;
mod decode;
pub use decode::{decode,Frame};

mod encode;
pub use encode::encode;
