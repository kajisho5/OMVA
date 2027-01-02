//! Frame tag, compressed header and partitions (§§9, 19.1–2).
use super::{Bits,R,feature,invalid,tables::*};

#[derive(Clone)]
pub(super) struct Entropy {
    pub coeff: [u8;1056],
    pub mv: [u8;38],
    pub y: [u8;4],
    pub uv: [u8;3],
}

impl Default for Entropy {
    fn default() -> Self {
        Self { coeff:COEFF,mv:MV,y:[112,86,140,37],uv:[162,101,204] }
    }
}

#[derive(Clone,Default)]
pub(super) struct Config {
    pub width: usize,
    pub height: usize,
    pub scale: [u8;2],
    pub absolute: bool,
    pub segment: [[i32;4];2],
    pub adjust: [i32;8],
    pub entropy: Entropy,
}

pub(super) struct Header<'a> {
    pub key: bool,
    pub show: bool,
    pub version: u8,
    pub segmented: bool,
    pub map: Option<[u8;3]>,
    pub simple: bool,
    pub level: i32,
    pub sharp: i32,
    pub adjust: bool,
    pub q: i32,
    pub delta: [i32;5],
    pub refresh: [bool;3],
    pub copy: [u8;2],
    pub bias: [bool;4],
    pub skip: Option<u8>,
    pub reference: [u8;3],
    pub probs: Entropy,
    pub modes: Bits<'a>,
    pub tokens: Vec<Bits<'a>>,
}

fn little(b: &[u8]) -> usize {
    usize::from(b[0])+(usize::from(b[1])<<8)+(usize::from(b[2])<<16)
}

fn split(data: &[u8], count: usize) -> R<Vec<Bits<'_>>> {
    let mut pos=(count-1)*3;
    if data.len()<pos { return Err(invalid("short partition size list")); }
    let mut parts=Vec::with_capacity(count);
    for i in 0..count {
        let len=if i+1==count {data.len()-pos} else {little(&data[3*i..])};
        if len>data.len()-pos { return Err(invalid(&format!("partition {i} size {len} exceeds frame"))); }
        parts.push(Bits::new(&data[pos..pos+len])?);
        pos+=len;
    }
    Ok(parts)
}

impl Config {
    pub fn parse<'a>(&mut self, bytes: &'a [u8]) -> R<Header<'a>> {
        if bytes.len()<3 { return Err(invalid("short frame tag")); }
        let tag=little(bytes);
        let key=tag&1==0;
        let version=((tag>>1)&7) as u8;
        let show=tag&16!=0;
        if version>3 { return Err(feature(&format!("reserved version {version}"))); }
        let start=if key {10} else {3};
        let end=start+(tag>>5);
        if bytes.len()<end { return Err(invalid(&format!("first partition ends at byte {end}"))); }
        if key {
            if bytes[3..6]!=[0x9d,1,0x2a] { return Err(invalid("key frame sync at byte 3")); }
            *self=Self::default();
            self.width=usize::from(u16::from_le_bytes([bytes[6],bytes[7]])&16383);
            self.height=usize::from(u16::from_le_bytes([bytes[8],bytes[9]])&16383);
            self.scale=[bytes[7]>>6,bytes[9]>>6];
            if self.width==0 || self.height==0 { return Err(invalid("zero key frame dimension")); }
        } else if self.width==0 { return Err(invalid("missing key frame")); }

        let mut b=Bits::new(&bytes[start..end])?;
        if key {
            if b.flag()? { return Err(feature("reserved color space")); }
            b.flag()?; // Clamping is always safe.
        }
        let segmented=b.flag()?;
        let mut map=None;
        if segmented {
            let update=b.flag()?;
            if b.flag()? {
                // Annex A (§19.2) specifies one for absolute, unlike §9.3.
                self.absolute=b.flag()?;
                for (i,row) in self.segment.iter_mut().enumerate() {
                    for v in row { *v=if b.flag()? { b.signed(7-i)? } else {0}; }
                }
            }
            if update {
                let mut probs=[255;3];
                for p in &mut probs { if b.flag()? { *p=b.get(8)?; } }
                map=Some(probs);
            }
        }
        let simple=b.flag()?;
        let level=i32::from(b.get(6)?);
        let sharp=i32::from(b.get(3)?);
        let adjust=b.flag()?;
        if adjust && b.flag()? {
            for v in &mut self.adjust { if b.flag()? { *v=b.signed(6)?; } }
        }
        let tokens=split(&bytes[end..],1<<b.get(2)?)?;
        let q=i32::from(b.get(7)?);
        let mut delta=[0;5];
        for d in &mut delta { if b.flag()? { *d=b.signed(4)?; } }

        let mut refresh=[true;3];
        let mut copy=[0;2];
        let mut bias=[false;4];
        if !key {
            refresh[1]=b.flag()?;
            refresh[2]=b.flag()?;
            for i in 0..2 {
                if !refresh[i+1] {
                    copy[i]=b.get(2)?;
                    if copy[i]==3 { return Err(invalid(&format!("reserved copy mode for reference {}",i+1))); }
                }
            }
            bias[2]=b.flag()?;
            bias[3]=b.flag()?;
        }
        let persist=b.flag()?;
        if !key { refresh[0]=b.flag()?; }
        let mut probs=self.entropy.clone();
        for (p,u) in probs.coeff.iter_mut().zip(UPDATE) {
            if b.read(u)? { *p=b.get(8)?; }
        }
        let skip=if b.flag()? {Some(b.get(8)?)} else {None};
        let mut reference=[0;3];
        if !key {
            for r in &mut reference { *r=b.get(8)?; }
            if b.flag()? { for v in &mut probs.y { *v=b.get(8)?; } }
            if b.flag()? { for v in &mut probs.uv { *v=b.get(8)?; } }
            for (p,u) in probs.mv.iter_mut().zip(MV_UPDATE) {
                if b.read(u)? { *p=(b.get(7)?<<1).max(1); }
            }
        }
        if persist { self.entropy=probs.clone(); }
        Ok(Header { key,version,show,segmented,map,simple,level,sharp,adjust,q,delta,
            refresh,copy,bias,skip,reference,probs,modes:b,tokens })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions() {
        let p=split(&[2,0,0,1,2,3],2).unwrap();
        assert_eq!(p[0].data,[1,2]);
        assert_eq!(p[1].data,[3]);
        for data in [&[3,0,0,1,2,3][..],&[9,0,0,1,2,3],&[1,0]] {
            assert!(split(data,2).is_err());
        }
    }

    #[test]
    fn probabilities() {
        let sum=|a: &[u8]| a.iter().map(|&x| u32::from(x)).sum::<u32>();
        assert_eq!([sum(&COEFF),sum(&UPDATE),sum(&KF),sum(&MV),sum(&MV_UPDATE)],
            [174918,268469,77557,6484,9565]);
        for row in TAPS.chunks_exact(6) { assert_eq!(row.iter().sum::<i32>(),128); }
        assert_eq!((DC.iter().sum::<i32>(),AC.iter().sum::<i32>()),(8168,12723));
    }
}
