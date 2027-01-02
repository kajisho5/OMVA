//! RTP payloads, reception reports and RTSP/1.0 loopback sessions.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }
fn word(b:&[u8]) -> u32 { u32::from_be_bytes([b[0],b[1],b[2],b[3]]) }

#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Media { Avc,Hevc,Aac,Opus,Ts }
use Media::*;

#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Rtp {
    pub pt:u8,pub seq:u16,pub timestamp:u32,pub source:u32,pub marker:bool,
}
impl Rtp {
    pub fn read(b:&[u8]) -> R<(Self,&[u8])> {
        if b.len()<=12 || b.len()>65535 { return Err(bad("wrong RTP datagram size")); }
        if b[0]>>6!=2 { return Err(bad("expected RTP version 2")); }
        let mut start = 12+4*usize::from(b[0]&15);
        if b[0]&16!=0 {
            let ext = b.get(start..start+4).ok_or_else(|| bad("short RTP extension"))?;
            start+=4+4*usize::from(u16::from_be_bytes([ext[2],ext[3]]));
        }
        let mut end = b.len();
        if b[0]&32!=0 {
            let padding = usize::from(b[end-1]);
            if padding==0 || padding>=end { return Err(bad("invalid RTP padding")); }
            end-=padding;
        }
        if start>=end { return Err(bad("empty payload or truncated RTP header")); }
        Ok((Self{pt:b[1]&127,marker:b[1]>=128,seq:u16::from_be_bytes([b[2],b[3]]),
            timestamp:word(&b[4..]),source:word(&b[8..])},&b[start..end]))
    }
    pub fn write(self,p:&[u8]) -> R<Vec<u8>> {
        if self.pt>127 || p.is_empty() || p.len()>65523 { return Err(bad("invalid RTP type or payload size")); }
        let mut b = vec![128,self.pt|if self.marker {128} else {0}];
        b.extend(self.seq.to_be_bytes());
        b.extend(self.timestamp.to_be_bytes());
        b.extend(self.source.to_be_bytes());
        b.extend(p);
        Ok(b)
    }
}

impl Media {
    fn check(self,p:&[u8]) -> R<()> {
        if p.is_empty() || p.len()>1<<23 { return Err(bad("expected a media unit up to 8 MiB")); }
        match self {
            Avc if p[0]>=128 || !(1..=23).contains(&(p[0]&31)) => Err(no("need single H.264 NAL")),
            Hevc if p.len()<2 || p[0]>>1>=48 || p[1]&7==0 => Err(no("need single HEVC NAL")),
            Aac if p.len()>8191 => Err(no("AAC-hbr AU too large")),
            Ts if p.len()%188!=0 || p.chunks(188).any(|x| x[0]!=71) => Err(bad("invalid MPEG transport packet")),
            _ => Ok(()),
        }
    }

    /// One NAL, AU, Opus packet or group of whole TS packets. Caller chooses
    /// marker semantics. Only the final fragment inherits the marker.
    pub fn send(self,h:Rtp,p:&[u8],mtu:usize) -> R<Vec<Vec<u8>>> {
        self.check(p)?;
        if !(17..=65535).contains(&mtu) { return Err(bad("invalid RTP packet limit")); }
        let cap = mtu-12;
        if self==Aac {
            if !h.marker { return Err(bad("complete AAC access unit requires marker")); }
            // The AU size denotes the entire access unit in each fragment.
            let n = p.len().div_ceil(cap-4);
            if n>4096 { return Err(no("over 4096 AAC fragments")); }
            return p.chunks(cap-4).enumerate().map(|(i,part)| {
                let mut a = vec![0,16];
                a.extend(((p.len() as u16)<<3).to_be_bytes());
                a.extend(part);
                Rtp { seq:h.seq.wrapping_add(i as u16),marker:i+1==n,..h }.write(&a)
            }).collect();
        }
        if self==Ts && p.len()>cap {
            let group = cap/188*188;
            if group==0 || p.len().div_ceil(group)>4096 { return Err(no("invalid TS group count or packet limit")); }
            return p.chunks(group).enumerate().map(|(i,part)| {
                Rtp { seq:h.seq.wrapping_add(i as u16),marker:i==0 && h.marker,..h }.write(part)
            }).collect();
        }
        if p.len()<=cap { return Ok(vec![h.write(p)?]); }
        let (skip,mut prefix,kind) = match self {
            Avc => (1,vec![p[0]&224|28],p[0]&31),
            Hevc => (2,vec![98|(p[0]&1),p[1]],p[0]>>1),
            _ => return Err(no("audio or TS group exceeds packet limit")),
        };
        let step = cap-prefix.len()-1;
        let count = (p.len()-skip).div_ceil(step);
        if count>4096 { return Err(no("over 4096 RTP fragments")); }
        let mut packets = Vec::with_capacity(count);
        for (i,chunk) in p[skip..].chunks(step).enumerate() {
            let last = i+1==count;
            prefix.truncate(skip);
            prefix.push(kind|if i==0 {128} else if last {64} else {0});
            prefix.extend(chunk);
            let header = Rtp{seq:h.seq.wrapping_add(i as u16),marker:last && h.marker,..h};
            packets.push(header.write(&prefix)?);
        }
        Ok(packets)
    }

    pub fn receive(self,start:u16,packets:&[Vec<u8>]) -> R<(Rtp,Vec<u8>)> {
        if packets.is_empty() || packets.len()>4096 { return Err(bad("invalid RTP batch size")); }
        let mut order = packets.iter().map(|b| Rtp::read(b)).collect::<R<Vec<_>>>()?;
        order.sort_unstable_by_key(|(h,_)| h.seq.wrapping_sub(start));
        let mut first = order[0].0;
        let mut data = Vec::new();
        for (i,(h,p)) in order.iter().copied().enumerate() {
            if h.seq!=start.wrapping_add(i as u16) || h.pt!=first.pt || h.source!=first.source ||
                h.timestamp!=first.timestamp { return Err(bad("missing, duplicate or mixed RTP packets")); }
            if self==Aac {
                if p.len()<5 || p[..2]!=[0,16] || h.marker!=(i+1==order.len()) ||
                    p[2..4]!=order[0].1[2..4] || data.len()+p.len()-4>8191 {
                    return Err(bad("invalid AAC fragment header"));
                }
                data.extend(&p[4..]);
                if h.marker && u16::from_be_bytes([p[2],p[3]]) as usize!=data.len()*8 {
                    return Err(bad("inconsistent AAC size"));
                }
                first.marker = h.marker;
                continue;
            }
            if self==Ts {
                self.check(p)?;
                if data.len()+p.len()>1<<23 { return Err(bad("oversized TS group")); }
                data.extend(p);
                continue;
            }
            if order.len()==1 { data.extend(p); break; }
            let n = match self {Avc=>1,Hevc=>2,_=>return Err(no("fragmented audio or TS"))};
            // RFC 6184 section 5.8 permits empty AVC FU payloads and
            // ignores R on receipt. RFC 7798 section 4.4.3 forbids empty HEVC FUs.
            if p.len()<n+1 || (self==Hevc && p.len()==n+1) { return Err(bad("short FU")); }
            let last = i+1==order.len();
            let f = p[n];
            if f&192!=if i==0 {128} else if last {64} else {0} || (!last && h.marker) {
                return Err(bad("bad FU start, end or marker"));
            }
            let nal = if self==Avc {
                if p[0]&31!=28 { return Err(bad("expected FU-A")); }
                [p[0]&224|f&31,0]
            } else {
                if p[0]>>1!=49 { return Err(bad("expected HEVC FU")); }
                [(p[0]&1)|((f&63)<<1),p[1]]
            };
            if i==0 { data.extend(&nal[..n]); }
            if data[..n]!=nal[..n] || data.len()+p.len()-n-1>1<<23 { return Err(bad("inconsistent or oversized fragmented NAL")); }
            data.extend(&p[n+1..]);
            first.marker=h.marker;
        }
        self.check(&data)?;
        Ok((first,data))
    }

    /// Dynamic type 96. AAC uses the six-channel example configuration of RFC 3640.
    pub fn sdp(self,port:u16) -> R<String> {
        if port==0 || port%2!=0 { return Err(bad("need nonzero even port")); }
        let (kind,encoding,params) = match self {
            Avc => ("video","H264/90000","a=fmtp:96 packetization-mode=1\r\n"),
            Hevc => ("video","H265/90000",""),
            Aac => ("audio","mpeg4-generic/48000/6","a=fmtp:96 streamtype=5; profile-level-id=16; mode=AAC-hbr; config=11B0; sizeLength=13; indexLength=3; indexDeltaLength=3; constantDuration=1024\r\n"),
            Opus => ("audio","opus/48000/2",""),
            Ts => ("video","MP2T/90000",""),
        };
        Ok(format!("v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=OMVA\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm={kind} {port} RTP/AVP 96\r\na=rtpmap:96 {encoding}\r\n{params}"))
    }
    pub fn parse_sdp(s:&str) -> R<(Self,u16)> {
        if s.len()>1024 { return Err(no("SDP too long")); }
        let port = s.split_once("m=").and_then(|x| x.1.split_whitespace().nth(1))
            .and_then(|x| x.parse().ok()).ok_or_else(|| bad("missing SDP port"))?;
        for m in [Avc,Hevc,Aac,Opus,Ts] { if m.sdp(port)?==s { return Ok((m,port)); } }
        Err(no("unsupported SDP profile"))
    }
}

/// Empty receiver report plus one SDES CNAME.
pub fn report(source:u32,name:&str) -> R<Vec<u8>> {
    if name.is_empty() || name.len()>255 || name.chars().any(char::is_control) { return Err(bad("invalid CNAME")); }
    let mut b = vec![128,201,0,1];
    b.extend(source.to_be_bytes());
    b.extend([129,202,0,0]);
    b.extend(source.to_be_bytes());
    b.extend([1,name.len() as u8]);
    b.extend(name.as_bytes());
    b.push(0);
    b.resize(b.len().next_multiple_of(4),0);
    b[11]=(b.len()/4-3) as u8;
    Ok(b)
}
pub fn parse_report(b:&[u8]) -> R<(u32,&str)> {
    if b.len()<20 || b.len()<18+b[17] as usize { return Err(bad("short report")); }
    let name = std::str::from_utf8(&b[18..18+b[17] as usize]).map_err(|_| bad("invalid CNAME encoding"))?;
    let source = word(&b[4..]);
    if report(source,name)?!=b { return Err(no("expected empty RR and CNAME")); }
    Ok((source,name))
}

/// RTSP/1.0 request or response with a CSeq and optional SDP body.
#[derive(PartialEq,Debug)]
pub struct Control<'a> { pub line:&'a str,pub seq:u32,pub body:&'a str }
impl<'a> Control<'a> {
    pub fn write(&self) -> R<String> {
        if self.line.len()>2048 || self.body.len()>65536 || !self.line.bytes().all(|c| (32..127).contains(&c)) {
            return Err(bad("RTSP line or body outside bounds"));
        }
        let t = self.line.split(' ').collect::<Vec<_>>();
        if !matches!(t.as_slice(),["OPTIONS","*","RTSP/1.0"]|["RTSP/1.0","200","OK"])
            && !matches!(t.as_slice(),["DESCRIBE"|"OPTIONS",url,"RTSP/1.0"] if url.starts_with("rtsp://") && url.len()>7) {
            return Err(no("unsupported RTSP start line"));
        }
        let mut s = format!("{}\r\nCSeq: {}\r\n",self.line,self.seq);
        if !self.body.is_empty() {
            if self.line!="RTSP/1.0 200 OK" { return Err(no("expected SDP response")); }
            s.push_str(&format!("Content-Type: application/sdp\r\nContent-Length: {}\r\n",self.body.len()));
        }
        Ok(format!("{s}\r\n{}",self.body))
    }
    pub fn read(s:&'a str) -> R<Self> {
        if s.len()>70000 { return Err(no("oversized RTSP message")); }
        let (head,body) = s.split_once("\r\n\r\n").ok_or_else(|| bad("missing RTSP terminator"))?;
        let (line,rest) = head.split_once("\r\nCSeq: ").ok_or_else(|| bad("missing CSeq"))?;
        let seq = rest.lines().next().and_then(|x| x.parse().ok()).ok_or_else(|| bad("invalid CSeq"))?;
        let msg = Self{line,seq,body};
        if msg.write()?!=s { return Err(no("RTSP headers or content length mismatch")); }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HEADER:Rtp = Rtp{pt:96,seq:65535,timestamp:7,source:42,marker:true};

    #[test]
    fn avc_empty_fragment_and_receive_reserved_bit() {
        let start = Rtp{marker:false,..HEADER};
        let end = Rtp{seq:0,..HEADER};
        let a = start.write(&[124,133]).unwrap();
        let b = end.write(&[124,69,1,2]).unwrap();
        assert_eq!(Avc.receive(65535,&[b,a]).unwrap(),(HEADER,vec![101,1,2]));
        let a = start.write(&[124,165,1]).unwrap();
        let b = end.write(&[124,101,2]).unwrap();
        assert_eq!(Avc.receive(65535,&[b,a]).unwrap(),(HEADER,vec![101,1,2]));
        let a = start.write(&[98,1,147]).unwrap();
        let b = end.write(&[98,1,83,2]).unwrap();
        assert!(Hevc.receive(65535,&[b,a]).is_err());
    }

    #[test]
    fn complete_aac_access_unit_needs_marker() {
        let h = Rtp{marker:false,..HEADER};
        assert!(Aac.send(h,&[7,8],24).is_err());
        assert!(Aac.receive(65535,&[h.write(&[0,16,0,16,7,8]).unwrap()]).is_err());
        let packets = Aac.send(HEADER,&[7,8],24).unwrap();
        assert_eq!(&packets[0][12..],&[0,16,0,16,7,8]);
        assert_eq!(Aac.receive(65535,&packets).unwrap(),(HEADER,vec![7,8]));
    }

    #[test]
    fn batch_consistency() {
        let data = [101;40];
        let p = Avc.send(HEADER,&data,24).unwrap();
        assert_eq!(&p[0][12..14],&[124,133]);
        assert_eq!(Avc.receive(65535,&p).unwrap(),(HEADER,data.to_vec()));
        for i in [0,1,2,4,8,12,13] {
            let mut q = p.clone();
            q[1][i]^=1;
            assert!(Avc.receive(65535,&q).is_err());
        }
    }
}

mod stream;
pub use stream::{Receiver,Stats,Unit,Feedback,sender_report,parse_rtcp};
mod signaling;
pub use signaling::{Auth,Scheme,parse_frame,Message,Frame,Track,describe,tracks};
mod session;
pub use session::{Session,State,Transport};
#[cfg(test)]
mod session_tests;
