//! RTSP/1.0 message framing, SDP and HTTP authentication.
use super::{bad,no,Media,Media::*,R};
use std::collections::BTreeMap;

#[derive(Clone,Debug,PartialEq)]
pub struct Track {
    pub media:Media,pub pt:u8,pub clock:u32,pub channels:u8,pub control:String,pub fmtp:String,
}

fn printable(s:&str) -> bool { s.bytes().all(|c| (32..127).contains(&c)) }

impl Track {
    pub fn new(media:Media,pt:u8) -> Self {
        let (clock,channels,fmtp) = match media {
            Avc => (90000,0,"packetization-mode=1"),
            Hevc|Ts => (90000,0,""),
            Aac => (48000,2,"streamtype=5; mode=AAC-hbr; config=1190; sizeLength=13; indexLength=3; indexDeltaLength=3"),
            Opus => (48000,2,""),
        };
        Self { media,pt,clock,channels,control:format!("trackID={pt}"),fmtp:fmtp.into() }
    }
    fn encoding(&self) -> &'static str {
        match self.media { Avc=>"H264",Hevc=>"H265",Ts=>"MP2T",Aac=>"MPEG4-GENERIC",Opus=>"opus" }
    }
    fn validate(&self) -> R<()> {
        if self.pt>127 || self.clock==0 || self.control.is_empty() || self.control.len()>1024 ||
            !printable(&self.control) || self.control.contains(' ') || !printable(&self.fmtp) || self.fmtp.len()>8192 {
            return Err(bad("invalid SDP payload, control, clock or parameters"));
        }
        if !matches!(self.media,Aac|Opus) && (self.clock!=90000 || self.channels!=0) ||
            self.media==Opus && (self.clock!=48000 || self.channels!=2) || self.media==Aac && self.channels==0 {
            return Err(bad("SDP clock or channel count disagrees with codec"));
        }
        for part in self.fmtp.split(';') {
            if let Some((k,v)) = part.trim().split_once('=') {
                let valid = match (self.media,k.to_ascii_lowercase().as_str()) {
                    (Avc,"packetization-mode") => matches!(v,"0"|"1"),
                    (Hevc,"sprop-max-don-diff") => v=="0",
                    (Aac,"mode") => v.eq_ignore_ascii_case("aac-hbr"),
                    (Aac,"sizelength") => v=="13",
                    (Aac,"indexlength"|"indexdeltalength") => v=="3",
                    _ => true,
                };
                if !valid { return Err(no("unsupported SDP packetization parameters")); }
            }
        }
        Ok(())
    }

    pub fn duration(&self) -> R<u32> {
        for item in self.fmtp.split(';') {
            if let Some((k,v)) = item.trim().split_once('=') {
                if k.eq_ignore_ascii_case("constantDuration") {
                    return v.parse().ok().filter(|&n| n!=0).ok_or_else(|| bad("invalid SDP constantDuration"));
                }
            }
        }
        Ok(1024)
    }
}

pub fn describe(tracks:&[Track]) -> R<String> {
    if tracks.is_empty() || tracks.len()>16 { return Err(bad("need 1..16 SDP tracks")); }
    let mut s = String::from("v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=OMVA\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\na=control:*\r\n");
    for (i,t) in tracks.iter().enumerate() {
        t.validate()?;
        if tracks[..i].iter().any(|p| p.control==t.control) { return Err(bad("duplicate track control")); }
        let kind = if t.channels==0 { "video" } else { "audio" };
        let pt = t.pt;
        s+=&format!("m={kind} 0 RTP/AVP {pt}\r\na=rtpmap:{pt} {}/{}",t.encoding(),t.clock);
        if t.channels!=0 { s+=&format!("/{}",t.channels); }
        s+="\r\n";
        if !t.fmtp.is_empty() { s+=&format!("a=fmtp:{pt} {}\r\n",t.fmtp); }
        s+=&format!("a=control:{}\r\n",t.control);
    }
    if s.len()>65536 { return Err(no("SDP exceeds 64 KiB")); }
    Ok(s)
}

pub fn tracks(sdp:&str) -> R<Vec<Track>> {
    if sdp.len()>65536 || sdp.lines().next()!=Some("v=0") { return Err(bad("invalid SDP version or size")); }
    let mut result = Vec::new();
    let mut sections = sdp.split("\nm=");
    sections.next();
    for section in sections {
        if result.len()==16 { return Err(no("too many SDP tracks")); }
        let mut lines = section.trim_end_matches('\r').lines();
        let mut header = lines.next().unwrap_or_default().split_ascii_whitespace();
        let kind = header.next().unwrap_or_default();
        let port = header.next().unwrap_or_default();
        if port.parse::<u16>().is_err() || header.next()!=Some("RTP/AVP") { return Err(no("expected RTP/AVP SDP")); }
        let pt:u8 = header.next().and_then(|v| v.parse().ok()).ok_or_else(|| bad("missing RTP payload type"))?;
        if header.next().is_some() { return Err(no("one active payload type per track required")); }
        let mut encoding = if pt==33 { "MP2T/90000" } else { "" };
        let mut fmtp = "";
        let mut control = None;
        for line in lines {
            if let Some(s) = line.strip_prefix("a=control:") { control = Some(s); }
            if let Some((name,v)) = line.split_once(' ') {
                if name==format!("a=rtpmap:{pt}") { encoding = v.trim(); }
                if name==format!("a=fmtp:{pt}") { fmtp = v.trim(); }
            }
        }
        let mut parts = encoding.split('/');
        let media = match parts.next().unwrap_or_default().to_ascii_lowercase().as_str() {
            "h264" => Avc,"h265"|"hevc" => Hevc,"mp2t" => Ts,"mpeg4-generic" => Aac,"opus" => Opus,
            _ => return Err(no("unknown RTP codec in SDP")),
        };
        let clock = parts.next().and_then(|v| v.parse().ok()).ok_or_else(|| bad("missing RTP clock"))?;
        let channels = if kind=="audio" { parts.next().unwrap_or("1").parse().map_err(|_| bad("SDP channel count"))? }
            else if kind=="video" { 0 } else { return Err(no("unknown SDP media kind")); };
        if parts.next().is_some() { return Err(bad("invalid rtpmap fields")); }
        let control = control.map(str::to_owned).unwrap_or_else(|| format!("trackID={}",result.len()));
        let track = Track { media,pt,clock,channels,control,fmtp:fmtp.into() };
        track.validate()?;
        result.push(track);
    }
    describe(&result)?;
    Ok(result)
}

pub enum Frame {
    Packet(u8,Vec<u8>),
    Message(Message),
}

pub struct Message {
    pub line:String,pub seq:u32,pub headers:BTreeMap<String,String>,pub body:String,
}

impl Message {
    pub fn get(&self,key:&str) -> Option<&str> { self.headers.get(&key.to_ascii_lowercase()).map(String::as_str) }
}

/// One complete control message or interleaved packet and its wire size.
/// Leave partial input with the caller until the next TCP read.
pub fn parse_frame(data:&[u8]) -> R<Option<(Frame,usize)>> {
    if data.len()<4 { return Ok(None); }
    if data[0]==b'$' {
        let n = 4+usize::from(u16::from_be_bytes([data[2],data[3]]));
        return Ok(data.get(4..n).map(|p| (Frame::Packet(data[1],p.to_vec()),n)));
    }
    let end = data[..data.len().min(16384)].windows(4).position(|s| s==b"\r\n\r\n");
    let Some(end) = end else {
        if data.len()>=16384 { return Err(no("RTSP headers exceed 16 KiB")); }
        return Ok(None);
    };
    let head = std::str::from_utf8(&data[..end]).map_err(|_| bad("invalid RTSP header encoding"))?;
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap_or_default();
    if line.is_empty() || line.len()>2048 || !printable(line) { return Err(bad("invalid RTSP start line")); }
    let mut headers = BTreeMap::new();
    for item in lines {
        let (k,v) = item.split_once(':').ok_or_else(|| bad("invalid RTSP header"))?;
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b==b'-') ||
            !printable(v) || headers.len()>=128 || headers.insert(k.to_ascii_lowercase(),v.trim().to_owned()).is_some() {
            return Err(bad("invalid or duplicate RTSP header"));
        }
    }
    let seq = headers.get("cseq").and_then(|v| v.parse().ok()).ok_or_else(|| bad("invalid RTSP CSeq"))?;
    let size = headers.get("content-length").map_or("0",String::as_str).parse::<usize>().map_err(|_| bad("invalid RTSP content length"))?;
    if size>65536 { return Err(no("RTSP body exceeds 64 KiB")); }
    let n = end+4+size;
    let Some(body) = data.get(end+4..n) else { return Ok(None); };
    let body = std::str::from_utf8(body).map_err(|_| bad("invalid RTSP body encoding"))?.to_owned();
    Ok(Some((Frame::Message(Message { line:line.to_owned(),seq,headers,body }),n)))
}

fn basic(s:&str) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for part in s.as_bytes().chunks(3) {
        let word = u32::from_be_bytes([0,part[0],*part.get(1).unwrap_or(&0),*part.get(2).unwrap_or(&0)]);
        for i in 0..4 {
            out.push(if i>part.len() { '=' } else { alphabet[((word>>(18-6*i))&63) as usize] as char });
        }
    }
    out
}

fn hash(s:&str) -> String {
    let mut md = crate::md5::Md5::default();
    md.update(s.as_bytes());
    format!("{:032x}",u128::from_be_bytes(md.finish()))
}

fn fields(mut text:&str) -> Option<BTreeMap<String,&str>> {
    let mut map = BTreeMap::new();
    while !text.is_empty() {
        let (name,v) = text.split_once('=')?;
        let v = v.trim_start();
        let (value,tail) = if let Some(quoted) = v.strip_prefix('"') { quoted.split_once('"')? }
            else { v.split_at(v.find(',').unwrap_or(v.len())) };
        if map.len()>32 || map.insert(name.trim().to_ascii_lowercase(),value.trim()).is_some() { return None; }
        if tail.trim().is_empty() { break; }
        text = tail.trim_start().strip_prefix(',')?.trim_start();
    }
    Some(map)
}

fn same(x:&str,y:&str) -> bool {
    x.len()==y.len() && x.bytes().zip(y.bytes()).fold(0,|sum,(a,b)| sum|(a^b))==0
}

#[derive(Clone,Copy,PartialEq)]
pub enum Scheme { Basic,Digest }

/// RTSP/1.0 legacy interoperability on a trusted loopback link. Basic
/// carries a reversible password and neither mode encrypts RTP.
pub struct Auth {
    scheme:Scheme,user:String,password:String,nonce:String,last:u32,
}

impl Auth {
    /// Supply a fresh, unpredictable nonce for each Digest session.
    pub fn new(scheme:Scheme,user:&str,password:&str,nonce:&str) -> R<Self> {
        if [user,password].iter().any(|v| v.is_empty() || v.len()>256 || !printable(v)) ||
            user.contains([':', '"','\\']) || nonce.len()>128 || !nonce.bytes().all(|v| v.is_ascii_alphanumeric()) ||
            scheme==Scheme::Digest && nonce.len()<16 { return Err(bad("invalid credentials or Digest nonce")); }
        Ok(Self { scheme,user:user.into(),password:password.into(),nonce:nonce.into(),last:0 })
    }
    pub fn challenge(&self) -> String {
        match self.scheme {
            Scheme::Basic => "Basic realm=\"OMVA\"".into(),
            Scheme::Digest => format!("Digest realm=\"OMVA\", nonce=\"{}\", algorithm=MD5, qop=\"auth\"",self.nonce),
        }
    }
    pub fn verify(&mut self,method:&str,url:&str,header:&str) -> bool {
        if header.len()>4096 { return false; }
        let Some((scheme,value)) = header.split_once(' ') else { return false; };
        if self.scheme==Scheme::Basic {
            return scheme.eq_ignore_ascii_case("Basic") && same(value,&basic(&format!("{}:{}",self.user,self.password)));
        }
        if !scheme.eq_ignore_ascii_case("Digest") { return false; }
        let Some(map) = fields(value) else { return false; };
        let get = |s:&str| map.get(s).copied().unwrap_or("");
        if get("username")!=self.user || get("realm")!="OMVA" || get("nonce")!=self.nonce ||
            get("uri")!=url || get("qop")!="auth" || get("cnonce").is_empty() || get("nc").len()!=8 { return false; }
        let Ok(count) = u32::from_str_radix(get("nc"),16) else { return false; };
        if count<=self.last { return false; }
        let a = hash(&format!("{}:OMVA:{}",self.user,self.password));
        let b = hash(&format!("{method}:{url}"));
        let response = hash(&format!("{a}:{}:{}:{}:auth:{b}",self.nonce,get("nc"),get("cnonce")));
        if !same(&response,get("response")) { return false; }
        self.last = count;
        true
    }
}
