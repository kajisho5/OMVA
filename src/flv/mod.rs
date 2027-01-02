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

    fn be32(&mut self) -> R<u32> { Ok(u32::from_be_bytes(self.word()?)) }
    fn short(&mut self) -> R<u32> {
        let [a,b,c] = self.word()?;
        Ok(u32::from_be_bytes([0,a,b,c]))
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind { Audio, Video, Script }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Tag<'a> {
    pub kind:Kind,
    pub timestamp:i32,
    /// Complete tag body, including codec-specific header or AMF values.
    pub body:&'a [u8],
}

impl<'a> Tag<'a> {
    fn check(self) -> R<u8> {
        let d = self.body;
        if d.len()>0xffffff { return Err(limit("FLV body exceeds 24 bits")); }
        if d.is_empty() { return Err(bad("empty FLV tag")); }
        match self.kind {
            Kind::Audio=>{
                match d[0]>>4 {
                    0|3=>{
                        let channels = 1 + usize::from(d[0]&1);
                        let bytes = 1 + usize::from((d[0]>>1)&1);
                        if !(d.len()-1).is_multiple_of(channels*bytes) {
                            return Err(bad("incomplete FLV PCM sample frame"));
                        }
                    }
                    9=>{
                        if d.len()<5 { return Err(bad("short enhanced FLV audio header")); }
                        match (&d[1..5],d[0]&15) {
                            (b"Opus"|b"fLaC",0) if d.len()>5=>(),
                            (b"ac-3"|b"ec-3"|b"Opus"|b"fLaC",1) if d.len()>5=>(),
                            (b"ac-3"|b"ec-3"|b"Opus"|b"fLaC",2) if d.len()==5=>(),
                            _=>return Err(limit("unsupported enhanced FLV audio packet")),
                        }
                    }
                    11 if d[0]!=0xb2=>return Err(bad("invalid FLV Speex audio flags")),
                    10 if d.len()<3 || d[1]>1=>return Err(bad("short or invalid AAC packet")),
                    1|2|4..=8|10|11|14|15=>(),
                    _=>return Err(limit("unknown FLV audio codec")),
                }
                if d.len()==1 { return Err(bad("missing audio data")); }
                Ok(4)
            }
            Kind::Video if d[0]&128!=0=>{
                if d.len()<5 || !matches!((d[0]>>4)&7,1|2) {
                    return Err(bad("invalid enhanced FLV video header"));
                }
                let hevc = &d[1..5]==b"hvc1";
                if !hevc && !matches!(&d[1..5],b"av01"|b"vp09"|b"vp08") {
                    return Err(limit("unsupported enhanced FLV video codec"));
                }
                match d[0]&15 {
                    0 if d.len()>5=>Ok(1),
                    1 if d.len()>if hevc {8} else {5}=>Ok(1),
                    2 if d.len()==5=>Ok(1),
                    3 if hevc && d.len()>5=>Ok(1),
                    // What the light of HDR pictures means, in AMF.
                    4 if d.len()>5=>Ok(1),
                    _=>Err(bad("invalid enhanced FLV video packet")),
                }
            }
            Kind::Video=>{
                if !(1..=5).contains(&(d[0]>>4)) || !(2..=7).contains(&(d[0]&15)) {
                    return Err(limit("unknown FLV frame type or video codec"));
                }
                if d.len()==1 { return Err(bad("missing video data")); }
                let avc = d[0]&15==7;
                if avc && (d.len()<5 || d[1]>2 || (d[1]!=1 && d[2..5]!=[0;3])) {
                    return Err(bad("invalid AVC packet header"));
                }
                let payload = &d[if avc {5} else {1}..];
                if d[0]>>4==5 {
                    if !matches!(payload,[0|1]) { return Err(bad("invalid FLV video command")); }
                } else if avc && (d[1]==2)!=payload.is_empty() {
                    return Err(bad("unexpected AVC payload length"));
                }
                Ok(1)
            }
            Kind::Script=>Ok(0),
        }
    }

    /// Raw media only. Script data, commands, configurations and end markers
    /// have no media payload.
    pub fn media(self) -> R<Option<&'a [u8]>> {
        self.check()?;
        let d = self.body;
        let start = match self.kind {
            Kind::Script=>return Ok(None),
            Kind::Audio=>match d[0]>>4 {
                9 if d[0]&15==1=>5,
                10 if d[1]==1=>2,
                9|10=>return Ok(None),
                _=>1,
            }
            Kind::Video if d[0]&128!=0=>match d[0]&15 {
                1 if &d[1..5]==b"hvc1"=>8,
                1|3=>5,
                _=>return Ok(None),
            }
            Kind::Video if d[0]>>4==5=>return Ok(None),
            Kind::Video if d[0]&15==7 && d[1]!=1=>return Ok(None),
            Kind::Video if d[0]&15==7=>5,
            Kind::Video=>1,
        };
        Ok(Some(&d[start..]))
    }

    /// Presentation time in milliseconds including signed composition offset.
    pub fn pts(self) -> R<i64> {
        self.check()?;
        let d = self.body;
        let offset = if self.kind==Kind::Video && d[0]&0x8f==0x81 && &d[1..5]==b"hvc1" {
            i32::from_be_bytes([d[5],d[6],d[7],0])>>8
        } else if self.kind==Kind::Video && d[0]&15==7 {
            i32::from_be_bytes([d[2],d[3],d[4],0])>>8
        } else { 0 };
        Ok(i64::from(self.timestamp)+i64::from(offset))
    }
}

pub fn read(bytes:&[u8]) -> R<Vec<Tag<'_>>> {
    let mut r = Reader(bytes);
    if r.take(3)?!=b"FLV" { return Err(bad("missing FLV signature")); }
    if r.take(1)?!=[1] { return Err(limit("unsupported FLV version")); }
    let flags = r.take(1)?[0];
    let n = r.be32()?.checked_sub(9).ok_or_else(|| bad("short FLV header"))?;
    r.take(n as usize)?;
    if r.be32()?!=0 { return Err(bad("first previous tag size must be zero")); }
    let mut tags = vec![];
    let mut seen = 0;
    while !r.0.is_empty() {
        if tags.len()>=1_000_000 { return Err(limit("over one million FLV tags")); }
        let kind = match r.take(1)?[0] {
            8=>Kind::Audio,9=>Kind::Video,18=>Kind::Script,
            _=>return Err(limit("encrypted, reserved or unknown FLV tag")),
        };
        let len = r.short()?;
        let timestamp = (r.short()?|(u32::from(r.take(1)?[0])<<24)) as i32;
        if r.short()?!=0 { return Err(bad("nonzero FLV stream ID")); }
        let body = r.take(len as usize)?;
        if r.be32()?!=len+11 { return Err(bad("FLV previous tag size mismatch")); }
        let tag = Tag {kind,timestamp,body};
        seen |= tag.check()?;
        tags.push(tag);
    }
    if tags.is_empty() || flags!=seen { return Err(bad("FLV header flags disagree with tags")); }
    Ok(tags)
}

pub fn write(tags:&[Tag<'_>]) -> R<Vec<u8>> {
    if tags.is_empty() || tags.len()>1_000_000 { return Err(limit("expected one through one million FLV tags")); }
    let mut flags = 0;
    let mut size = 13;
    for &t in tags {
        flags |= t.check()?;
        size += 15+t.body.len();
        if size>512<<20 { return Err(limit("FLV output exceeds 512 MiB")); }
    }
    let mut bytes = Vec::with_capacity(size);
    bytes.extend(b"FLV\x01");
    bytes.push(flags);
    bytes.extend([0,0,0,9,0,0,0,0]);
    for &t in tags {
        let n = t.body.len() as u32;
        bytes.push(match t.kind { Kind::Audio=>8,Kind::Video=>9,Kind::Script=>18 });
        bytes.extend(&n.to_be_bytes()[1..]);
        let [a,b,c,d] = t.timestamp.to_be_bytes();
        bytes.extend([b,c,d,a,0,0,0]);
        bytes.extend(t.body);
        bytes.extend((n+11).to_be_bytes());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        let tag = Tag {kind:Kind::Video,timestamp:0x12345678,body:&[0x27,1,255,255,254,1]};
        let bytes = write(&[tag]).unwrap();
        assert_eq!(&bytes[17..21],&[0x34,0x56,0x78,0x12]);
        assert_eq!(read(&bytes).unwrap(),[tag]);
        assert_eq!(tag.pts().unwrap(),0x12345676);
        for n in 0..bytes.len() { assert!(read(&bytes[..n]).is_err()); }
    }

    #[test]
    fn sizes() {
        let mut bytes = write(&[Tag {kind:Kind::Audio,timestamp:0,body:&[0xaf,0,0x12,0x10]}]).unwrap();
        assert_eq!(bytes[4],4);
        assert_eq!(bytes[31],15);
        bytes[31] = 4;
        assert!(read(&bytes).is_err());
        assert!(write(&[Tag {kind:Kind::Video,timestamp:0,body:&[0x17,1]}]).is_err());
    }

    #[test]
    fn audio_layout() {
        for format in [0,3] {
            for layout in 0..4 {
                let width = (1 + (layout & 1)) * (1 + (layout >> 1));
                for size in 1..=8 {
                    let mut body = vec![0;size+1];
                    body[0] = format<<4 | 12 | layout;
                    let tag = Tag {kind:Kind::Audio,timestamp:0,body:&body};
                    assert_eq!(write(&[tag]).is_ok(),size % usize::from(width)==0);
                }
            }
        }
        for flags in 0..16 {
            let tag = Tag {kind:Kind::Audio,timestamp:0,body:&[0xb0|flags,1]};
            assert_eq!(write(&[tag]).is_ok(),flags==2);
        }
    }

    #[test]
    fn reject_malformed_bodies_on_input() {
        let mut bytes = write(&[Tag {kind:Kind::Audio,timestamp:0,body:&[0x3c,1]}]).unwrap();
        for header in [0x3e,0x3d,0xbf,0xaf,0x9f] {
            bytes[24] = header;
            assert!(read(&bytes).is_err());
        }
        for pos in [0,3,4,8,12,13,16,21,22,23] {
            bytes[24] = 0x3c;
            bytes[pos] ^= 1;
            assert!(read(&bytes).is_err());
            bytes[pos] ^= 1;
        }
    }

    #[test]
    fn commands() {
        for payload in [0,1,2] {
            let tag = Tag {kind:Kind::Video,timestamp:0,body:&[0x52,payload]};
            assert_eq!(write(&[tag]).is_ok(),payload<2);
        }
        assert!(write(&[Tag {kind:Kind::Video,timestamp:0,body:&[0x52,1,0]}]).is_err());
    }

    #[test]
    fn end_of_sequence_has_no_nalus() {
        let tag = Tag {kind:Kind::Video,timestamp:0,body:&[0x17,2,0,0,0]};
        assert!(write(&[tag]).is_ok());
        for body in [[0x17,2,0,0,0,1],[0x17,0,0,0,1,1],[0x17,3,0,0,0,1]] {
            let tag = Tag {body:&body,..tag};
            assert!(write(&[tag]).is_err());
        }
    }
}
