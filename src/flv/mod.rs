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

impl Tag<'_> {
    fn check(self) -> R<u8> {
        let d = self.body;
        if d.len()>0xffffff { return Err(limit("FLV body exceeds 24 bits")); }
        if d.is_empty() { return Err(bad("empty FLV tag")); }
        match self.kind {
            Kind::Audio=>{
                match d[0]>>4 {
                    10 if d.len()<3 || d[1]>1=>return Err(bad("short or invalid AAC packet")),
                    0..=8|10|11|14|15=>(),
                    _=>return Err(limit("unknown FLV audio codec")),
                }
                if d.len()==1 { return Err(bad("missing audio data")); }
                Ok(4)
            }
            Kind::Video=>{
                if !(1..=5).contains(&(d[0]>>4)) || !(2..=7).contains(&(d[0]&15)) {
                    return Err(limit("unknown FLV frame type or video codec"));
                }
                if d.len()==1 { return Err(bad("missing video data")); }
                if d[0]&15==7 && (d.len()<5 || d[1]>2 || (d[1]!=1 && d[2..5]!=[0;3]) || (d[1]!=2 && d.len()==5)) {
                    return Err(bad("invalid AVC packet header"));
                }
                Ok(1)
            }
            Kind::Script=>Ok(0),
        }
    }

    /// Presentation time in milliseconds including signed AVC composition offset.
    pub fn pts(self) -> R<i64> {
        self.check()?;
        let d = self.body;
        let offset = if self.kind==Kind::Video && d[0]&15==7 {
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
    let mut bytes = b"FLV\x01\0\0\0\0\x09\0\0\0\0".to_vec();
    for &t in tags {
        bytes[4] |= t.check()?;
        if bytes.len()+15+t.body.len()>512<<20 { return Err(limit("FLV output exceeds 512 MiB")); }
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
}
