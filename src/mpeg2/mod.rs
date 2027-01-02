//! MPEG-2 video elementary streams. ITU-T H.262 (02/2000).
use crate::{PErr,R,corrupt,unsupported,h264::Stated};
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
pub use decode::{decode,Decoder,Frame};

/// What the first sequence header in an access unit states, and the number of the kind of
/// colours in H.264. `None` without one.
pub fn stated(mut data: &[u8]) -> R<Option<(Stated,u32)>> {
    while data.iter().any(|&byte| byte!=0) {
        let (code,body)=unit(&mut data)?;
        if code==0xb3 {
            let s=Sequence::read(body,&mut data)?;
            let (width,height)=(s.width as u32,s.height as u32);
            return Ok(Some((Stated { width,height,color:s.color,sample_aspect:s.sample_aspect() },s.chroma as u32)));
        }
    }
    Ok(None)
}

/// Whether an access unit has something that the pictures behind it need, even if none of
/// them refers to its picture: a sequence header or the end of a sequence, or matrices.
pub fn is_lasting(data: &[u8]) -> bool {
    let mut at=0;
    while let Some(next)=data.get(at..).and_then(|rest| rest.windows(3).position(|w| w==[0,0,1])) {
        at+=next+3;
        match data.get(at) {
            Some(0xb3 | 0xb7) => return true,
            Some(0xb5) if data.get(at+1).is_some_and(|id| id>>4==3) => return true,
            _ => (),
        }
    }
    false
}

/// What the headers in front of the first picture of an access unit say about it.
#[derive(Debug,Clone,Copy,PartialEq)]
pub struct Head {
    /// 1 for I, 2 for P, 3 for B (§6.3.9).
    pub kind: u8,
    pub has_sequence: bool,
    /// The B pictures behind it refer to nothing in front of it (§6.3.8).
    pub is_closed: bool,
}

impl Head {
    /// `None` if the picture header does not lie within `data`.
    pub fn read(data: &[u8]) -> Option<Head> {
        let (mut has_sequence,mut is_closed)=(false,false);
        let mut at=0;
        loop {
            at+=data.get(at..)?.windows(3).position(|w| w==[0,0,1])?+3;
            match data.get(at)? {
                0xb3 => has_sequence=true,
                // Behind the time, which has 25 bits.
                0xb8 => is_closed=data.get(at+4)?&0x40!=0,
                0 => return Some(Head { kind:data.get(at+2)?>>3&7,has_sequence,is_closed }),
                _ => (),
            }
        }
    }
}

mod encode;
pub use encode::encode;
