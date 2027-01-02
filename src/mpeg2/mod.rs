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
    #[inline]
    fn get(&mut self, mut n: usize) -> R<usize> {
        if n==0 { return Ok(0); }
        if n<=24 {
            if let Some(bytes)=self.data[self.pos/8..].first_chunk::<4>() {
                let word=u32::from_be_bytes(*bytes)<<(self.pos%8);
                self.pos+=n;
                return Ok((word>>(32-n)) as usize);
            }
        }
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

    #[inline]
    fn bit(&mut self) -> R<bool> {
        let byte=self.data.get(self.pos/8).ok_or_else(|| invalid(&format!("unexpected end at bit {}",self.pos)))?;
        let value=byte&(128>>(self.pos%8))!=0;
        self.pos+=1;
        Ok(value)
    }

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

// H.262 §6.2.1. Look for the final byte of the prefix in groups of
// eight. The subtraction may borrow from the next byte, so check
// each candidate against all three bytes, including across a group.
fn prefix_at(data: &[u8]) -> Option<usize> {
    let ones=0x0101_0101_0101_0101;
    let mut groups=data.get(2..)?.chunks_exact(8);
    for (i,group) in groups.by_ref().enumerate() {
        let v=u64::from_le_bytes(group.try_into().ok()?)^ones;
        let mut hits=v.wrapping_sub(ones)&!v&0x8080_8080_8080_8080;
        while hits!=0 {
            let at=8*i+hits.trailing_zeros() as usize/8;
            if data[at..at+3]==[0,0,1] { return Some(at); }
            hits&=hits-1;
        }
    }
    let start=data.len()-groups.remainder().len()-2;
    data[start..].windows(3).position(|w| w==[0,0,1]).map(|i| start+i)
}

/// Read one start code and its payload, leaving the next prefix intact.
pub fn unit<'a>(data: &mut &'a [u8]) -> R<(u8,&'a [u8])> {
    let prefix=data.iter().position(|&x| x!=0).ok_or_else(|| invalid("missing start code"))?;
    if prefix<2 || data[prefix]!=1 || prefix+1>=data.len() { return Err(invalid("invalid start code prefix")); }
    let code=data[prefix+1];
    let buf=&data[prefix+2..];
    let n=prefix_at(buf).unwrap_or(buf.len());
    if n>usize::MAX/8 { return Err(invalid("unit bit length exceeds address space")); }
    let (payload,tail)=buf.split_at(n);
    *data=tail;
    Ok((code,payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_alignment_and_tail_bits() {
        for len in 0..64 {
            for where_ in 0..=len {
                let mut data=vec![1;len];
                if where_+3<=len { data[where_..where_+2].fill(0); }
                assert_eq!(prefix_at(&data),data.windows(3).position(|x| x==[0,0,1]));
                data.fill(0);
                if where_<len { data[where_]=1; }
                assert_eq!(prefix_at(&data),data.windows(3).position(|x| x==[0,0,1]));
            }
        }
        for pos in 0..40 {
            for n in 0..=24 {
                let data=&[0x4b,0xe1,0x82,0x36,0xa3];
                let mut b=Bits { data,pos };
                let mut serial=Bits { data,pos };
                let expected=(0..n).try_fold(0,|x,_| serial.bit().map(|v| 2*x+usize::from(v)));
                assert_eq!(b.get(n).ok(),expected.ok());
                assert_eq!(b.pos,serial.pos);
            }
        }
    }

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
