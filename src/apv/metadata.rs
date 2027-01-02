//! Section 8 metadata. Keep unassigned payload types intact.
use super::{R,bad,Reader,unit::LIMIT};

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Metadata { pub group:u16,pub payloads:Vec<Payload> }

#[derive(Clone,Debug,PartialEq,Eq)]
pub enum Payload {
    Registered { country:u8,extension:Option<u8>,data:Vec<u8> },
    Mastering { primaries:[[u16;2];3],white:[u16;2],maximum:u32,minimum:u32 },
    Light { maximum:u16,average:u16 },
    Filler(usize),
    User { uuid:[u8;16],data:Vec<u8> },
    Undefined { kind:usize,data:Vec<u8> },
}

fn count(b:&mut Reader<'_>) -> R<usize> {
    let mut n = 0usize;
    loop {
        let v = b.get(8)? as usize;
        n = n.checked_add(v).ok_or_else(|| bad("APV metadata type or length overflow"))?;
        if v!=255 { return Ok(n); }
    }
}

fn put(out:&mut Vec<u8>,n:usize) -> R<()> {
    if n/255>=LIMIT-out.len() { return Err(bad("APV metadata length prefix too long")); }
    out.resize(out.len()+n/255,255);
    out.push((n%255) as u8);
    Ok(())
}

impl Payload {
    fn parse(kind:usize,data:&[u8]) -> R<Self> {
        let mut b = Reader::new(data);
        Ok(match kind {
            4 => {
                let country = b.get(8)? as u8;
                let extension = if country==255 { Some(b.get(8)? as u8) } else { None };
                Self::Registered { country,extension,data:data[b.pos/8..].to_vec() }
            },
            5 if data.len()==24 => {
                let mut pair = || -> R<[u16;2]> { Ok([b.get(16)? as u16,b.get(16)? as u16]) };
                Self::Mastering { primaries:[pair()?,pair()?,pair()?],white:pair()?,
                    maximum:b.get(32)?,minimum:b.get(32)? }
            },
            6 if data.len()==4 => Self::Light { maximum:b.get(16)? as u16,average:b.get(16)? as u16 },
            10 if data.iter().all(|&x| x==255) => Self::Filler(data.len()),
            170 if data.len()>=16 => {
                let mut uuid = [0;16];
                uuid.copy_from_slice(&data[..16]);
                Self::User { uuid,data:data[16..].to_vec() }
            },
            5|6|10|170 => return Err(bad("invalid APV metadata payload")),
            _ => Self::Undefined { kind,data:data.to_vec() },
        })
    }

    fn write(&self,out:&mut Vec<u8>) -> R<()> {
        let (kind,n) = match self {
            Self::Registered { country,extension,data } => {
                if (*country==255)!=extension.is_some() { return Err(bad("invalid APV T.35 country extension")); }
                (4,1+usize::from(extension.is_some())+data.len())
            },
            Self::Mastering { .. } => (5,24),
            Self::Light { .. } => (6,4),
            Self::Filler(n) => (10,*n),
            Self::User { data,.. } => (170,16+data.len()),
            Self::Undefined { kind,data } => {
                if matches!(kind,4|5|6|10|170) { return Err(bad("defined APV metadata type in opaque payload")); }
                (*kind,data.len())
            },
        };
        put(out,kind)?;
        put(out,n)?;
        if n>LIMIT-out.len() { return Err(bad("APV metadata exceeds access unit limit")); }
        match self {
            Self::Registered { country,extension,data } => {
                out.push(*country);
                out.extend(extension);
                out.extend(data);
            },
            Self::Mastering { primaries,white,maximum,minimum } => {
                for v in primaries.iter().flatten().chain(white) { out.extend(v.to_be_bytes()); }
                out.extend(maximum.to_be_bytes());
                out.extend(minimum.to_be_bytes());
            },
            Self::Light { maximum,average } => {
                out.extend(maximum.to_be_bytes());
                out.extend(average.to_be_bytes());
            },
            Self::Filler(n) => out.resize(out.len()+n,255),
            Self::User { uuid,data } => { out.extend(uuid); out.extend(data); },
            Self::Undefined { data,.. } => out.extend(data),
        }
        Ok(())
    }
}

impl Metadata {
    pub(super) fn decode(group:u16,data:&[u8]) -> R<Self> {
        let mut r = Reader::new(data);
        let n = r.get(32)? as usize;
        let mut body = Reader::new(r.take(n)?);
        if n==0 || data[r.pos/8..].iter().any(|&v| v!=255) { return Err(bad("invalid APV metadata size or filler")); }
        let mut payloads = Vec::new();
        while body.pos/8<n {
            if payloads.len()>=65535 { return Err(bad("too many APV metadata payloads")); }
            let kind = count(&mut body)?;
            let bytes = count(&mut body)?;
            payloads.push(Payload::parse(kind,body.take(bytes)?)?);
        }
        Ok(Self { group,payloads })
    }

    pub(super) fn encode(&self) -> R<Vec<u8>> {
        if self.payloads.is_empty() || self.payloads.len()>65535 { return Err(bad("invalid APV metadata count")); }
        let mut out = vec![0;4];
        for item in &self.payloads { item.write(&mut out)?; }
        let size = (out.len()-4) as u32;
        out[..4].copy_from_slice(&size.to_be_bytes());
        Ok(out)
    }
}
