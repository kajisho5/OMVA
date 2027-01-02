//! Lossless stream framing. Encoded payloads, audio checksums and major
//! sync records remain the caller's responsibility.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

#[derive(Debug,PartialEq)]
pub struct WavPack<'a> {
    /// Bytes 8 through 31 of a WavPack block, including the PCM CRC.
    pub fields:[u8;24],
    /// Function id and unpadded bytes.
    pub metadata:Vec<(u8,&'a [u8])>,
}
fn check(fields:&[u8;24]) -> R<()> {
    if !(0x402..=0x410).contains(&u16::from_le_bytes([fields[0],fields[1]])) {
        return Err(no("unsupported WavPack block version"));
    }
    if fields[16]&8!=0 || fields[19]&16!=0 {
        return Err(no("hybrid and block-checksummed WavPack need separate handling"));
    }
    Ok(())
}
impl<'a> WavPack<'a> {
    pub fn read(src:&'a [u8]) -> R<Self> {
        if src.len()<32 || src.len()>1<<25 || &src[..4]!=b"wvpk" ||
            u32::from_le_bytes([src[4],src[5],src[6],src[7]]) as usize!=src.len()-8 {
            return Err(bad("invalid WavPack header or size above 32 MiB"));
        }
        let mut fields = [0;24];
        fields.copy_from_slice(&src[8..32]);
        check(&fields)?;
        let mut metadata = Vec::new();
        let mut tail = &src[32..];
        while !tail.is_empty() {
            if metadata.len()==4096 { return Err(no("too many WavPack sub-blocks")); }
            let [tag,low,rest @ ..] = tail else { return Err(bad("short WavPack metadata")); };
            let mut words = *low as usize;
            tail = rest;
            if tag&128!=0 {
                let [a,b,t @ ..] = tail else { return Err(bad("short WavPack large length")); };
                words+=256*(*a as usize+256* *b as usize);
                tail=t;
            }
            let odd = (tag>>6&1) as usize;
            if words*2>tail.len() || words*2<odd { return Err(bad("invalid WavPack metadata size")); }
            metadata.push((tag&63,&tail[..words*2-odd]));
            tail=&tail[words*2..];
        }
        Ok(Self{fields,metadata})
    }
    pub fn write(&self) -> R<Vec<u8>> {
        check(&self.fields)?;
        if self.metadata.len()>4096 { return Err(no("too many WavPack sub-blocks")); }
        let mut out = b"wvpk\0\0\0\0".to_vec();
        out.extend(self.fields);
        for &(id,data) in &self.metadata {
            if id>63 || data.len()>0x1fffffe || out.len()+data.len()+5>1<<25 {
                return Err(no("WavPack metadata id or length exceeds limits"));
            }
            let n = data.len().div_ceil(2) as u32;
            out.push(id|((data.len()%2) as u8)<<6|if n>255 {128} else {0});
            out.extend(&n.to_le_bytes()[..if n>255 {3} else {1}]);
            out.extend(data);
            if data.len()%2==1 { out.push(0); }
        }
        let size = out.len() as u32-8;
        out[4..8].copy_from_slice(&size.to_le_bytes());
        Ok(out)
    }
}

#[derive(Debug,PartialEq)]
pub struct Unit<'a> {
    pub timing:u16,
    pub major:Option<&'a [u8;28]>,
    /// High nibble flags, optional two-byte extension and encoded substream.
    pub streams:Vec<(u8,Option<u16>,&'a [u8])>,
}

fn parity(b:&[u8]) -> u8 { b.iter().fold(0,|p,x| p^(x>>4)^(x&15)) }
fn major_ok(b:&[u8;28]) -> R<()> {
    if b[..3]!=[248,114,111] || !matches!(b[3],186|187) {
        return Err(bad("wrong MLP or TrueHD sync word"));
    }
    Ok(())
}

impl<'a> Unit<'a> {
    /// The outer track supplies the known substream count.
    pub fn read(b:&'a [u8],count:usize) -> R<Self> {
        if !(1..=16).contains(&count) { return Err(no("need 1 to 16 substreams")); }
        if b.len()<6 || b.len()!=2*(u16::from_be_bytes([b[0],b[1]])&4095) as usize {
            return Err(bad("MLP access unit length mismatch"));
        }
        let mut start = 4;
        let major = if b[4]>=240 {
            let h = b[4..].first_chunk::<28>().ok_or_else(|| bad("short major sync"))?;
            major_ok(h)?;
            start+=28;
            Some(h)
        } else { None };
        let mut end = start;
        let mut index = Vec::new();
        for _ in 0..count {
            let Some([a,c]) = b[end..].first_chunk::<2>() else { return Err(bad("short substream directory")); };
            end+=2;
            let ext = if *a>=128 {
                let x = b[end..].first_chunk::<2>().ok_or_else(|| bad("short directory extension"))?;
                end+=2;
                Some(u16::from_be_bytes(*x))
            } else { None };
            index.push((a>>4,ext,2*(u16::from_be_bytes([*a,*c])&4095) as usize));
        }
        if parity(&b[..4])^parity(&b[start..end])!=15 { return Err(bad("MLP directory parity mismatch")); }
        let mut prev = 0;
        let mut streams = Vec::new();
        for (flags,ext,next) in index {
            let data = b.get(end+prev..end+next).ok_or_else(|| bad("invalid MLP substream offset"))?;
            streams.push((flags,ext,data));
            prev=next;
        }
        if end+prev!=b.len() { return Err(bad("trailing MLP bytes")); }
        Ok(Self{timing:u16::from_be_bytes([b[2],b[3]]),major,streams})
    }

    pub fn write(&self) -> R<Vec<u8>> {
        if !(1..=16).contains(&self.streams.len()) { return Err(no("need 1 to 16 substreams")); }
        let mut out = vec![0,0];
        out.extend(self.timing.to_be_bytes());
        if let Some(h) = self.major { major_ok(h)?; out.extend(h); }
        let start = out.len();
        let mut n = 0;
        for &(flags,ext,data) in &self.streams {
            if flags>15 || (flags>=8)!=ext.is_some() || data.len()>8190 || data.len()%2!=0 ||
                (self.major.is_none() && out.len()==4 && flags==15) {
                return Err(bad("invalid MLP directory flags or size"));
            }
            n+=data.len();
            if n+out.len()+2+2*usize::from(ext.is_some())>8190 { return Err(no("MLP unit exceeds 4095 words")); }
            out.extend((((flags as u16)<<12)|(n/2) as u16).to_be_bytes());
            if let Some(v) = ext { out.extend(v.to_be_bytes()); }
        }
        let words = ((out.len()+n)/2) as u16;
        out[..2].copy_from_slice(&words.to_be_bytes());
        let p = 15^parity(&out[..4])^parity(&out[start..]);
        out[0]|=p<<4;
        for &(_,_,bytes) in &self.streams { out.extend(bytes); }
        Ok(out)
    }
}

#[derive(Debug,PartialEq)]
pub enum Block<'a> { Wv(WavPack<'a>),Mlp(Unit<'a>) }

/// Explicit framing selection prevents treating an unknown input as MLP.
pub enum Framing { WavPack,Mlp(usize),Tta,Shorten }
impl Framing {
    pub fn read(self,b:&[u8]) -> R<Block<'_>> {
        match self {
            Self::WavPack => WavPack::read(b).map(Block::Wv),
            Self::Mlp(n) => Unit::read(b,n).map(Block::Mlp),
            Self::Tta => Err(no("TTA framing specification unavailable")),
            Self::Shorten => Err(no("Shorten command syntax not verified")),
        }
    }
}
