//! RIFF WAVE, Core Audio Format and headerless VOX. Header counts
//! constrain existing bytes. Never allocate audio from a duration alone.
use super::{bad,no,R,Codec::*,Adpcm};

fn short(b:&[u8]) -> usize { u16::from_le_bytes([b[0],b[1]]) as usize }
fn le(b:&[u8]) -> usize { u32::from_le_bytes(b[..4].try_into().unwrap()) as usize }
fn be(b:&[u8]) -> usize { u32::from_be_bytes(b[..4].try_into().unwrap()) as usize }
fn long(b:&[u8]) -> R<usize> {
    let v = i64::from_be_bytes(b[..8].try_into().unwrap());
    v.try_into().map_err(|_| bad("invalid CAF count"))
}

pub struct AudioFile<'a> {
    rate:u32,stream:Adpcm,data:&'a [u8],pole:Option<u16>,size:usize,skip:usize,frames:usize,total:usize,
}

impl<'a> AudioFile<'a> {
    /// Parse a complete WAVE or CAF file. Use packets() for long inputs.
    pub fn read(src:&'a [u8]) -> R<Self> {
        if src.starts_with(b"caff") { Self::caf(src) } else { Self::wave(src) }
    }

    pub fn vox(src:&'a [u8],rate:u32,channels:usize) -> R<Self> {
        Self::raw(Adpcm::new(Oki,channels)?,rate,src,8192)
    }

    fn raw(stream:Adpcm,rate:u32,data:&'a [u8],size:usize) -> R<Self> {
        if data.is_empty() || rate==0 { return Err(bad("empty audio or zero sample rate")); }
        let full = stream.block_frames(size)?;
        let tail = data.len()%size;
        let last = if tail==0 { 0 } else { stream.block_frames(tail)? };
        let total = (data.len()/size).checked_mul(full).and_then(|n| n.checked_add(last))
            .ok_or_else(|| bad("audio duration exceeds address space"))?;
        Ok(Self { rate,stream,data,pole:None,size,skip:0,frames:total,total })
    }

    pub fn rate(&self) -> u32 { self.rate }
    /// The WAVE high frequency emphasis value, when present. The decoded
    /// samples precede any playback equalization.
    pub fn oki_pole(&self) -> Option<u16> { self.pole }
    pub fn channels(&self) -> usize { self.stream.channels() }
    pub fn frames(&self) -> usize { self.frames }
    pub fn padded_frames(&self) -> usize { self.total }
    pub fn block_bytes(&self) -> usize { self.size }
    pub fn config(&self) -> &Adpcm { &self.stream }
    pub fn payload(&self) -> &'a [u8] { self.data }

    /// Yield interleaved PCM in the i16 domain, honoring fact or pakt.
    /// Pass true to retain all priming and padding frames.
    pub fn packets(&self,padded:bool) -> Packets<'a> {
        let size = if matches!(self.stream.codec(),Yamaha|Oki) { self.size*(8192/self.size).max(1) } else { self.size };
        Packets { stream:self.stream.clone(),rest:self.data,size,skip:if padded { 0 } else { self.skip },
            remain:if padded { self.total } else { self.frames } }
    }

    pub fn decode(&self,padded:bool) -> R<Vec<i16>> {
        let frames = if padded { self.total } else { self.frames };
        if frames>(1<<26)/self.channels() { return Err(no("use packets for PCM above 128 MiB")); }
        let mut pcm = Vec::new();
        for block in self.packets(padded) { pcm.extend(block?); }
        if pcm.len()!=frames*self.channels() { return Err(bad("short ADPCM payload")); }
        Ok(pcm)
    }

    fn wave(src:&'a [u8]) -> R<Self> {
        if src.len()<12 || &src[..4]!=b"RIFF" || &src[8..12]!=b"WAVE" { return Err(bad("expected RIFF WAVE or caff")); }
        let size = le(&src[4..]);
        let mut rest = if size==u32::MAX as usize { &src[12..] }
            else { src[8..].get(4..size).ok_or_else(|| bad("invalid RIFF size"))? };
        let (mut format,mut fact,mut payload) = (None,None,None);
        while !rest.is_empty() {
            if rest.len()<8 { return Err(bad("short WAVE chunk header")); }
            let tag = &rest[..4];
            let mut n = le(&rest[4..]);
            rest = &rest[8..];
            if tag==b"data" && size==u32::MAX as usize && n==size { n = rest.len(); }
            let p = rest.get(..n).ok_or_else(|| bad("truncated WAVE chunk"))?;
            let duplicate = match tag {
                b"fmt " => format.replace(p).is_some(),
                b"fact" if n>=4 => fact.replace(le(p)).is_some(),
                b"fact" => return Err(bad("short WAVE fact")),
                b"data" => payload.replace(p).is_some(),
                _ => false,
            };
            if duplicate { return Err(bad("duplicate WAVE format, duration or payload")); }
            rest = if n==rest.len() { &[] } else { &rest[n+n%2..] };
        }
        let fmt = format.filter(|p| p.len()>=16 && p.len()!=17).ok_or_else(|| bad("missing or short WAVE format"))?;
        let data = payload.ok_or_else(|| bad("missing WAVE data"))?;
        let codec = match short(fmt) {
            2=>Microsoft,16|0x0203=>Oki,17=>Ima,32=>Yamaha,_=>return Err(no("unknown WAVE ADPCM codec")),
        };
        let channels = short(&fmt[2..]);
        let rate = le(&fmt[4..]) as u32;
        let align = short(&fmt[12..]);
        if align==0 { return Err(bad("zero WAVE block alignment")); }
        let bits = u8::try_from(short(&fmt[14..])).map_err(|_| bad("invalid ADPCM depth"))?;
        let mut stream = Adpcm::new(codec,channels)?.with_bits(bits)?;
        let extra = if fmt.len()==16 { &[][..] } else {
            fmt.get(18..18+short(&fmt[16..])).ok_or_else(|| bad("short WAVE format extension"))?
        };
        if matches!(codec,Microsoft|Ima) {
            if codec==Ima && !align.is_multiple_of(4*channels) { return Err(bad("invalid DVI word alignment")); }
            let frames = stream.block_frames(align)?;
            if !extra.is_empty() && (extra.len()<2 || short(extra)!=frames) {
                return Err(bad("samples per block do not match WAVE alignment"));
            }
        }
        if codec==Microsoft {
            if extra.len()<4 { return Err(bad("missing WAVE predictor table")); }
            let count = short(&extra[2..]);
            if count>256 || extra.len()!=4+4*count { return Err(bad("invalid MS coefficient count")); }
            let pairs:Vec<_> = extra[4..].chunks_exact(4).map(|p|
                (i16::from_le_bytes([p[0],p[1]]),i16::from_le_bytes([p[2],p[3]]))).collect();
            stream = stream.with_coefficients(&pairs)?;
        }
        let mut file = Self::raw(stream,rate,data,align)?;
        if short(fmt)==0x0203 {
            if channels!=1 || align!=1 || !matches!(rate,6000|8000) || !extra.is_empty() {
                return Err(bad("invalid Dialogic WAVE header"));
            }
        } else if codec==Oki && !extra.is_empty() {
            if extra.len()!=2 { return Err(bad("expected one OKI emphasis word")); }
            file.pole = Some(short(extra) as u16);
        }
        if let Some(n) = fact.filter(|&n| n!=0 && n!=u32::MAX as usize) {
            if n>file.total { return Err(bad("WAVE fact exceeds coded duration")); }
            file.frames = n;
        }
        Ok(file)
    }

    fn caf(src:&'a [u8]) -> R<Self> {
        let mut rest = src.strip_prefix(b"caff\0\x01\0\0").ok_or_else(|| bad("invalid CAF version or flags"))?;
        let (mut desc,mut data,mut table) = (None,None,None);
        while !rest.is_empty() {
            if rest.len()<12 { return Err(bad("short CAF chunk header")); }
            let tag = &rest[..4];
            if desc.is_none() && tag!=b"desc" { return Err(bad("CAF description must be first")); }
            let n = if tag==b"data" && rest[4..12]==[255;8] { rest.len()-12 } else { long(&rest[4..])? };
            let (chunk,tail) = rest[12..].split_at_checked(n).ok_or_else(|| bad("truncated CAF chunk"))?;
            rest = tail;
            let duplicate = match tag {
                b"desc" => desc.replace(chunk).is_some(),
                b"data" => data.replace(chunk.get(4..).ok_or_else(|| bad("missing CAF edit count"))?).is_some(),
                b"pakt" => table.replace(chunk).is_some(),
                _=>false,
            };
            if duplicate { return Err(bad("duplicate CAF chunk")); }
        }
        let p = desc.filter(|b| b.len()==32).ok_or_else(|| bad("missing or invalid CAF description"))?;
        let rate = f64::from_be_bytes(p[..8].try_into().unwrap());
        if rate<1. || rate!=f64::from(rate as u32) { return Err(bad("expected a positive integral CAF rate")); }
        if &p[8..12]!=b"ima4" { return Err(no("expected CAF ima4")); }
        let ch = be(&p[24..]);
        let stream = Adpcm::new(QuickTime,ch)?;
        if be(&p[12..])!=0 || be(&p[16..])!=34*ch || be(&p[20..])!=64 || !matches!(be(&p[28..]),0|4) {
            return Err(bad("invalid CAF ima4 packet layout"));
        }
        let data = data.ok_or_else(|| bad("missing CAF audio data"))?;
        let mut f = Self::raw(stream,rate as u32,data,34*ch)?;
        if let Some(t) = table {
            if t.len()!=24 { return Err(bad("invalid constant rate CAF packet table")); }
            let packets = long(t)?;
            if packets!=0 && packets!=data.len()/f.size { return Err(bad("incorrect CAF packet count")); }
            let valid = long(&t[8..])?;
            let skip = be(&t[16..]);
            let tail = be(&t[20..]);
            if skip>f.total || tail>f.total-skip || valid!=f.total-skip-tail {
                return Err(bad("CAF trim does not match payload"));
            }
            f.frames = valid;
            f.skip = skip;
        }
        Ok(f)
    }
}

pub struct Packets<'a> {
    stream:Adpcm,rest:&'a [u8],size:usize,skip:usize,remain:usize,
}

impl Iterator for Packets<'_> {
    type Item = R<Vec<i16>>;
    fn next(&mut self) -> Option<Self::Item> {
        while !self.rest.is_empty() && self.remain>0 {
            let (p,rest) = self.rest.split_at(self.size.min(self.rest.len()));
            self.rest = rest;
            let mut samples = match self.stream.decode(p) {
                Ok(v)=>v,Err(e)=>{ self.rest = &[]; return Some(Err(e)); },
            };
            let ch = self.stream.channels();
            let skip = self.skip.min(samples.len()/ch);
            self.skip-=skip;
            let used = (samples.len()/ch-skip).min(self.remain);
            if used==0 { continue; }
            self.remain-=used;
            samples.truncate((skip+used)*ch);
            samples.drain(..skip*ch);
            if self.stream.codec()==Oki { for x in &mut samples { *x*=16; } }
            return Some(Ok(samples));
        }
        None
    }
}

fn riff(out:&mut Vec<u8>,tag:&[u8;4],p:&[u8]) {
    out.extend(tag);
    out.extend((p.len() as u32).to_le_bytes());
    out.extend(p);
    if p.len()%2!=0 { out.push(0); }
}

fn caf(out:&mut Vec<u8>,tag:&[u8;4],p:&[u8]) {
    out.extend(tag);
    out.extend((p.len() as u64).to_be_bytes());
    out.extend(p);
}

impl Adpcm {
    // Repeat the final frame only to complete the last coding unit.
    // The container records the exact original number of samples.
    fn coded(&self,pcm:&[i16],size:usize) -> R<(usize,Vec<u8>)> {
        let ch = self.channels();
        if pcm.is_empty() || !pcm.len().is_multiple_of(ch) || pcm.len()>1<<26 {
            return Err(bad("invalid file sample count or PCM exceeds 128 MiB"));
        }
        let per = self.block_frames(size)?*ch;
        let mut stream = Self::new(self.codec(),ch)?.with_bits(self.bits())?;
        if self.codec()==Microsoft {
            stream = stream.with_coefficients(self.coefficients())?;
            stream.predictors(self.selection())?;
        }
        let mut data = Vec::new();
        let group = if matches!(self.codec(),Oki|Yamaha) { per*(16384/per).max(1) } else { per };
        for p in pcm.chunks(group) {
            let mut v = p.to_vec();
            if !v.len().is_multiple_of(per) {
                for i in p.len()..p.len().next_multiple_of(per) { v.push(p[p.len()-ch+i%ch]); }
            }
            if self.codec()==Oki { for x in &mut v { *x>>=4; } }
            data.extend(stream.encode(&v)?);
        }
        Ok((pcm.len()/ch,data))
    }

    /// Write a standard WAVE file. For Yamaha and OKI use byte alignment
    /// 1. The raw block API is independent of the WAVE sample rates.
    pub fn write_wave(&self,pcm:&[i16],rate:u32,align:usize) -> R<Vec<u8>> {
        self.wave(pcm,rate,align,false)
    }

    pub fn write_dialogic(&self,pcm:&[i16],rate:u32) -> R<Vec<u8>> {
        if self.codec()!=Oki || self.channels()!=1 || !matches!(rate,6000|8000) {
            return Err(bad("Dialogic WAVE requires mono OKI at 6000 or 8000 Hz"));
        }
        self.wave(pcm,rate,1,true)
    }

    fn wave(&self,pcm:&[i16],rate:u32,align:usize,dialogic:bool) -> R<Vec<u8>> {
        let tag:u16 = match self.codec() {
            Microsoft=>2,Ima=>17,
            Yamaha if align==1 && matches!(rate,5125|7350|9600|11025|22050|44100)=>32,
            Oki if dialogic=>0x0203,
            Oki if align==1 && matches!(rate,8000|11025|22050|44100)=>16,
            Oki|Yamaha=>return Err(bad("invalid WAVE rate or alignment for OKI or Yamaha")),
            _=>return Err(no("expected a WAVE ADPCM codec")),
        };
        if rate==0 || !(1..=65535).contains(&align) { return Err(bad("invalid WAVE rate or alignment")); }
        let ch = self.channels();
        if self.codec()==Ima && !align.is_multiple_of(ch*4) { return Err(bad("IMA WAVE block alignment")); }
        let per = self.block_frames(align)?;
        let avg = u32::try_from((u64::from(rate)*align as u64).div_ceil(per as u64)).map_err(|_| bad("WAVE byte rate overflow"))?;
        let continuous = matches!(self.codec(),Oki|Yamaha);
        let mut extra = Vec::new();
        if tag==16 { extra.extend(0u16.to_le_bytes()); }
        if !continuous {
            extra.extend(u16::try_from(per).map_err(|_| no("too many frames per WAVE block"))?.to_le_bytes());
        }
        if self.codec()==Microsoft {
            extra.extend((self.coefficients().len() as u16).to_le_bytes());
            for &(a,b) in self.coefficients() {
                extra.extend(a.to_le_bytes());
                extra.extend(b.to_le_bytes());
            }
        }
        let mut fmt = tag.to_le_bytes().to_vec();
        fmt.extend((ch as u16).to_le_bytes());
        fmt.extend(rate.to_le_bytes());
        fmt.extend(avg.to_le_bytes());
        for v in [align as u16,self.bits() as u16,extra.len() as u16] { fmt.extend(v.to_le_bytes()); }
        fmt.extend(extra);
        let (count,data) = self.coded(pcm,align)?;
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        riff(&mut out,b"fmt ",&fmt);
        riff(&mut out,b"fact",&(count as u32).to_le_bytes());
        riff(&mut out,b"data",&data);
        let n = (out.len()-8) as u32;
        out[4..8].copy_from_slice(&n.to_le_bytes());
        Ok(out)
    }

    pub fn write_caf(&self,pcm:&[i16],rate:u32) -> R<Vec<u8>> {
        if rate==0 || self.codec()!=QuickTime { return Err(bad("expected ima4 and a positive sample rate")); }
        let bytes = 34*self.channels();
        let (count,data) = self.coded(pcm,bytes)?;
        let mut out = b"caff\0\x01\0\0".to_vec();
        let mut desc = f64::from(rate).to_be_bytes().to_vec();
        desc.extend(b"ima4");
        for v in [0,bytes,64,self.channels(),0] { desc.extend((v as u32).to_be_bytes()); }
        caf(&mut out,b"desc",&desc);
        let mut table = ((data.len()/bytes) as u64).to_be_bytes().to_vec();
        table.extend((count as u64).to_be_bytes());
        table.extend([0;4]);
        table.extend(((64-count%64) as u32%64).to_be_bytes());
        caf(&mut out,b"pakt",&table);
        let mut payload = vec![0;4];
        payload.extend(data);
        caf(&mut out,b"data",&payload);
        Ok(out)
    }
}

impl Adpcm {
    /// Headerless signed 12-bit Dialogic stream, from full-scale signed
    /// 16-bit interleaved samples. Mono needs an even number of samples.
    pub fn write_vox(&self,pcm:&[i16]) -> R<Vec<u8>> {
        if self.codec()!=Oki || !pcm.len().is_multiple_of(2) { return Err(bad("VOX needs whole OKI bytes")); }
        Ok(self.coded(pcm,1)?.1)
    }
}
