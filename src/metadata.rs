//! Metadata records, lossless file edits and verification of C2PA claim signatures.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }
const LIMIT:usize = 16<<20;
fn word(b:&[u8]) -> usize { u32::from_be_bytes([b[0],b[1],b[2],b[3]]) as usize }

fn sync(b:&[u8]) -> R<usize> {
    if b.len()!=4 || b.iter().any(|&x| x>=128) { return Err(bad("invalid ID3 synchsafe length")); }
    Ok(b.iter().fold(0,|a,&x| a*128+x as usize))
}
fn size(n:usize) -> [u8;4] { [21,14,7,0].map(|s| ((n>>s)&127) as u8) }

#[derive(Debug,PartialEq)]
pub struct Id3<'a> {
    pub title:Option<&'a str>,
    /// Front cover MIME and opaque bytes. No image decoding or validation.
    pub cover:Option<(&'a str,&'a [u8])>,
}
impl<'a> Id3<'a> {
    /// Read one unflagged tag. Optional text termination and trailing
    /// padding are normalized away on write, not retained for in-place edits.
    pub fn read(b:&'a [u8]) -> R<Self> {
        if b.len()<10 || b.len()>LIMIT || !b.starts_with(b"ID3\x04\0\0") {
            return Err(no("expected unflagged ID3v2.4.0 up to 16 MiB"));
        }
        if sync(&b[6..10])?!=b.len()-10 { return Err(bad("wrong ID3 size")); }
        let mut tag = Self{title:None,cover:None};
        let mut tail = &b[10..];
        while !tail.is_empty() {
            // ID3v2.4 section 3.3 permits zero padding after the last
            // frame only. Never trim bytes within an APIC payload.
            if tail[0]==0 {
                if tail.iter().any(|&x| x!=0) { return Err(bad("nonzero ID3 padding")); }
                break;
            }
            let (h,rest) = tail.split_first_chunk::<10>().ok_or_else(|| bad("short frame header"))?;
            let n = sync(&h[4..8])?;
            if n==0 || n>rest.len() { return Err(bad("invalid frame size")); }
            if h[8..]!=[0,0] || rest[0]!=3 { return Err(no("only unflagged UTF-8 frames")); }
            let p = &rest[1..n];
            match &h[..4] {
                b"TIT2" if tag.title.is_none() => {
                    let p = p.strip_suffix(&[0]).unwrap_or(p);
                    if p.contains(&0) { return Err(no("multiple ID3 titles")); }
                    if p.contains(&13) || p.contains(&10) { return Err(bad("newline in title")); }
                    tag.title=Some(std::str::from_utf8(p).map_err(|_| bad("invalid title"))?);
                }
                b"APIC" if tag.cover.is_none() => {
                    let k = p.iter().position(|&x| x==0).ok_or_else(|| bad("missing MIME terminator"))?;
                    if p.len()<=k+3 || p[k+1..k+3]!=[3,0] { return Err(no("expected front cover with empty description")); }
                    let mime = match &p[..k] { b"image/png"=>"image/png",b"image/jpeg"=>"image/jpeg",_=>return Err(no("unsupported APIC MIME")) };
                    tag.cover=Some((mime,&p[k+3..]));
                }
                _ => return Err(no("unknown or repeated ID3 frame")),
            }
            tail=&rest[n..];
        }
        if tag.title.is_none() && tag.cover.is_none() { return Err(bad("empty ID3 tag")); }
        Ok(tag)
    }
    pub fn write(&self) -> R<Vec<u8>> {
        let mut b = b"ID3\x04\0\0\0\0\0\0".to_vec();
        if let Some(t) = self.title {
            if t.len()>LIMIT-21 || t.contains(['\0','\r','\n']) { return Err(bad("invalid title")); }
            b.extend(b"TIT2"); b.extend(size(t.len()+1)); b.extend([0,0,3]); b.extend(t.as_bytes());
        }
        if let Some((mime,img)) = self.cover {
            if !matches!(mime,"image/png"|"image/jpeg") || img.is_empty() || img.len()>LIMIT ||
                b.len()+14+mime.len()+img.len()>LIMIT { return Err(no("invalid or oversized cover")); }
            b.extend(b"APIC"); b.extend(size(mime.len()+4+img.len())); b.extend([0,0,3]);
            b.extend(mime.as_bytes()); b.extend([0,3,0]); b.extend(img);
        }
        if b.len()==10 { return Err(bad("empty ID3 tag")); }
        let len = size(b.len()-10);
        b[6..10].copy_from_slice(&len);
        Ok(b)
    }
}

/// Restricted 0th IFD of a detached TIFF payload. Reject pointers, thumbnail
/// directories and overlapping values before editing in place on a copy.
fn ascii_range(b:&[u8],wanted:u16) -> R<std::ops::Range<usize>> {
    if b.len()<14 || b.len()>LIMIT { return Err(bad("invalid EXIF size")); }
    let le = match &b[..4] { b"II*\0"=>true,b"MM\0*"=>false,_=>return Err(bad("invalid TIFF signature")) };
    let short = |i:usize| { let x = [b[i],b[i+1]]; if le {u16::from_le_bytes(x)} else {u16::from_be_bytes(x)} };
    let long = |i:usize| if le { u32::from_le_bytes([b[i],b[i+1],b[i+2],b[i+3]]) as usize } else {word(&b[i..])};
    let pos = long(4);
    if pos<8 || pos>b.len()-6 || pos%2!=0 { return Err(bad("bad TIFF directory offset")); }
    let count = short(pos) as usize;
    let end = pos+6+12*count;
    if end>b.len() || count>3 || long(end-4)!=0 { return Err(no("need one short flat EXIF directory")); }
    let mut prev = 0;
    let mut ranges = Vec::new();
    let mut found = None;
    for j in 0..count {
        let i = pos+2+j*12;
        let tag = short(i);
        if tag<=prev || !matches!(tag,270|305|315) || short(i+2)!=2 { return Err(no("only sorted ASCII description, software and artist")); }
        prev=tag;
        let n = long(i+4);
        let start = if n<=4 {i+8} else {long(i+8)};
        if n==0 || start>b.len() || n>b.len()-start || (n>4 && (start<end || start%2!=0)) {
            return Err(bad("invalid EXIF string extent"));
        }
        let stop = start+n;
        if ranges.iter().any(|&(a,z)| start<z && a<stop) { return Err(bad("overlapping EXIF fields")); }
        ranges.push((start,stop));
        let range = start..stop-1;
        if b[stop-1]!=0 || !b[range.clone()].iter().all(|x| (32..=126).contains(x)) {
            return Err(bad("invalid EXIF ASCII"));
        }
        if tag==wanted { found=Some(range); }
    }
    found.ok_or_else(|| no("EXIF field absent"))
}
pub fn exif(b:&[u8],tag:u16) -> R<&str> {
    std::str::from_utf8(&b[ascii_range(b,tag)?]).map_err(|_| bad("EXIF text encoding"))
}
pub fn edit_exif(b:&[u8],tag:u16,value:&str) -> R<Vec<u8>> {
    let r = ascii_range(b,tag)?;
    if value.len()!=r.len() || !value.bytes().all(|x| (32..=126).contains(&x)) {
        return Err(no("need same length printable ASCII"));
    }
    let mut out = b.to_vec();
    out[r].copy_from_slice(value.as_bytes());
    Ok(out)
}

const PREFIX:&str = r##"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:Description rdf:about=""><xmp:Rating>"##;
const SUFFIX:&str = "</xmp:Rating></rdf:Description></rdf:RDF>";
pub fn xmp(rating:i8) -> R<String> {
    if !(-1..=5).contains(&rating) { return Err(bad("invalid XMP rating")); }
    Ok(format!("{PREFIX}{rating}{SUFFIX}"))
}
pub fn rating(s:&str) -> R<i8> {
    let v = s.strip_prefix(PREFIX).and_then(|x| x.strip_suffix(SUFFIX))
        .filter(|x| x.len()<=2).and_then(|x| x.parse().ok()).ok_or_else(|| no("only canonical XMP rating packets"))?;
    if xmp(v)?!=s { return Err(bad("invalid XMP rating syntax")); }
    Ok(v)
}

/// Locate one mluc description in a v4 profile with no shared or gapped tags.
fn description(b:&[u8]) -> R<std::ops::Range<usize>> {
    if b.len()<132 || b.len()>LIMIT || word(b)!=b.len() || &b[36..40]!=b"acsp" {
        return Err(bad("invalid ICC size or signature"));
    }
    if b[8]!=4 || b[84..100]!=[0;16] { return Err(no("need ICC v4 without calculated profile ID")); }
    let n = word(&b[128..]);
    if n>4096 || 132+n*12>b.len() { return Err(bad("invalid ICC tag count")); }
    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for e in b[132..132+n*12].chunks_exact(12) {
        if !seen.insert(&e[..4]) { return Err(bad("repeated ICC tag")); }
        entries.push((word(&e[4..]),word(&e[8..]),&e[..4]));
    }
    entries.sort_unstable();
    let mut offset = 132+12*n;
    let mut found = None;
    for (start,len,id) in entries {
        if start!=offset || len<8 || len>b.len()-offset { return Err(no("invalid, shared or noncontiguous ICC tags")); }
        let end = start+len;
        offset=end.next_multiple_of(4);
        if offset>b.len() || b[end..offset].iter().any(|&x| x!=0) { return Err(bad("invalid ICC padding")); }
        if id==b"desc" {
            let t = &b[start..end];
            if len<28 || &t[..8]!=b"mluc\0\0\0\0" || word(&t[8..])!=1 || word(&t[12..])!=12 ||
                word(&t[24..])!=28 || word(&t[20..])!=len-28 || len%2!=0 || len>65536 {
                return Err(no("expected one contiguous ICC localized description"));
            }
            found=Some(start+28..end);
        }
    }
    if offset!=b.len() { return Err(bad("unreferenced ICC bytes")); }
    found.ok_or_else(|| no("missing ICC description"))
}
pub fn icc(b:&[u8]) -> R<String> {
    char::decode_utf16(b[description(b)?].chunks_exact(2).map(|x| u16::from_be_bytes([x[0],x[1]])))
        .collect::<Result<String,_>>().map_err(|_| bad("invalid ICC UTF-16BE"))
}
pub fn edit_icc(b:&[u8],text:&str) -> R<Vec<u8>> {
    icc(b)?;
    let range = description(b)?;
    if text.len()>131072 || text.encode_utf16().count()*2!=range.len() || text.contains('\0') {
        return Err(no("need same UTF-16 length without NUL"));
    }
    let mut out = b.to_vec();
    for (p,x) in out[range].chunks_exact_mut(2).zip(text.encode_utf16()) { p.copy_from_slice(&x.to_be_bytes()); }
    Ok(out)
}

#[derive(Debug,PartialEq)]
pub enum Hint { Store,Standard,Update,Compressed,Claim,Signature }

/// Untrusted UUID locations in an already extracted record. Payload bytes may
/// contain false matches. Absence of a match does not authorize an edit.
pub fn c2pa_hints(b:&[u8]) -> R<Vec<(usize,Hint)>> {
    if b.len()>LIMIT { return Err(no("record above 16 MiB")); }
    let mut hits = Vec::new();
    for (i,u) in b.windows(16).enumerate() {
        if u[4..]!=[0,17,0,16,128,0,0,170,0,56,155,113] { continue; }
        let hint = match &u[..4] {
            b"c2pa"=>Hint::Store,b"c2ma"=>Hint::Standard,b"c2um"=>Hint::Update,
            b"c2cm"=>Hint::Compressed,b"c2cl"=>Hint::Claim,b"c2cs"=>Hint::Signature,
            _=>continue,
        };
        if hits.len()==4096 { return Err(no("too many UUID candidates")); }
        hits.push((i,hint));
    }
    Ok(hits)
}

/// Only a byte-preserving copy can be made without rebinding and signing.
pub fn preserve_manifest<'a>(old:&'a [u8],replacement:&[u8]) -> R<&'a [u8]> {
    if old!=replacement { return Err(no("C2PA update requires provenance signing and binding verification")); }
    if !c2pa_hints(old)?.iter().any(|x| x.1==Hint::Store) { return Err(bad("no C2PA store UUID")); }
    Ok(old)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminated_title_and_padding() {
        assert!(sync(&[0,0,0,128]).is_err());
        assert_eq!(sync(&[0,0,1,0]).unwrap(),128);
        let mut b = b"ID3\x04\0\0\0\0\0\x12TIT2\0\0\0\x05\0\0\x03abc\0\0\0\0".to_vec();
        let tag = Id3{title:Some("abc"),cover:None};
        assert_eq!(Id3::read(&b).unwrap(),tag);
        assert_eq!(Id3::read(&tag.write().unwrap()).unwrap(),tag);
        for (i,v) in [(0,0),(5,1),(6,128),(9,17),(14,128),(18,1),(20,0),(22,0),(27,1)] {
            let old = b[i];
            b[i]=v;
            assert!(Id3::read(&b).is_err(),"{i}");
            b[i]=old;
        }
        assert!(Id3::read(b"ID3\x04\0\0\0\0\0\x02\0\0").is_err());
    }

    #[test]
    fn title_is_single_line() {
        for c in ['\r','\n'] {
            let s = format!("one{c}two");
            assert!(Id3{title:Some(&s),cover:None}.write().is_err());
            let mut b = Id3{title:Some("one two"),cover:None}.write().unwrap();
            b[24]=c as u8;
            assert!(Id3::read(&b).is_err());
        }
    }

    #[test]
    fn opaque_cover_preserves_zero_tail() {
        let tag = Id3{title:Some("Example"),cover:Some(("image/png",&[0;140]))};
        let bytes=tag.write().unwrap();
        assert_eq!(&bytes[6..10],&[0,0,1,53]);
        assert_eq!(Id3::read(&bytes).unwrap(),tag);
    }
}

mod hash;
pub use hash::sha256;
mod verify;
pub use verify::{PublicKey,verify_signature};
mod cbor;
pub use cbor::Cbor;
mod cose;
pub use cose::{certificate_key,ClaimSignature};
mod provenance;
pub use provenance::{Manifest,Assertion,Content};

/// ISO BMFF box extent, also used by JUMBF.
#[derive(Clone,Copy)]
struct Atom<'a> { kind:[u8;4],all:&'a [u8],body:&'a [u8] }

fn atom<'a>(input:&mut &'a [u8]) -> R<Atom<'a>> {
    let p = *input;
    if p.len()<8 { return Err(bad("truncated box header")); }
    let (header,len) = match word(p) {
        0 => (8,p.len()),
        1 if p.len()>=16 => (16,usize::try_from(u64::from_be_bytes(p[8..16].try_into().unwrap()))
            .map_err(|_| bad("box size overflow"))?),
        n => (8,n),
    };
    if len<header || len>p.len() { return Err(bad("box extends outside parent")); }
    *input = &p[len..];
    Ok(Atom { kind:p[4..8].try_into().unwrap(),all:&p[..len],body:&p[header..len] })
}
mod compression;
mod tables;

fn crc32(data:&[u8]) -> u32 {
    let mut value = u32::MAX;
    for &x in data {
        value^=u32::from(x);
        for _ in 0..8 { value = (value>>1)^(0xedb88320&0u32.wrapping_sub(value&1)); }
    }
    !value
}
mod id3;
pub use id3::{Id3Tag,Id3Frame,Id3Value,Encoding};
mod tiff;
pub use tiff::{Exif,Ifd,IfdKind,ExifField,Scalar,Gps};
mod profile;
pub use profile::{Icc,IccTag,Localized};
mod xmp_packet;
pub use xmp_packet::{Xmp,XmpField};
mod image;
pub use image::{ImageMetadata,Record,RecordKind,manifest_stores};
mod movie;
mod ebml;
pub use movie::{MovieMetadata,MovieItem,MovieValue};
#[cfg(test)]
mod file_tests;
