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
// WavPack 4 & 5 Binary File / Block Format, sections 1 and 2.
const MAX_BLOCK:usize = 1<<20;

fn check(fields:&[u8;24]) -> R<()> {
    if !(0x402..=0x410).contains(&u16::from_le_bytes([fields[0],fields[1]])) {
        return Err(no("unsupported WavPack block version"));
    }
    if u32::from_le_bytes(fields[12..16].try_into().unwrap())>131072 {
        return Err(bad("WavPack sample count exceeds block limit"));
    }
    if fields[16]&8!=0 || fields[19]&16!=0 {
        return Err(no("hybrid and block-checksummed WavPack need separate handling"));
    }
    Ok(())
}
impl<'a> WavPack<'a> {
    pub fn read(src:&'a [u8]) -> R<Self> {
        if src.len()<32 || src.len()>MAX_BLOCK || &src[..4]!=b"wvpk" ||
            u32::from_le_bytes([src[4],src[5],src[6],src[7]]) as usize!=src.len()-8 {
            return Err(bad("invalid WavPack header or size above 1 MiB"));
        }
        let mut fields = [0;24];
        fields.copy_from_slice(&src[8..32]);
        check(&fields)?;
        let mut metadata = Vec::new();
        let mut tail = &src[32..];
        while !tail.is_empty() {
            if metadata.len()==4096 { return Err(no("too many WavPack sub-blocks")); }
            let [tag,low,rest @ ..] = tail else { return Err(bad("short WavPack metadata")); };
            if tag&63==0x2f { return Err(bad("unflagged WavPack block checksum")); }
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
        let mut size = 32;
        for &(id,data) in &self.metadata {
            if id==0x2f { return Err(bad("unflagged WavPack block checksum")); }
            if id>63 || data.len()>MAX_BLOCK {
                return Err(no("WavPack metadata id or length exceeds limits"));
            }
            size += if data.len()>510 { 4 } else { 2 };
            size += data.len().next_multiple_of(2);
            if size>MAX_BLOCK { return Err(no("WavPack block exceeds 1 MiB")); }
        }
        let mut out = Vec::with_capacity(size);
        out.extend(b"wvpk");
        out.extend((size as u32-8).to_le_bytes());
        out.extend(self.fields);
        for &(id,data) in &self.metadata {
            let n = data.len().div_ceil(2) as u32;
            out.push(id|((data.len()%2) as u8)<<6|if n>255 {128} else {0});
            out.extend(&n.to_le_bytes()[..if n>255 {3} else {1}]);
            out.extend(data);
            if data.len()%2==1 { out.push(0); }
        }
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
fn major_ok(b:&[u8;28],count:usize) -> R<()> {
    if b[..3]!=[248,114,111] || !matches!(b[3],186|187) {
        return Err(bad("wrong MLP or TrueHD sync word"));
    }
    if b[3]==187 && (b[8..10]!=[183,82] || usize::from(b[16]>>4)!=count) {
        return Err(bad("MLP info signature or substream count mismatch"));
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
            major_ok(h,count)?;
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
        if let Some(h) = self.major { major_ok(h,self.streams.len())?; out.extend(h); }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wavpack_limits_apply_in_both_directions() {
        let mut fields = [0;24];
        fields[..2].copy_from_slice(&0x410u16.to_le_bytes());
        fields[12..16].copy_from_slice(&131072u32.to_le_bytes());
        let payload = vec![0; (1<<20)-36];
        let mut block = WavPack{fields,metadata:vec![(10,&payload)]};
        let data = block.write().unwrap();
        assert_eq!(data.len(),1<<20);
        assert_eq!(WavPack::read(&data).unwrap(),block);
        let mut changed = data.clone();
        changed[20]+=1;
        assert!(WavPack::read(&changed).is_err());
        block.fields[12]+=1;
        assert!(block.write().is_err());
        block.fields = fields;
        block.metadata.push((0,&[]));
        assert!(block.write().is_err());
        let mut large = data;
        large.extend([0,0]);
        large[4..8].copy_from_slice(&((1u32<<20)-6).to_le_bytes());
        assert!(WavPack::read(&large).is_err());
        for id in [47,64] {
            block.metadata = vec![(id,&[1,2])];
            assert!(block.write().is_err());
        }
        block.metadata = vec![(33,b"abc")];
        let mut record = block.write().unwrap();
        assert_eq!(&record[32..], &[97,2,97,98,99,0]);
        for (i,v) in [(0,0),(8,1),(24,8),(27,16),(32,47),(33,0)] {
            record[i]=v;
            assert!(WavPack::read(&record).is_err());
            record = block.write().unwrap();
        }
    }

    #[test]
    fn mlp_major_directory_must_agree() {
        let mut major = [0;28];
        major[..4].copy_from_slice(&[248,114,111,187]);
        major[8..10].copy_from_slice(&[183,82]);
        major[16]=0x11;
        let unit = Unit{timing:5,major:Some(&major),streams:vec![(0,None,&[4,5])]};
        let mut b = unit.write().unwrap();
        assert_eq!(Unit::read(&b,1).unwrap(),unit);
        for i in [2,4,12,13,20,32,33] {
            b[i]^=16;
            assert!(Unit::read(&b,1).is_err());
            b[i]^=16;
        }
    }
}
