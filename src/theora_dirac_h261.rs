//! H.261 intra pictures, Theora identification and VC-2 parse units.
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
        if !matches!(self.code,0|8|16|32|48|72|200|204|232|236) || self.data.len()>1<<25 {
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

// Visit 8x8 blocks in GOB, macroblock and component order.
fn blocks(cif:bool,mut gob:impl FnMut(usize,usize,usize,usize) -> R<()>) -> R<()> {
    let cols = if cif {2} else {1};
    let w = cols*176;
    let n = w*144*cols;
    for g in 0..3*cols*cols {
        let group = if cif {g+1} else {2*g+1};
        for mb in 0..33 {
            let x = (g%cols*11+mb%11)*16;
            let y = (g/cols*3+mb/11)*16;
            for k in 0..6 {
                let (start,stride) = if k<4 { ((y+k/2*8)*w+x+k%2*8,w) }
                    else { (n+(k-4)*n/4+y/2*(w/2)+x/2,w/2) };
                gob(if mb+k==0 {group} else {0},k,start,stride)?;
            }
        }
    }
    Ok(())
}

/// Full planar Y, Cb, Cr 4:2:0. DC-only intra coding is lossy.
pub fn h261_encode(cif:bool,tr:u8,p:&[u8]) -> R<Vec<u8>> {
    if tr>=32 || p.len()!=if cif {152064} else {38016} { return Err(bad("invalid CIF or QCIF frame or temporal reference")); }
    let mut bits = Vec::new();
    let mut put = |n:usize,v:usize| { for j in (0..n).rev() { bits.push(((v>>j)&1) as u8); } };
    put(20,16);
    put(5,tr as usize);
    put(7,if cif {14} else {6});
    blocks(cif,|g,k,i,w| {
        if g!=0 { put(16,1); put(4,g); put(6,2); }
        if k==0 { put(5,17); }
        let mut sum = 0usize;
        for y in 0..8 { for x in 0..8 { sum+=p[i+y*w+x] as usize; } }
        let dc = ((sum+32)/64).clamp(1,254);
        put(8,if dc==128 {255} else {dc});
        put(2,2);
        Ok(())
    })?;
    while bits.len()%8!=0 { bits.extend([0,0,0,0,0,0,0,1,1,1,1]); }
    Ok(bits.chunks_exact(8).map(|a| a.iter().fold(0,|v,x| (v<<1)|x)).collect())
}

pub fn h261_decode(b:&[u8]) -> R<(bool,u8,Vec<u8>)> {
    if b.len()>4096 { return Err(no("expected one DC-only H.261 picture")); }
    let mut pos = 0;
    let get = |pos:&mut usize,n:usize| -> R<usize> {
        if *pos+n>b.len()*8 { return Err(bad("short H.261 picture")); }
        let mut v = 0;
        for _ in 0..n {
            v = v*2+((b[*pos/8]>>(7-*pos%8))&1) as usize;
            *pos+=1;
        }
        Ok(v)
    };
    // H.261 4.2.3.1, Table 1. Consume only complete MBA stuffing
    // words at legal boundaries. Never resynchronize across invalid bits.
    let skip = |pos:&mut usize| {
        loop {
            let mut after = *pos;
            if !matches!(get(&mut after,11),Ok(15)) { break; }
            *pos = after;
        }
    };
    if get(&mut pos,20)?!=16 { return Err(bad("wrong picture start code")); }
    let tr = get(&mut pos,5)? as u8;
    let cif = match get(&mut pos,7)? {6=>false,14=>true,_=>return Err(no("unsupported H.261 picture type"))};
    let mut p = vec![0;if cif {152064} else {38016}];
    blocks(cif,|g,k,i,w| {
        if g!=0 && (get(&mut pos,16)?!=1 || get(&mut pos,4)?!=g || get(&mut pos,6)?!=2) { return Err(no("expected ordered H.261 groups with quantizer one")); }
        if g!=0 { skip(&mut pos); }
        if k==0 && get(&mut pos,5)?!=17 { return Err(no("need consecutive intra macroblocks")); }
        let dc = match get(&mut pos,8)? {0|128=>return Err(bad("forbidden intra DC")),255=>128,v=>v as u8};
        if get(&mut pos,2)?!=2 { return Err(no("AC coefficients not supported")); }
        for y in 0..8 { p[i+y*w..i+y*w+8].fill(dc); }
        if k==5 { skip(&mut pos); }
        Ok(())
    })?;
    if pos!=b.len()*8 { return Err(bad("invalid H.261 stuffing")); }
    Ok((cif,tr,p))
}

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
            assert!(h261_decode(&data[..data.len()-1]).is_err());
            assert!(h261_encode(cif,32,&p).is_err());
        }
    }
}

/// Full elementary VC-2 streams.
pub mod vc2;
