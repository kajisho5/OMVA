//! Matroska metadata and segment-relative indexes (RFC 8794, RFC 9559).
use super::{R,bad,no,crc32,LIMIT,movie::{MovieMetadata,MovieValue}};
use std::borrow::Cow;

const SEGMENT:u32 = 0x18538067;
const INFO:u32 = 0x1549a966;
const ATTACHMENTS:u32 = 0x1941a469;
const TAGS:u32 = 0x1254c367;
const SEEK:u32 = 0x114d9b74;
const CUES:u32 = 0x1c53bb6b;
const CLUSTER:u32 = 0x1f43b675;

#[derive(Clone,Copy,Debug)]
struct Element<'a> {
    id:u32,at:usize,all:&'a [u8],body:&'a [u8],width:usize,unknown:bool,
}

fn number(p:&[u8]) -> R<usize> {
    if p.len()>8 { return Err(bad("oversize EBML integer")); }
    let v = p.iter().fold(0u64,|v,&x| (v<<8)+u64::from(x));
    usize::try_from(v).map_err(|_| bad("Matroska address overflow"))
}

fn code(p:&[u8],limit:usize) -> R<usize> {
    let n = p.first().map_or(9,|b| b.leading_zeros() as usize+1);
    if n>limit || n>p.len() { return Err(bad("invalid EBML variable integer")); }
    Ok(n)
}

fn element(p:&[u8],at:usize,depth:u8) -> R<Element<'_>> {
    let n = code(p,4)?;
    let id = number(&p[..n])? as u32;
    let width = code(&p[n..],8)?;
    let start = n+width;
    let marker = 1u64<<(7*width);
    let size = number(&p[n..start])? as u64-marker;
    let unknown = size==marker-1;
    let mut end = p.len();
    if !unknown {
        if size>(p.len()-start) as u64 { return Err(bad("element overruns Matroska parent")); }
        end = start+size as usize;
    } else if matches!((id,depth),(SEGMENT,0)|(CLUSTER,1)) {
        end = start;
        while end<p.len() {
            let rest = &p[end..];
            let next = number(&rest[..code(rest,4)?])? as u32;
            if matches!(next,0x1a45dfa3|SEGMENT) ||
                (id==CLUSTER && matches!(next,INFO|ATTACHMENTS|TAGS|SEEK|CUES|CLUSTER|0x1654ae6b|0x1043a770)) { break; }
            end+=element(rest,at+end,depth+1)?.all.len();
        }
    } else { return Err(bad("invalid unknown-size Matroska element")); }
    Ok(Element { id,at,all:&p[..end],body:&p[start..end],width,unknown })
}

impl<'a> Element<'a> {
    fn start(self) -> usize { self.at+self.all.len()-self.body.len() }

    fn children(self,depth:u8) -> impl Iterator<Item=R<Self>> {
        let mut rest = self.body;
        let mut at = self.start();
        std::iter::from_fn(move || {
            if rest.is_empty() { return None; }
            let child = element(rest,at,depth);
            match &child {
                Ok(c) => { rest = &rest[c.all.len()..]; at+=c.all.len(); },
                Err(_) => rest = &[],
            }
            Some(child)
        })
    }

    fn string(self) -> R<&'a str> {
        if self.body.len()>LIMIT { return Err(no("Matroska string too long")); }
        std::str::from_utf8(self.body).map(|s| s.trim_end_matches('\0')).map_err(|_| bad("invalid Matroska UTF-8"))
    }

    fn header(self,len:usize,out:&mut Vec<u8>) -> R<()> {
        let header = &self.all[..self.all.len()-self.body.len()];
        if self.unknown { out.extend(header); return Ok(()); }
        let width = (self.width..=8).find(|w| (len as u64)<(1u64<<(7*w))-1)
            .ok_or_else(|| no("Matroska element too large"))?;
        out.extend(&header[..header.len()-self.width]);
        out.extend(&(len as u64 | 1u64<<(7*width)).to_be_bytes()[8-width..]);
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Slot<'a> { segment:Element<'a>,leaf:usize,remove:usize }

pub(super) fn read<'a>(file:&'a [u8],movie:&mut MovieMetadata<'a>) -> R<()> {
    let mut at = 0;
    let mut found = false;
    while at<file.len() {
        let s = element(&file[at..],at,0)?;
        at+=s.all.len();
        if s.id!=SEGMENT { continue; }
        found = true;
        for c in s.children(1) {
            let c = c?;
            if matches!(c.id,INFO|ATTACHMENTS|TAGS) { entries(movie,s,c,2)?; }
        }
    }
    if !found { return Err(bad("missing Matroska Segment")); }
    Ok(())
}

fn entries<'a>(m:&mut MovieMetadata<'a>,s:Element<'a>,e:Element<'a>,depth:u8) -> R<()> {
    if depth>16 { return Err(bad("excessive Matroska tag depth")); }
    let (mut name,mut mime,mut data,mut nested) = (None,None,None,false);
    for c in e.children(depth) {
        let c = c?;
        match (e.id,c.id) {
            (INFO,0x7ba9) => m.matroska(MovieValue::Title(c.string()?.to_owned()),c.start(),
                Slot { segment:s,leaf:c.at,remove:c.at })?,
            (ATTACHMENTS,0x61a7)|(TAGS,0x7373)|(0x7373|0x67c8,0x67c8) => {
                nested = true;
                entries(m,s,c,depth+1)?;
            },
            (0x61a7,0x466e)|(0x67c8,0x45a3) => name = Some(c.string()?),
            (0x61a7,0x4660) => mime = Some(c.string()?),
            (0x61a7,0x465c)|(0x67c8,0x4487) => data = Some(c),
            _ => (),
        }
    }
    if let Some(d) = data {
        let value = match (e.id,name,mime) {
            (0x61a7,_,Some(mime)) if mime.starts_with("image/") => MovieValue::Picture { mime,name,bytes:d.body },
            (0x67c8,Some(key),_) if key.eq_ignore_ascii_case("TITLE") => MovieValue::Title(d.string()?.to_owned()),
            _ => return Ok(()),
        };
        m.matroska(value,d.start(),Slot { segment:s,leaf:d.at,remove:if nested { d.at } else { e.at } })?;
    }
    Ok(())
}

struct Plan<'a> {
    origin:usize,leaf:usize,remove:usize,replacement:Option<&'a [u8]>,
    positions:&'a [(usize,usize)],deleted:&'a [usize],
}

impl Plan<'_> {
    fn rewrite<'a>(&self,e:Element<'a>,depth:u8) -> R<Cow<'a,[u8]>> {
        if depth>16 { return Err(bad("Matroska edit too deeply nested")); }
        let copy = Cow::Borrowed(e.all);
        let empty = Cow::Borrowed(&[][..]);
        if self.replacement.is_none() && e.at==self.remove { return Ok(empty); }
        let wrap = |b:&[u8]| -> R<Cow<'a,[u8]>> {
            let mut out = Vec::new();
            e.header(b.len(),&mut out)?;
            out.extend(b);
            Ok(Cow::Owned(out))
        };
        if e.at==self.leaf { return wrap(self.replacement.unwrap_or_default()); }
        if matches!(e.id,0x53ac|0xf1|0xea|0x97|0xeb|0xa7) {
            let old = number(e.body)?;
            if old==0 && !matches!(e.id,0x53ac|0xf1|0x97) { return Ok(copy); }
            if e.id==0x53ac && self.deleted.binary_search(&old).is_ok() { return Ok(empty); }
            let i = self.positions.partition_point(|&(was,_)| was<=old);
            if i==0 { return Ok(copy); }
            let (was,now) = self.positions[i-1];
            let new = now.checked_add(old-was).ok_or_else(|| bad("Matroska offset overflow"))?;
            if new==old { return Ok(copy); }
            let width = e.body.len().max((usize::BITS-new.leading_zeros()).div_ceil(8) as usize);
            if e.id==0xa7 && width>e.body.len() { return Err(no("cluster position exceeds field width")); }
            return wrap(&(new as u64).to_be_bytes()[8-width..]);
        }
        if !matches!(e.id,SEEK|0x4dbb|CUES|0xbb|0xb7|0xdb|CLUSTER) &&
            !(e.at<self.leaf && self.leaf<e.at+e.all.len()) { return Ok(copy); }
        let mut out = Vec::new();
        let mut prev = 0;
        let mut crc = None;
        let mut keep = false;
        for child in e.children(depth) {
            let c = child?;
            if c.id==0xbf {
                if c.at!=e.start() || c.body.len()!=4 { return Err(bad("invalid EBML CRC-32")); }
                crc = Some(c.all.len());
            }
            let b = if e.id==CLUSTER && c.id!=0xa7 { Cow::Borrowed(c.all) } else { self.rewrite(c,depth+1)? };
            if e.id==0x4dbb && c.id==0x53ac && b.is_empty() { return Ok(empty); }
            if !b.is_empty() {
                keep |= match e.id {
                    ATTACHMENTS => c.id==0x61a7,
                    TAGS => c.id==0x7373,
                    0x7373 => c.id==0x67c8,
                    SEEK => c.id==0x4dbb,
                    _ => true,
                };
            }
            if b.as_ref()!=c.all {
                out.extend(&e.body[prev..c.at-e.start()]);
                out.extend(b.as_ref());
                prev = c.at-e.start()+c.all.len();
            }
        }
        if prev==0 { return Ok(copy); }
        if !keep { return Ok(empty); }
        out.extend(&e.body[prev..]);
        if let Some(end) = crc {
            let sum = crc32(&out[end..]);
            out[end-4..end].copy_from_slice(&sum.to_le_bytes());
        }
        wrap(&out)
    }
}

impl Slot<'_> {
    pub(super) fn edit(&self,file:&[u8],replacement:Option<&[u8]>) -> R<Vec<u8>> {
        let s = self.segment;
        let mut positions = Vec::new();
        let mut deleted = Vec::new();
        // Growing SeekPosition can grow SeekHead, moving every subsequent
        // target. Re-layout until all variable-width sizes agree.
        for _ in 0..25 {
            let plan = Plan { origin:s.start(),leaf:self.leaf,remove:self.remove,replacement,
                positions:&positions,deleted:&deleted };
            let mut next = Vec::new();
            let mut gone = Vec::new();
            let mut parts = Vec::new();
            let mut size = 0;
            let mut crc = None;
            for e in s.children(1) {
                let e = e?;
                if parts.len()>=262144 { return Err(no("too many Matroska top-level elements")); }
                if e.id==0xbf {
                    if e.at!=s.start() || e.body.len()!=4 { return Err(bad("invalid Segment CRC")); }
                    crc = Some(e.all.len());
                }
                let b = plan.rewrite(e,2)?;
                let old = e.at-plan.origin;
                if b.is_empty() { gone.push(old); }
                next.push((old,size));
                size+=b.len();
                parts.push(b);
            }
            if next==positions && gone==deleted {
                let mut out = Vec::new();
                out.try_reserve_exact(file.len()-s.body.len()+size+8).map_err(|_| no("Matroska edit allocation failed"))?;
                out.extend(&file[..s.at]);
                s.header(size,&mut out)?;
                let start = out.len();
                for b in parts { out.extend(b.as_ref()); }
                if let Some(n) = crc {
                    let sum = crc32(&out[start+n..]);
                    out[start+n-4..start+n].copy_from_slice(&sum.to_le_bytes());
                }
                out.extend(&file[s.at+s.all.len()..]);
                return Ok(out);
            }
            positions = next;
            deleted = gone;
        }
        Err(bad("Matroska layout did not converge"))
    }
}
