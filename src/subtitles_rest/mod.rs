//! Timed text interchange. Timestamps are ticks at 90 kHz. Reject loss
//! of time resolution, characters or cue settings on export.
use crate::{corrupt,unsupported,PErr,R};
mod legacy;
mod stl;
#[cfg(test)]
mod tests;

#[derive(Debug,Copy,Clone,PartialEq,Eq)]
pub enum Format {
    Srt,WebVtt,Mpl2,JacoSub,Pjs,SubViewer1,SubViewer2,VPlayer,
    AqTitle(u32),RealText,MpSub,EbuStl(u32),Mcc,
}
#[derive(Debug,Copy,Clone,PartialEq,Eq)]
pub enum Encoding { Utf8,Utf8Bom,Utf16Le,Utf16Be,Latin1,Native }
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Cue {
    pub start:u64,
    pub end:u64,
    pub text:String,
    pub id:String,
    pub settings:String,
}

impl Cue {
    pub fn new(start:u64,end:u64,text:&str) -> Self {
        Self { start,end,text:text.into(),id:String::new(),settings:String::new() }
    }
    fn valid(&self) -> R<()> {
        if self.start>=self.end || self.end>90_000*360_000 || self.text.is_empty() ||
            self.text.contains(['\r','\0']) || self.text.split('\n').any(str::is_empty) ||
            [&self.id,&self.settings].iter().any(|s| s.contains(['\r','\n','\0']) || s.contains("-->")) {
            return Err(bad("invalid cue duration, text or settings"));
        }
        Ok(())
    }
}

const LIMIT:usize = 8*1024*1024;
const CLOCK:u64 = 90_000;
fn bad(s:&str) -> PErr { corrupt("invalid_subtitles",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }
fn num(s:&str) -> R<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err(bad("expected a decimal number")); }
    s.parse().map_err(|_| bad("number exceeds subtitle time range"))
}
fn ticks(n:u64,units:u32) -> R<u64> {
    if units==0 { return Err(bad("zero time base")); }
    let t = n.checked_mul(CLOCK).ok_or_else(|| bad("time overflow"))?;
    if !t.is_multiple_of(units.into()) { return Err(no("time is not exact on a 90 kHz clock")); }
    Ok(t/u64::from(units))
}
fn units(t:u64,rate:u32) -> R<u64> {
    let n = t.checked_mul(rate.into()).ok_or_else(|| bad("time conversion overflow"))?;
    if rate==0 || !n.is_multiple_of(CLOCK) { return Err(no("time is not exact in output format")); }
    Ok(n/CLOCK)
}

fn stamp(s:&str,sep:char) -> R<u64> {
    let (hms,f) = s.split_once(sep).unwrap_or((s,""));
    let mut parts = hms.rsplit(':');
    let seconds = num(parts.next().unwrap_or(""))?;
    let minutes = num(parts.next().unwrap_or("0"))?;
    let hours = num(parts.next().unwrap_or("0"))?;
    if seconds>=60 || minutes>=60 || hours>=100 || parts.next().is_some() || f.len()>3 {
        return Err(bad("invalid subtitle clock"));
    }
    let frac = if f.is_empty() {0} else {num(f)?*10u64.pow(3-f.len() as u32)};
    Ok((3600*hours+60*minutes+seconds)*CLOCK+90*frac)
}
fn time(t:u64,sep:char,digits:u32) -> R<String> {
    let scale = 10u32.pow(digits);
    let n = units(t,scale)?;
    let s = t/CLOCK;
    let mut out = format!("{:02}:{:02}:{:02}",s/3600,s/60%60,s%60);
    if digits!=0 { out.push_str(&format!("{sep}{:0width$}",n%u64::from(scale),width=digits as usize)); }
    Ok(out)
}

fn decode(bytes:&[u8],encoding:Encoding) -> R<String> {
    let text = match encoding {
        Encoding::Utf8 => std::str::from_utf8(bytes).map_err(|_| bad("invalid UTF-8"))?.to_owned(),
        Encoding::Utf8Bom if bytes.starts_with(&[239,187,191]) => crate::subtitles::decoded(bytes)?,
        Encoding::Utf16Le if bytes.starts_with(&[255,254]) => crate::subtitles::decoded(bytes)?,
        Encoding::Utf16Be if bytes.starts_with(&[254,255]) => crate::subtitles::decoded(bytes)?,
        Encoding::Latin1 => bytes.iter().copied().map(char::from).collect(),
        _=>return Err(bad("encoding or byte order mark mismatch")),
    };
    let text = text.replace("\r\n","\n");
    if text.contains(['\0','\r']) { return Err(bad("NUL or bare carriage return")); }
    Ok(text)
}

fn encode(s:&str,encoding:Encoding) -> R<Vec<u8>> {
    let mut out = vec![];
    match encoding {
        Encoding::Utf8|Encoding::Utf8Bom => {
            if encoding==Encoding::Utf8Bom { out.extend([239,187,191]); }
            out.extend(s.as_bytes());
        }
        Encoding::Utf16Le|Encoding::Utf16Be => {
            for u in std::iter::once(0xfeff).chain(s.encode_utf16()) {
                out.extend(if encoding==Encoding::Utf16Le {u.to_le_bytes()} else {u.to_be_bytes()});
            }
        }
        Encoding::Latin1 => for c in s.chars() {
            out.push(u8::try_from(c as u32).map_err(|_| no("character outside Latin-1"))?);
        },
        Encoding::Native=>return Err(no("native coding requires a binary format")),
    }
    Ok(out)
}

pub fn read(bytes:&[u8],format:Format,encoding:Encoding) -> R<Vec<Cue>> {
    if bytes.len()>LIMIT || bytes.is_empty() { return Err(bad("subtitle input size")); }
    if format==Format::Mcc { return Err(no("MacCaption transport grammar unavailable")); }
    let out = if let Format::EbuStl(fps) = format {
        if encoding!=Encoding::Native { return Err(no("STL requires its native code table")); }
        stl::read(bytes,fps)?
    } else {
        if format==Format::WebVtt && !matches!(encoding,Encoding::Utf8|Encoding::Utf8Bom) {
            return Err(no("WebVTT requires UTF-8"));
        }
        let s = decode(bytes,encoding)?;
        if s.lines().count()>200_000 { return Err(no("too many subtitle lines")); }
        if matches!(format,Format::Srt|Format::WebVtt) { blocks(&s,format==Format::WebVtt)? }
        else { legacy::read(&s,format)? }
    };
    if out.is_empty() { return Err(bad("no subtitle cues")); }
    for (i,c) in out.iter().enumerate() {
        c.valid().map_err(|e| bad(&format!("cue {}: {}",i+1,e.message)))?;
    }
    Ok(out)
}

pub fn write(cues:&[Cue],format:Format,encoding:Encoding) -> R<Vec<u8>> {
    if cues.len()>65535 || cues.is_empty() { return Err(bad("subtitle count")); }
    let mut size = 0usize;
    for c in cues {
        c.valid()?;
        for s in [&c.text,&c.id,&c.settings] { size=size.saturating_add(s.len()); }
        if size>LIMIT { return Err(no("subtitle text size")); }
        if !matches!(format,Format::WebVtt|Format::Srt) && (!c.id.is_empty() || !c.settings.is_empty()) {
            return Err(no("cue identifiers or settings not supported by destination"));
        }
    }
    let out = if let Format::EbuStl(fps) = format { stl::write(cues,fps)? }
    else if format==Format::Mcc { return Err(no("MacCaption transport grammar unavailable")); }
    else {
        let mut s = String::new();
        if matches!(format,Format::WebVtt|Format::Srt) {
            let web = format==Format::WebVtt;
            if web { s.push_str("WEBVTT\n\n"); }
            let sep = if web {'.'} else {','};
            for c in cues {
                if !c.id.is_empty() { s.push_str(&c.id); s.push('\n'); }
                s.push_str(&format!("{} --> {}",time(c.start,sep,3)?,time(c.end,sep,3)?));
                if !c.settings.is_empty() { s.push(' '); s.push_str(&c.settings); }
                s.push('\n');
                s.push_str(&c.text);
                s.push_str("\n\n");
            }
        } else { legacy::write(cues,format,&mut s)?; }
        if s.len()>LIMIT { return Err(no("subtitle output size")); }
        encode(&s,encoding)?
    };
    if read(&out,format,encoding)?!=cues { return Err(no("destination would change subtitle text or timing")); }
    Ok(out)
}

// W3C WebVTT, WebVTT timestamp. Legacy clocks can omit the
// fraction or use shorter fields. Only share their numeric conversion.
fn web_time(s:&str) -> R<u64> {
    let (hms,ms)=s.split_once('.').ok_or_else(||bad("missing WebVTT milliseconds"))?;
    let mut parts=hms.rsplit(':');
    let sec=parts.next().unwrap_or("");
    let min=parts.next().unwrap_or("");
    let hour=parts.next();
    if ms.len()!=3 || sec.len()!=2 || min.len()!=2 || hour.is_some_and(|v| v.len()<2) || parts.next().is_some() {
        return Err(bad("invalid WebVTT timestamp fields"));
    }
    stamp(s,'.')
}

fn blocks(s:&str,web:bool) -> R<Vec<Cue>> {
    let body = if web { s.strip_prefix("WEBVTT\n\n").ok_or_else(|| no("expected bare WEBVTT header"))? } else {s};
    let clock=|s:&str| if web { web_time(s) } else { stamp(s,',') };
    let mut out = vec![];
    for block in body.trim_matches('\n').split("\n\n") {
        let mut lines = block.trim_start_matches('\n').lines();
        let first = lines.next().ok_or_else(|| bad("empty subtitle block"))?;
        let (id,timing) = if first.contains("-->") { ("",first) }
            else { (first,lines.next().ok_or_else(|| bad("missing timing"))?) };
        if !web && !id.is_empty() { num(id)?; }
        if web && (matches!(id,"STYLE"|"REGION"|"NOTE") || id.starts_with("NOTE ") || id.starts_with("NOTE\t")) { return Err(no("non-cue WebVTT block")); }
        let (a,b) = timing.split_once("-->").ok_or_else(|| bad("missing time arrow"))?;
        let (b,settings) = b.trim().split_once(char::is_whitespace).unwrap_or((b.trim(),""));
        let text = lines.collect::<Vec<_>>().join("\n");
        if web && text.contains("-->") { return Err(bad("arrow in WebVTT text")); }
        let mut cue = Cue::new(clock(a.trim())?,clock(b)?,&text);
        cue.id=id.into();
        cue.settings=settings.trim().into();
        out.push(cue);
    }
    Ok(out)
}
