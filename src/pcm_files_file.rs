//! Interleaved linear PCM. Only chunk headers, descriptions and text are
//! read eagerly. Even for RF64 the sound itself stays in the input file.
use crate::input::{Input,Source};
use crate::movie::{Sample,Samples};
use crate::mux::{compose::full,new_entries,foreign::{self,Facts,Foreign,ForeignTrack,Played}};
use crate::pcm_files::{self,Format,Kind};
use crate::{corrupt,unsupported,PErr,R};
use std::ops::Range;

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",&format!("PCM: {s}")) }
fn limit(s:&str) -> PErr { unsupported("unsupported_format",s) }

fn detect(h:&[u8]) -> Option<&'static str> {
    match h.get(..4)? {
        b"FORM"=>match h.get(8..12)? { b"AIFF"=>Some("aiff"),b"AIFC"=>Some("aifc"),_=>None },
        b"caff"=>Some("caf"),b".snd"=>Some("au"),b"RF64"=>Some("rf64"),b"BW64"=>Some("bw64"),
        _=>None,
    }
}

pub fn is_pcm_files<S:Source+?Sized>(source:&S) -> R<bool> { Ok(detect(&source.bytes(0,16)?).is_some()) }

fn field<const N:usize>(b:&[u8],at:usize) -> R<[u8;N]> {
    b.get(at..).and_then(|p| p.first_chunk()).copied().ok_or_else(|| bad("truncated chunk field"))
}

#[derive(Default)]
struct Info {
    title:Option<String>,
    language:Option<String>,
    skipped:usize,
    /// The law of ITU-T G.711 by which the samples are coded.
    law:Option<&'static [u8;4]>,
}

fn law(code:&[u8]) -> Option<&'static [u8;4]> {
    match code {
        b"ulaw"|b"ULAW"=>Some(b"ulaw"),
        b"alaw"|b"ALAW"=>Some(b"alaw"),
        _=>None,
    }
}

impl Info {
    fn text(&mut self,k:&[u8],v:&[u8]) {
        if let Ok(value) = std::str::from_utf8(v) {
            let text = value.trim_end_matches('\0').to_string();
            if (k.eq_ignore_ascii_case(b"title") || k==b"INAM") && self.title.is_none() {
                self.title = Some(text);
                return;
            }
            if (k.eq_ignore_ascii_case(b"language") || k==b"ILNG") && self.language.is_none() {
                self.language = Some(text);
                return;
            }
        }
        self.skipped += 1;
    }

    fn tags(&mut self,id:&[u8],p:&[u8]) -> R<()> {
        match id {
            b"NAME"=>self.text(b"title",p),
            b"info"=>{
                let mut parts = p.get(4..).ok_or_else(|| bad("short CAF info"))?.split(|&v| v==0);
                for _ in 0..u32::from_be_bytes(field(p,0)?) {
                    let k = parts.next().ok_or_else(|| bad("short CAF key"))?;
                    self.text(k,parts.next().ok_or_else(|| bad("short CAF value"))?);
                }
            }
            b"LIST" if p.starts_with(b"INFO")=>{
                let mut at = 4;
                while at<p.len() {
                    let n = u32::from_le_bytes(field(p,at+4)?) as usize;
                    let end = (at+8).checked_add(n).ok_or_else(|| bad("INFO size overflow"))?;
                    self.text(&p[at..at+4],p.get(at+8..end).ok_or_else(|| bad("short INFO text"))?);
                    at = end+n%2;
                }
            }
            _=>self.skipped+=1,
        }
        Ok(())
    }
}

fn wave(p:&[u8],size:u64,info:&mut Info) -> R<Format> {
    if size>16 && 18+u64::from(u16::from_le_bytes(field(p,16)?))>size {
        return Err(bad("WAVE format extension exceeds fmt chunk"));
    }
    let mut tag = u16::from_le_bytes(field(p,0)?);
    let channels = u16::from_le_bytes(field(p,2)?);
    let rate = u32::from_le_bytes(field(p,4)?);
    let bytes = u32::from_le_bytes(field(p,8)?);
    let align = u16::from_le_bytes(field(p,12)?);
    let bits = u16::from_le_bytes(field(p,14)?);
    if tag==0xfffe {
        if u16::from_le_bytes(field(p,16)?)<22 || u16::from_le_bytes(field(p,18)?)>bits ||
            p.get(26..40)!=Some(&[0,0,0,0,0x10,0,0x80,0,0,0xaa,0,0x38,0x9b,0x71]) {
            return Err(bad("invalid WAVEFORMATEXTENSIBLE"));
        }
        if u32::from_le_bytes(field(p,20)?)!=0 { info.skipped+=1; }
        tag = u16::from_le_bytes(field(p,24)?);
    }
    let kind = match tag {
        1 if bits==8=>Kind::Unsigned,1=>Kind::Signed,3=>Kind::Float,
        _=>return Err(limit("expected integer or floating point WAVE PCM")),
    };
    let f = Format {rate,channels,bits,kind,little:true};
    if f.align()?!=usize::from(align) || rate.checked_mul(u32::from(align))!=Some(bytes) {
        return Err(bad("wrong WAVE alignment or byte rate"));
    }
    Ok(f)
}

fn scan(file:&Input,kind:&str,h:&[u8],info:&mut Info) -> R<(Format,Range<u64>)> {
    let total = file.length();
    let be = |at| field(h,at).map(u32::from_be_bytes);
    let mut frames = None;
    let mut audio_len = 0;
    let mut table = std::collections::BTreeMap::<[u8;4],std::collections::VecDeque<u64>>::new();
    let mut version = false;
    let mut at = match kind {
        "au"=>{
            let start = u64::from(be(4)?);
            if !(24..=total).contains(&start) || (be(8)?!=u32::MAX && u64::from(be(8)?)!=total-start) {
                return Err(bad("AU data offset or length mismatch"));
            }
            if start-24<=1<<20 {
                let notes = file.bytes(24,(start-24) as usize)?;
                for line in notes.split(|&b| b==10 || b==0).filter(|s| !s.is_empty()) {
                    if let Some(i) = line.iter().position(|&b| b==b'=') { info.text(&line[..i],&line[i+1..]); }
                    else { info.skipped+=1; }
                }
            } else { info.skipped+=1; }
            let (kind,bits) = match be(12)? {
                n @ (1|27)=>{
                    info.law = Some(if n==1 { b"ulaw" } else { b"alaw" });
                    (Kind::Signed,8)
                }
                n @ 2..=5=>(Kind::Signed,(n as u16-1)*8),6=>(Kind::Float,32),7=>(Kind::Float,64),
                _=>return Err(limit("AU encoding is neither PCM nor one of the laws of G.711")),
            };
            let channels = be(20)?.try_into().map_err(|_| bad("invalid AU channel count"))?;
            return Ok((Format {channels,rate:be(16)?,bits,kind,little:false},start..total));
        }
        "aiff"|"aifc"=>{
            if u64::from(be(4)?)+8!=total { return Err(bad("wrong FORM size")); }
            12
        }
        "caf"=>{
            if be(4)?!=65536 || h.get(8..12)!=Some(b"desc") { return Err(bad("invalid CAF version or first chunk")); }
            8
        }
        _=>{
            // EBU Tech 3306 and BS.2088 use ds64 only for sentinel sizes.
            let riff = u32::from_le_bytes(field(h,4)?);
            let size = if riff==u32::MAX { u64::from_le_bytes(field(h,20)?) } else { u64::from(riff) };
            if h.get(8..16)!=Some(b"WAVEds64") || size!=total-8 { return Err(bad("missing or inconsistent ds64")); }
            let len = u64::from(u32::from_le_bytes(field(h,16)?));
            audio_len = u64::from_le_bytes(field(h,28)?);
            let n = u64::from_le_bytes(field(h,36)?);
            if n!=0 && kind=="rf64" { frames = Some(n); }
            let count = u32::from_le_bytes(field(h,44)?);
            if count>1<<20 { return Err(limit("ds64 exceeds one million size entries")); }
            if len!=28+12*u64::from(count) || 20+len>total { return Err(bad("invalid ds64 table")); }
            for i in 0..count {
                let row = file.bytes(48+12*u64::from(i),12)?;
                table.entry(field(&row,0)?).or_default().push_back(u64::from_le_bytes(field(&row,4)?));
            }
            20+len
        }
    };
    let caf = kind=="caf";
    let iff = matches!(kind,"aiff"|"aifc");
    let mut format = None;
    let mut data = None;
    while at<total {
        let h = file.bytes(at,if caf {12} else {8})?;
        let id = field::<4>(&h,0)?;
        at += if caf {12} else {8};
        let n = if caf {
            match u64::from_be_bytes(field(&h,4)?) {
                u64::MAX if &id==b"data"=>total-at,
                n=>n,
            }
        } else if iff { u64::from(u32::from_be_bytes(field(&h,4)?)) }
        else {
            match u32::from_le_bytes(field(&h,4)?) {
                u32::MAX if &id==b"data"=>audio_len,
                u32::MAX=>table.get_mut(&id).and_then(|q| q.pop_front()).ok_or_else(|| bad("missing ds64 size"))?,
                n=>u64::from(n),
            }
        };
        if n>total-at { return Err(bad(&format!("chunk at {at} exceeds file"))); }
        let end = at+n;
        let prefix = |k:u64| file.bytes(at,n.min(k) as usize);
        let description = match &id {
            b"FVER" if kind=="aifc"=>{
                if version || n!=4 || prefix(4)?!=0xa2805140u32.to_be_bytes() { return Err(bad("invalid AIFC version")); }
                version = true;
                None
            }
            b"COMM" if iff=>{
                let mut d = prefix(280)?;
                info.law = d.get(18..22).filter(|_| kind=="aifc").and_then(law);
                if info.law.is_some() {
                    // The number of bits is that of the decoded samples. Each has a byte.
                    d[18..22].copy_from_slice(b"NONE");
                    d[6..8].copy_from_slice(&[0,8]);
                }
                let (f,count) = pcm_files::common(&d,kind=="aifc")?;
                frames = Some(count as u64);
                Some(f)
            }
            b"desc" if caf && n!=32=>return Err(bad("wrong CAF description size")),
            b"desc" if caf=>{
                let mut d = prefix(32)?;
                info.law = law(&d[8..12]);
                if info.law.is_some() {
                    d[8..16].copy_from_slice(b"lpcm\0\0\0\0");
                    d[28..32].copy_from_slice(&[0,0,0,8]);
                }
                Some(pcm_files::description(&d)?)
            }
            b"fmt " if !caf && !iff=>Some(wave(&prefix(40)?,n,info)?),
            b"SSND" if iff=>{
                let h = prefix(8)?;
                let offset = u64::from(u32::from_be_bytes(field(&h,0)?));
                if n<8+offset || data.replace(at+8+offset..end).is_some() { return Err(bad("invalid or repeated SSND")); }
                None
            }
            b"data" if !iff=>{
                if (caf && n<4) || data.replace(at+if caf {4} else {0}..end).is_some() {
                    return Err(bad("invalid or repeated data chunk"));
                }
                None
            }
            b"fact" if !iff && !caf=>{
                let count = u32::from_le_bytes(field(&prefix(4)?,0)?);
                if count!=u32::MAX { frames = Some(count.into()); }
                None
            }
            b"NAME"|b"info"|b"LIST" if n<=1<<20=>{ info.tags(&id,&prefix(n)?)?; None }
            b"free"|b"JUNK"|b"PAD "=>None,
            _=>{ info.skipped+=1; None }
        };
        if let Some(f) = description {
            if format.replace(f).is_some() { return Err(bad("duplicate audio description")); }
        }
        at = end+if caf {0} else {n%2};
        if at>total { return Err(bad("missing chunk padding")); }
    }
    if kind=="aifc" && !version { return Err(bad("missing AIFC version")); }
    let f = format.ok_or_else(|| bad("missing PCM description"))?;
    let range = data.ok_or_else(|| bad("missing sound data"))?;
    if let Some(n) = frames {
        if n.checked_mul(f.align()? as u64)!=Some(range.end-range.start) { return Err(bad("frame count mismatch")); }
    }
    Ok((f,range))
}

pub fn read(input:Input) -> R<(Input,Foreign)> {
    let h = input.bytes(0,48)?;
    let format = detect(&h).ok_or_else(|| bad("unknown file signature"))?;
    let mut info = Info::default();
    let (f,range) = scan(&input,format,&h,&mut info)?;
    let stride = f.align()? as u32;
    let bytes = range.end-range.start;
    if bytes==0 || !bytes.is_multiple_of(stride.into()) { return Err(bad("missing or incomplete PCM frame")); }
    let frames = bytes/u64::from(stride);
    let count = u32::try_from(frames).map_err(|_| limit("PCM extent exceeds movie table capacity"))?;
    let mut samples = Samples::default();
    samples.push(count,&Sample {time:0,offset:0,duration:1,size:stride,shift:0,sync:true,depends:0,entry:0});
    let entry = if let Some(law) = info.law { new_entries::sound(law,&[],f.rate,f.channels,16)? }
        else if f.kind==Kind::Unsigned { new_entries::sound(b"raw ",&[],f.rate,f.channels,8)? }
        else {
            let config = full(b"pcmC",&[u8::from(f.little),f.bits as u8])?;
            new_entries::sound(if f.kind==Kind::Float {b"fpcm"} else {b"ipcm"},&config,f.rate,f.channels,f.bits)?
        };
    let language = crate::matroska::language_code(info.language.as_deref().unwrap_or("und"));
    let t = ForeignTrack {handler:*b"soun",entry,timescale:f.rate,
        played:vec![Played {start:0,media:0,length:samples.length()}],samples,
        size:(0.,0.),matrix:[1.,0.,0.,1.,0.,0.],language,language_tag:info.language,
        name:info.title.clone().unwrap_or_default(),is_enabled:true,groups:vec![]};
    let (movie,_) = foreign::movie(input.part(range),vec![t],Facts {title:info.title,..Facts::default()})?;
    let mut left_out = vec![];
    if info.skipped>0 { left_out.push(format!("{} other metadata fields or chunks",info.skipped)); }
    Ok((movie,Foreign {format,size:input.length(),unrecognized:0,left_out}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_frame() -> Vec<u8> {
        let mut b = b"RF64\xff\xff\xff\xffWAVEds64".to_vec();
        b.extend(28u32.to_le_bytes());
        b.extend(74u64.to_le_bytes());
        b.extend(2u64.to_le_bytes());
        b.extend(1u64.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(b"fmt \x10\0\0\0\x01\0\x01\0");
        b.extend(48000u32.to_le_bytes());
        b.extend(96000u32.to_le_bytes());
        b.extend(b"\x02\0\x10\0data\xff\xff\xff\xff\0\0");
        b
    }

    #[test]
    fn explicit_wave_sizes_take_precedence() {
        for signature in [b"RF64",b"BW64"] {
            let mut b = one_frame();
            b[..4].copy_from_slice(signature);
            assert!(read(Input::from(b.clone())).is_ok());
            for at in [20,28,48,56,58,60,64,68,70,76] {
                let mut broken = b.clone();
                broken[at] ^= 1;
                assert!(read(Input::from(broken)).is_err(),"offset {at}");
            }
            let mut inconsistent = b.clone();
            inconsistent[68] = 1;
            inconsistent[64..68].copy_from_slice(&48000u32.to_le_bytes());
            assert!(read(Input::from(inconsistent)).is_err());
            if signature==b"RF64" {
                let mut wrong_count = b.clone();
                wrong_count[36] = 2;
                assert!(read(Input::from(wrong_count)).is_err());
            }
            b[28..36].fill(0);
            b[76..80].copy_from_slice(&2u32.to_le_bytes());
            assert!(read(Input::from(b.clone())).is_ok());
            b[20..28].fill(0);
            b[4..8].copy_from_slice(&74u32.to_le_bytes());
            assert!(read(Input::from(b)).is_ok());
        }
    }

    #[test]
    fn extension_must_fit_in_fmt() {
        let mut b = one_frame();
        b.splice(72..72,[1,0]);
        b[20] += 2;
        b[52] += 2;
        assert!(read(Input::from(b.clone())).is_err());
        b[72] = 0;
        assert!(read(Input::from(b)).is_ok());
    }
}
