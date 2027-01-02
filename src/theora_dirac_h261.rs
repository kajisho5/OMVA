//! H.261 video, Theora identification and VC-2 parse units.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

#[derive(Debug,PartialEq)]
pub struct Theora {
    pub width:u16,pub height:u16,pub fps:(u32,u32),pub pixel_format:u8,
}
impl Theora {
    /// Canonical 3.2.1 header, picture at the bottom left, unspecified aspect and color.
    pub fn write(&self) -> R<Vec<u8>> {
        if self.width==0 || self.height==0 || self.fps.0==0 || self.fps.1==0 ||
            !matches!(self.pixel_format,0|2|3) { return Err(bad("invalid Theora size, rate or pixel format")); }
        let mut b = b"\x80theora\x03\x02\x01".to_vec();
        for x in [self.width,self.height] { b.extend(x.div_ceil(16).to_be_bytes()); }
        for x in [self.width,self.height] { b.push(0); b.extend(x.to_be_bytes()); }
        b.extend([0,0]);
        b.extend(self.fps.0.to_be_bytes());
        b.extend(self.fps.1.to_be_bytes());
        b.extend([0;10]);
        b.extend((6u16<<5|((self.pixel_format as u16)<<3)).to_be_bytes());
        Ok(b)
    }
    pub fn read(b:&[u8]) -> R<Self> {
        if b.len()!=42 || !b.starts_with(b"\x80theora") { return Err(bad("wrong Theora identification")); }
        let h = Self{width:u16::from_be_bytes([b[15],b[16]]),height:u16::from_be_bytes([b[18],b[19]]),
            fps:(word(&b[22..]),word(&b[26..])),pixel_format:b[41]>>3&3};
        if h.write()?!=b { return Err(no("only canonical Theora 3.2.1 identification supported")); }
        Ok(h)
    }
}
fn word(b:&[u8]) -> u32 { u32::from_be_bytes([b[0],b[1],b[2],b[3]]) }

#[derive(Debug,PartialEq)]
pub struct Vc2<'a> { pub code:u8,pub previous:u32,pub data:&'a [u8] }
impl<'a> Vc2<'a> {
    fn next(&self) -> R<u32> {
        if !matches!(self.code,0|16|32|48|200|232|236) || self.data.len()>1<<25 {
            return Err(no("unrecognized VC-2 parse code or over 32 MiB"));
        }
        if self.previous>0 && self.previous<13 { return Err(bad("short previous parse offset")); }
        if self.code==16 {
            if !self.data.is_empty() { return Err(bad("data after VC-2 end")); }
            return Ok(0);
        }
        Ok(13+self.data.len() as u32)
    }
    pub fn read(b:&'a [u8]) -> R<Self> {
        if b.len()<13 || &b[..4]!=b"BBCD" { return Err(bad("missing VC-2 parse header")); }
        let u = Self{code:b[4],previous:word(&b[9..]),data:&b[13..]};
        if u.next()?!=word(&b[5..]) { return Err(bad("VC-2 next offset mismatch")); }
        Ok(u)
    }
    pub fn write(&self) -> R<Vec<u8>> {
        let mut b = b"BBCD".to_vec();
        b.push(self.code);
        b.extend(self.next()?.to_be_bytes());
        b.extend(self.previous.to_be_bytes());
        b.extend(self.data);
        Ok(b)
    }
}

pub mod h261;
pub use h261::{h261_encode,h261_decode};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mba_stuffing_at_boundaries_only() {
        for (cif,len) in [(false,38016),(true,152064)] {
            let p = vec![128;len];
            let data = h261_encode(cif,31,&p).unwrap();
            assert_eq!(data[..4],[0,1,15,if cif {142} else {134}]);
            let mut bits = String::new();
            for byte in &data { bits.push_str(&format!("{byte:08b}")); }
            for at in [58,123,58+33*65,58+33*65+26,bits.len()] {
                let mut s = bits.clone();
                s.insert_str(at,&"00000001111".repeat(8));
                let mut padded:Vec<u8> = s.as_bytes().chunks_exact(8).map(|b|
                    b.iter().fold(0,|v,x| 2*v+(x-b'0'))).collect();
                assert_eq!(h261_decode(&padded).unwrap(),(cif,31,p.clone()));
                padded[at/8] ^= 128>>(at%8);
                assert!(h261_decode(&padded).is_err());
            }
            // Codes that fill up can be cut within the last one, where nothing is lost. One byte more
            // belongs to the last macroblock.
            let filled = (0..data.len()/11).take_while(|n| data[data.len()-11*(n+1)..][..11]==data[data.len()-11..]).count()*11;
            if filled>0 { assert_eq!(h261_decode(&data[..data.len()-1]).unwrap(),(cif,31,p.clone())); }
            assert!(h261_decode(&data[..data.len()-filled-1]).is_err());
            assert!(h261_encode(cif,32,&p).is_err());
        }
    }
}
