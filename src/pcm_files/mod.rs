use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (part,rest) = self.0.split_at_checked(n).ok_or_else(|| bad("truncated field or chunk payload"))?;
        self.0 = rest;
        Ok(part)
    }

    fn word<const N:usize>(&mut self) -> R<[u8;N]> {
        self.take(N)?.try_into().map_err(|_| bad("invalid field length"))
    }

    fn be16(&mut self) -> R<u16> { Ok(u16::from_be_bytes(self.word()?)) }
    fn be32(&mut self) -> R<u32> { Ok(u32::from_be_bytes(self.word()?)) }
    fn be64(&mut self) -> R<u64> { Ok(u64::from_be_bytes(self.word()?)) }
    fn le16(&mut self) -> R<u16> { Ok(u16::from_le_bytes(self.word()?)) }
    fn le32(&mut self) -> R<u32> { Ok(u32::from_le_bytes(self.word()?)) }
    fn le64(&mut self) -> R<u64> { Ok(u64::from_le_bytes(self.word()?)) }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Container { Aiff, Aifc, Caf, Rf64, Bw64, Au, Wave64 }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind { Signed, Unsigned, Float }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Format {
    pub rate:u32,
    pub channels:u16,
    /// Significant bits. Integer samples occupy the smallest whole number
    /// of bytes, with zero padding at the least significant end.
    pub bits:u16,
    pub kind:Kind,
    pub little:bool,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Audio<'a> {
    pub format:Format,
    pub data:&'a [u8],
}

impl Format {
    fn align(self) -> R<usize> {
        if self.rate==0 || self.channels==0 { return Err(bad("zero sample rate or channels")); }
        if !(1..=64).contains(&self.bits) ||
            (self.kind==Kind::Float && !matches!(self.bits,32|64)) {
            return Err(limit("expected integer PCM through 64 bits or binary32/64"));
        }
        Ok(usize::from(self.channels)*usize::from(self.bits.div_ceil(8)))
    }
}

impl Audio<'_> {
    fn frames(self) -> R<usize> {
        let n = self.format.align()?;
        if !self.data.len().is_multiple_of(n) { return Err(bad("incomplete PCM frame")); }
        let unused = (8-self.format.bits%8)%8;
        if unused!=0 {
            let width = usize::from(self.format.bits.div_ceil(8));
            let low = if self.format.little { 0 } else { width-1 };
            let mask = (1u8<<unused)-1;
            if self.data.chunks_exact(width).any(|sample| sample[low]&mask!=0) {
                return Err(bad("PCM sample has nonzero low padding bits"));
            }
        }
        Ok(self.data.len()/n)
    }

    /// Preserve all integer and floating-point bits. Change integer bias
    /// by toggling the most significant bit of each sample.
    pub fn convert(self,kind:Kind,little:bool) -> R<Vec<u8>> {
        self.frames()?;
        let f = self.format;
        if (kind==Kind::Float)!=(f.kind==Kind::Float) { return Err(limit("cannot change integer to float by repacking")); }
        let mut data = self.data.to_vec();
        for p in data.chunks_exact_mut(usize::from(f.bits.div_ceil(8))) {
            if f.little!=little { p.reverse(); }
            if kind!=f.kind {
                let i = if little { p.len()-1 } else { 0 };
                p[i] ^= 128;
            }
        }
        Ok(data)
    }
}

fn size(n:u64) -> R<usize> { usize::try_from(n).map_err(|_| limit("chunk exceeds address space")) }
fn small(n:u32) -> R<u16> { u16::try_from(n).map_err(|_| limit("channel count or sample width too large")) }
fn length(n:usize) -> R<u32> { u32::try_from(n).map_err(|_| limit("32-bit file length exceeded")) }

fn extended(rate:u32) -> [u8;10] {
    let mut bytes = [0;10];
    let shift = rate.leading_zeros()+32;
    bytes[..2].copy_from_slice(&((16383+63-shift) as u16).to_be_bytes());
    bytes[2..].copy_from_slice(&(u64::from(rate)<<shift).to_be_bytes());
    bytes
}

fn read_aiff(mut r:Reader<'_>,compressed:bool) -> R<Audio<'_>> {
    let (mut info,mut data,mut version) = (None,None,false);
    while !r.0.is_empty() {
        let id = r.take(4)?;
        let n = r.be32()? as usize;
        let mut p = Reader(r.take(n)?);
        if n%2==1 && r.take(1)?[0]!=0 { return Err(bad("nonzero AIFF chunk pad byte")); }
        match id {
            b"FVER" if compressed=>{
                if version || n!=4 || p.be32()?!=0xa2805140 { return Err(bad("invalid AIFC version")); }
                version = true;
            }
            b"COMM"=>{
                if info.is_some() { return Err(bad("duplicate COMM")); }
                let channels = p.be16()?;
                let frames = p.be32()? as usize;
                let bits = p.be16()?;
                let exponent = p.be16()?;
                let mantissa = p.be64()?;
                if !(16383..=16414).contains(&exponent) || mantissa>>63==0 { return Err(limit("invalid AIFF rate")); }
                let shift = 16446-exponent;
                let rate = (mantissa>>shift) as u32;
                if (u64::from(rate)<<shift)!=mantissa { return Err(limit("fractional AIFF rate")); }
                let code = if compressed {
                    let code = p.take(4)?;
                    let len = p.take(1)?[0] as usize;
                    p.take(len)?;
                    code
                } else { b"NONE" };
                let (kind,little) = match code {
                    b"NONE"=>(Kind::Signed,false),b"sowt"=>(Kind::Signed,true),
                    b"fl32"|b"FL32" if bits==32=>(Kind::Float,false),
                    b"fl64"|b"FL64" if bits==64=>(Kind::Float,false),
                    _=>return Err(limit("unsupported AIFC compression or sample width")),
                };
                if kind==Kind::Signed && (bits>32 || (little && !bits.is_multiple_of(8))) {
                    return Err(limit("unsupported AIFF integer sample precision"));
                }
                info = Some((Format {channels,rate,bits,kind,little},frames));
            }
            b"SSND"=>{
                if data.is_some() { return Err(bad("duplicate SSND")); }
                let offset = p.be32()?;
                if p.be32()?!=0 { return Err(limit("blocked AIFF sound data")); }
                p.take(offset as usize)?;
                data = Some(p.0);
            }
            _=>(),
        }
    }
    if compressed && !version { return Err(bad("missing AIFC version")); }
    let (format,n) = info.ok_or_else(|| bad("missing COMM"))?;
    let data = match data {
        Some(bytes)=>bytes,None if n==0=>&[],None=>return Err(bad("missing SSND")),
    };
    let audio = Audio {format,data};
    if audio.frames()?!=n { return Err(bad("COMM frame count disagrees with SSND")); }
    Ok(audio)
}

fn read_caf(mut r:Reader<'_>) -> R<Audio<'_>> {
    if r.be32()?!=65536 || r.take(4)?!=b"desc" || r.be64()?!=32 { return Err(bad("invalid CAF version or description")); }
    let hz = f64::from_bits(r.be64()?);
    let rate = hz as u32;
    if hz!=f64::from(rate) || r.take(4)?!=b"lpcm" { return Err(limit("expected CAF integer rate and linear PCM")); }
    let flags = r.be32()?;
    if flags>3 { return Err(limit("unknown CAF PCM flags")); }
    let align = r.be32()?;
    if r.be32()?!=1 { return Err(limit("expected one PCM frame per CAF packet")); }
    let channels = small(r.be32()?)?;
    let bits = small(r.be32()?)?;
    let kind = if flags&1!=0 { Kind::Float } else { Kind::Signed };
    if kind==Kind::Signed && !matches!(bits,16|24|32) { return Err(limit("unsupported CAF integer precision")); }
    let format = Format {rate,channels,bits,kind,little:flags&2!=0};
    if format.align()?!=align as usize { return Err(bad("CAF packet size mismatch")); }
    let mut data = None;
    while !r.0.is_empty() {
        let id = r.take(4)?;
        if id==b"desc" { return Err(bad("duplicate CAF audio description")); }
        let len = r.be64()?;
        let n = if len==u64::MAX && id==b"data" { r.0.len() } else { size(len)? };
        let mut p = Reader(r.take(n)?);
        if id==b"data" {
            if data.is_some() { return Err(bad("duplicate CAF data")); }
            p.take(4)?;
            data = Some(p.0);
        }
    }
    Ok(Audio {format,data:data.ok_or_else(|| bad("missing CAF audio data"))?})
}

fn read_au(mut r:Reader<'_>) -> R<Audio<'_>> {
    let offset = r.be32()?;
    let bytes = r.be32()?;
    let (kind,bits) = match r.be32()? {
        n @ 2..=5=>(Kind::Signed,(n as u16-1)*8),
        6=>(Kind::Float,32),7=>(Kind::Float,64),
        _=>return Err(limit("unknown AU PCM encoding")),
    };
    let format = Format {rate:r.be32()?,channels:small(r.be32()?)?,kind,bits,little:false};
    r.take(offset.checked_sub(24).ok_or_else(|| bad("AU offset inside header"))? as usize)?;
    if bytes!=u32::MAX && bytes as usize!=r.0.len() { return Err(bad("AU data length mismatch")); }
    Ok(Audio {format,data:r.0})
}

// The first two bytes of the WAVEFORMATEXTENSIBLE subtype carry the tag.
// EBU Tech 3306 Annex A.2 and the WAVE extensible format specification.
const GUID_SUFFIX:[u8;14] = [0,0,0,0,16,0,128,0,0,170,0,56,155,113];

fn wave_format(mut p:Reader<'_>) -> R<Format> {
    let mut tag = p.le16()?;
    let channels = p.le16()?;
    let rate = p.le32()?;
    let bytes = p.le32()?;
    let align = p.le16()?;
    let storage = p.le16()?;
    let mut bits = storage;
    if tag==0xfffe {
        if p.le16()?!=22 || p.0.len()!=22 || !storage.is_multiple_of(8) {
            return Err(bad("invalid WAVE extensible format length or container width"));
        }
        bits = p.le16()?;
        if bits==0 || bits>storage { return Err(bad("invalid WAVE valid bits")); }
        if bits.div_ceil(8)!=storage/8 { return Err(limit("WAVE samples with extra whole padding bytes")); }
        let mask = p.le32()?;
        if mask!=0 && mask.count_ones()!=u32::from(channels) {
            return Err(bad("WAVE speaker mask disagrees with channel count"));
        }
        tag = p.le16()?;
        if p.take(14)?!=GUID_SUFFIX { return Err(limit("unknown WAVE subtype GUID")); }
    } else if !p.0.is_empty() && (p.le16()?!=0 || !p.0.is_empty()) {
        return Err(limit("unexpected extra WAVE format data"));
    }
    let kind = match tag {
        1 if bits<=8=>Kind::Unsigned,1=>Kind::Signed,3 if bits==storage=>Kind::Float,
        _=>return Err(limit("unsupported WAVE format tag or precision")),
    };
    let f = Format {rate,channels,bits,kind,little:true};
    if f.align()?!=usize::from(align) || rate.checked_mul(u32::from(align))!=Some(bytes) {
        return Err(bad("WAVE byte rate or alignment mismatch"));
    }
    Ok(f)
}

fn read_wave(mut r:Reader<'_>,rf:bool) -> R<Audio<'_>> {
    let total = r.0.len();
    let riff = r.le32()?;
    if r.take(8)?!=b"WAVEds64" { return Err(bad("missing WAVE or ds64")); }
    let n = r.le32()? as usize;
    let mut ds = Reader(r.take(n)?);
    let extended = ds.le64()?;
    let length = if riff==u32::MAX { size(extended)? } else { riff as usize };
    if length!=total-4 { return Err(bad("ds64 file length mismatch")); }
    let data_len = ds.le64()?;
    let frames = ds.le64()?;
    let entries = ds.le32()? as usize;
    if entries>ds.0.len()/12 || entries>r.0.len()/8 { return Err(bad("truncated ds64 size table")); }
    if entries>65536 { return Err(limit("too many extended chunk sizes")); }
    let mut sizes = std::collections::BTreeMap::new();
    for _ in 0..entries {
        let id = ds.word::<4>()?;
        if &id==b"data" || &id==b"ds64" { return Err(bad("invalid ds64 size table entry")); }
        if sizes.insert(id,size(ds.le64()?)?).is_some() {
            return Err(limit("ambiguous repeated ds64 size identifier"));
        }
    }
    // A placeholder can leave unused space after the valid entries.
    r.take(n%2)?;
    let (mut format,mut data,mut fact) = (None,None,None);
    while !r.0.is_empty() {
        let id = r.take(4)?;
        let len = r.le32()?;
        if id==b"ds64" { return Err(bad("duplicate ds64 chunk")); }
        let count = if len!=u32::MAX { len as usize }
            else if id==b"data" { size(data_len)? }
            else { sizes.remove(id).ok_or_else(|| bad("missing ds64 entry for large chunk"))? };
        let mut p = Reader(r.take(count)?);
        r.take(count%2)?;
        match id {
            b"fmt "=>{
                if format.is_some() { return Err(bad("duplicate fmt chunk")); }
                format = Some(wave_format(p)?);
            }
            b"fact"=>{
                if fact.is_some() { return Err(bad("duplicate WAVE fact chunk")); }
                fact = Some(p.le32()?);
            }
            b"data"=>{
                if format.is_none() { return Err(bad("WAVE data precedes fmt")); }
                if data.is_some() { return Err(bad("duplicate data chunk")); }
                data = Some(p.0);
            }
            _=>(),
        }
    }
    if !sizes.is_empty() { return Err(bad("unused ds64 chunk size")); }
    let audio = Audio {format:format.ok_or_else(|| bad("missing fmt"))?,data:data.ok_or_else(|| bad("missing data"))?};
    let actual = audio.frames()? as u64;
    if let Some(count) = fact {
        if count!=u32::MAX && u64::from(count)!=actual {
            return Err(bad("WAVE fact sample count mismatch"));
        }
    } else if audio.format.kind==Kind::Float {
        return Err(bad("missing fact for floating-point WAVE"));
    }
    if rf && fact.unwrap_or(u32::MAX)==u32::MAX && frames!=0 && frames!=actual { return Err(bad("RF64 sample count mismatch")); }
    Ok(audio)
}

pub fn read(bytes:&[u8]) -> R<(Container,Audio<'_>)> {
    let mut r = Reader(bytes);
    let (kind,a) = match r.take(4)? {
        b"FORM"=>{
            if r.be32()? as usize!=r.0.len() { return Err(bad("AIFF form length mismatch")); }
            match r.take(4)? {
                b"AIFF"=>(Container::Aiff,read_aiff(r,false)?),
                b"AIFC"=>(Container::Aifc,read_aiff(r,true)?),
                _=>return Err(limit("unknown IFF form")),
            }
        }
        b"caff"=>(Container::Caf,read_caf(r)?),
        b".snd"=>(Container::Au,read_au(r)?),
        b"RF64"=>(Container::Rf64,read_wave(r,true)?),
        b"BW64"=>(Container::Bw64,read_wave(r,false)?),
        b"riff"=>return Err(limit("Wave64 size and alignment rules unavailable")),
        _=>return Err(limit("unknown PCM file signature")),
    };
    a.frames()?;
    Ok((kind,a))
}

/// Write PCM without changing sample representation. For an unsigned source
/// use convert first if the destination requires signed data.
pub fn write(container:Container,a:Audio<'_>) -> R<Vec<u8>> {
    let frames = a.frames()?;
    let f = a.format;
    let align = f.align()?;
    let n = a.data.len();
    let float = f.kind==Kind::Float;
    let mut out = Vec::new();
    let mut pad = false;
    match container {
        Container::Wave64=>return Err(limit("Wave64 size and alignment rules unavailable")),
        Container::Aiff | Container::Aifc=>{
            let compressed = container==Container::Aifc;
            if f.channels>32767 || f.kind==Kind::Unsigned || (f.little && (float || !f.bits.is_multiple_of(8))) ||
                (!compressed && (f.little || float)) || (!float && f.bits>32) {
                return Err(limit("unsupported AIFF PCM representation"));
            }
            pad = n%2==1;
            let total = (if compressed { 64 } else { 46 })+n+usize::from(pad);
            out.extend(b"FORM");
            out.extend(length(total)?.to_be_bytes());
            if compressed {
                out.extend(b"AIFCFVER");
                out.extend(4u32.to_be_bytes());
                out.extend(0xa2805140u32.to_be_bytes());
            } else { out.extend(b"AIFF"); }
            out.extend(b"COMM");
            out.extend((if compressed { 24u32 } else { 18 }).to_be_bytes());
            out.extend(f.channels.to_be_bytes());
            out.extend(length(frames)?.to_be_bytes());
            out.extend(f.bits.to_be_bytes());
            out.extend(extended(f.rate));
            if compressed {
                let code = if float { if f.bits==32 { b"fl32" } else { b"fl64" } }
                    else if f.little { b"sowt" } else { b"NONE" };
                out.extend(code);
                out.extend([0;2]);
            }
            out.extend(b"SSND");
            out.extend(length(n+8)?.to_be_bytes());
            out.extend([0;8]);
        }
        Container::Caf=>{
            if f.kind==Kind::Unsigned || (!float && !matches!(f.bits,16|24|32)) {
                return Err(limit("CAF requires signed 16/24/32 or float samples"));
            }
            out.extend(b"caff");
            out.extend(65536u32.to_be_bytes());
            out.extend(b"desc");
            out.extend(32u64.to_be_bytes());
            out.extend(f64::from(f.rate).to_be_bytes());
            out.extend(b"lpcm");
            for v in [u32::from(float)+2*u32::from(f.little),align as u32,1,u32::from(f.channels),u32::from(f.bits)] {
                out.extend(v.to_be_bytes());
            }
            out.extend(b"data");
            out.extend((n as u64+4).to_be_bytes());
            out.extend([0;4]);
        }
        Container::Au=>{
            if f.little || f.kind==Kind::Unsigned || (!float && !matches!(f.bits,8|16|24|32)) { return Err(limit("AU requires big-endian signed PCM or float")); }
            let code = if float { if f.bits==32 { 6 } else { 7 } } else { u32::from(f.bits/8)+1 };
            out.extend(b".snd");
            for v in [32,length(n)?,code,f.rate,u32::from(f.channels),0,0] { out.extend(v.to_be_bytes()); }
        }
        Container::Rf64 | Container::Bw64=>{
            if !f.little || (f.bits<=8)!=(f.kind==Kind::Unsigned) {
                return Err(limit("WAVE requires little-endian unsigned through 8 bits, signed above 8 or float"));
            }
            let rf = container==Container::Rf64;
            pad = n%2==1;
            out.extend(if rf { b"RF64" } else { b"BW64" });
            out.extend(u32::MAX.to_le_bytes());
            out.extend(b"WAVEds64");
            out.extend(28u32.to_le_bytes());
            // RF64 uses the extended header for multichannel and high
            // precision samples. BS.2088-2 §2.6.2 discourages it for BW64.
            let extended = rf && (f.channels>2 || !f.bits.is_multiple_of(8) || (!float && f.bits>16));
            let fmt_len = if extended { 40u32 } else if float { 18 } else { 16 };
            let total = 56+u64::from(fmt_len)+n as u64+u64::from(pad)+if float { 12 } else { 0 };
            out.extend(total.to_le_bytes());
            out.extend((n as u64).to_le_bytes());
            out.extend((if rf { frames as u64 } else { 0 }).to_le_bytes());
            out.extend([0;4]);
            out.extend(b"fmt ");
            let tag = if float { 3u16 } else { 1 };
            out.extend(fmt_len.to_le_bytes());
            out.extend((if extended { 0xfffe } else { tag }).to_le_bytes());
            out.extend(f.channels.to_le_bytes());
            out.extend(f.rate.to_le_bytes());
            let bytes = f.rate.checked_mul(align as u32).ok_or_else(|| limit("WAVE byte rate overflow"))?;
            out.extend(bytes.to_le_bytes());
            out.extend(small(align as u32)?.to_le_bytes());
            if extended {
                out.extend((8*f.bits.div_ceil(8)).to_le_bytes());
                out.extend(22u16.to_le_bytes());
                out.extend(f.bits.to_le_bytes());
                out.extend(0u32.to_le_bytes()); // No speaker positions supplied.
                out.extend(tag.to_le_bytes());
                out.extend(GUID_SUFFIX);
            } else {
                out.extend(f.bits.to_le_bytes());
                if float { out.extend([0;2]); }
            }
            if float {
                out.extend(b"fact");
                out.extend(4u32.to_le_bytes());
                // RF64 stores the real count in ds64 (EBU Tech 3306 §3).
                let count = if rf { u32::MAX } else { u32::try_from(frames).unwrap_or(u32::MAX) };
                out.extend(count.to_le_bytes());
            }
            out.extend(b"data");
            out.extend(u32::MAX.to_le_bytes());
        }
    }
    out.try_reserve(n+usize::from(pad)).map_err(|_| limit("PCM output allocation failed"))?;
    out.extend(a.data);
    if pad { out.push(0); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const F:Format = Format { rate:44100,channels:1,bits:16,kind:Kind::Signed,little:false };

    #[test]
    fn wave_chunk_order_and_counts() {
        for container in [Container::Rf64,Container::Bw64] {
            let format = Format { little:true,kind:Kind::Float,bits:32,..F };
            let bytes = write(container,Audio { format,data:&[0;8] }).unwrap();
            let mut wrong = bytes.clone();
            wrong[82..86].copy_from_slice(&3u32.to_le_bytes());
            assert!(read(&wrong).is_err());
            let mut missing = bytes.clone();
            missing[74..78].copy_from_slice(b"JUNK");
            assert!(read(&missing).is_err());
            let mut short = bytes.clone();
            short[72..74].copy_from_slice(&2u16.to_le_bytes());
            assert!(read(&short).is_err());
            let mut explicit = bytes.clone();
            explicit[4..8].copy_from_slice(&94u32.to_le_bytes());
            explicit[20..44].fill(0xff);
            explicit[82..86].copy_from_slice(&2u32.to_le_bytes());
            explicit[90..94].copy_from_slice(&8u32.to_le_bytes());
            assert_eq!(read(&explicit).unwrap().1.data.len(),8);
            let mut late = bytes;
            late[48..].rotate_left(38);
            assert!(read(&late).is_err());
        }
    }

    #[test]
    fn conflicting_caf_descriptions() {
        let mut bytes = write(Container::Caf,Audio { format:F,data:&[0;4] }).unwrap();
        let mut desc = bytes[8..52].to_vec();
        desc[12..20].copy_from_slice(&48000f64.to_be_bytes());
        bytes.extend(desc);
        assert!(read(&bytes).is_err());
    }

    #[test]
    fn aifc_empty_and_padding() {
        let mut bytes = write(Container::Aifc,Audio { format:F,data:&[] }).unwrap();
        bytes.truncate(bytes.len()-16);
        let size = (bytes.len()-8) as u32;
        bytes[4..8].copy_from_slice(&size.to_be_bytes());
        assert_eq!(read(&bytes).unwrap().1.data.len(),0);
        let mut odd = write(Container::Aiff,Audio { format:Format {bits:8,..F},data:&[1] }).unwrap();
        *odd.last_mut().unwrap() = 1;
        assert!(read(&odd).is_err());
    }

    #[test]
    fn chunks() {
        for container in [Container::Aiff,Container::Aifc,Container::Caf,Container::Rf64,Container::Bw64,Container::Au] {
            for bits in [8,16,24,32,64] {
                let little = matches!(container,Container::Rf64|Container::Bw64);
                if bits==8 && container==Container::Caf || bits==64 && container==Container::Aiff { continue; }
                let kind = if bits==64 { Kind::Float } else if little && bits==8 { Kind::Unsigned } else { Kind::Signed };
                let data = vec![1;usize::from(bits/8)*3];
                let a = Audio {format:Format { bits,kind,little,..F },data:&data};
                let bytes = write(container,a).unwrap();
                assert_eq!(read(&bytes).unwrap(),(container,a));
                for n in 0..bytes.len() { assert!(read(&bytes[..n]).is_err()); }
            }
        }
    }

    #[test]
    fn left_justified() {
        // AIFF-C Sound Data, p. 12. A 12-bit 101000010111 sample is A1 70.
        let a = Audio {format:Format {bits:12,..F},data:&[0xa1,0x70]};
        assert_eq!(a.convert(Kind::Unsigned,true).unwrap(),[0x70,0x21]);
        for bits in 1u16..=64 {
            let width = usize::from(bits.div_ceil(8));
            for container in [Container::Aiff,Container::Aifc,Container::Rf64,Container::Bw64] {
                let little = matches!(container,Container::Rf64|Container::Bw64);
                if !little && bits>32 { continue; }
                let mut data = vec![0;3*width];
                data[if little {width-1} else {0}] = 128;
                let kind = if little && bits<=8 { Kind::Unsigned } else { Kind::Signed };
                let format = Format {bits,kind,little,..F};
                let a = Audio {format,data:&data};
                let mut bytes = write(container,a).unwrap();
                assert_eq!(read(&bytes).unwrap(),(container,a));
                if !bits.is_multiple_of(8) {
                    let pos = bytes.len()-data.len()-data.len()%2;
                    bytes[pos+if little {0} else {width-1}] |= 1;
                    assert!(read(&bytes).is_err());
                }
            }
        }
    }

    #[test]
    fn extensible() {
        let f = Format {bits:20,channels:6,little:true,..F};
        let a = Audio {format:f,data:&[0;18]};
        let mut raw = write(Container::Rf64,a).unwrap();
        assert_eq!(&raw[56..60],&[254,255,6,0]);
        assert_eq!(&raw[70..76],&[24,0,22,0,20,0]);
        assert_eq!(&raw[80..96],&[1,0,0,0,0,0,16,0,128,0,0,170,0,56,155,113]);
        raw[76] = 63;
        assert_eq!(read(&raw).unwrap().1,a);
        for (at,value) in [(72,21),(74,25),(74,0),(76,3),(80,2),(95,0)] {
            let mut bad = raw.clone();
            bad[at] = value;
            assert!(read(&bad).is_err());
        }
        for n in 0..raw.len() { assert!(read(&raw[..n]).is_err()); }
    }

    #[test]
    fn extended_chunk_lengths() {
        for container in [Container::Rf64,Container::Bw64] {
            let a = Audio {format:Format {little:true,..F},data:&[1,2]};
            let mut bytes = write(container,a).unwrap();
            bytes[16..20].copy_from_slice(&40u32.to_le_bytes());
            bytes[44..48].copy_from_slice(&1u32.to_le_bytes());
            bytes.splice(48..48,*b"JUNK\x03\0\0\0\0\0\0\0JUNK\xff\xff\xff\xffabc\0");
            let length = (bytes.len()-8) as u64;
            bytes[20..28].copy_from_slice(&length.to_le_bytes());
            assert_eq!(read(&bytes).unwrap(),(container,a));
            for i in [44,48,59,64] {
                let mut broken = bytes.clone();
                broken[i] ^= 128;
                assert!(read(&broken).is_err());
            }
        }
    }

    #[test]
    fn known_values() {
        assert_eq!(extended(44100),[0x40,0x0e,0xac,0x44,0,0,0,0,0,0]);
        let a = Audio {format:F,data:&[128,0,0,0,127,255]};
        assert_eq!(a.convert(Kind::Unsigned,true).unwrap(),[0,0,0,128,255,255]);
        let mut caf = write(Container::Caf,a).unwrap();
        caf[20..28].copy_from_slice(&f64::NAN.to_be_bytes());
        assert!(read(&caf).is_err());
        assert!(write(Container::Wave64,a).is_err());
        assert!(write(Container::Au,Audio { data:&[0],..a }).is_err());
    }
}
