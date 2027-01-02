//! ICC.1:2022 sections 7 and 10. Keep shared elements shared until one
//! reference is replaced. Unknown elements retain their stored payload.
use super::{bad,no,word,R,LIMIT};
use std::collections::{BTreeMap,BTreeSet};

pub struct Icc<'a> { data:&'a [u8],tags:Vec<IccTag<'a>> }
#[derive(Debug)]
pub struct IccTag<'a> { pub signature:[u8;4],pub bytes:&'a [u8],offset:usize }

#[derive(Debug,PartialEq)]
pub struct Localized {
    /// Two language bytes and two region bytes, e.g. enUS.
    pub locale:[u8;4],pub text:String,
}

fn be(n:usize) -> [u8;4] { (n as u32).to_be_bytes() }

impl IccTag<'_> {
    pub fn kind(&self) -> [u8;4] { self.bytes[..4].try_into().unwrap() }
    /// Read v2 text and description tags or v4 localized strings.
    pub fn text(&self) -> R<Vec<Localized>> {
        let p = self.bytes;
        match &self.kind() {
            b"text"|b"desc" => {
                let b = if self.kind()==*b"text" { &p[8..] } else {
                    if p.len()<12 || word(&p[8..])>p.len()-12 { return Err(bad("invalid ICC description length")); }
                    &p[12..12+word(&p[8..])]
                };
                if !b.is_ascii() { return Err(bad("invalid ICC ASCII")); }
                let text = String::from_utf8_lossy(b).trim_end_matches('\0').to_owned();
                Ok(vec![Localized { locale:[0;4],text }])
            },
            b"mluc" => {
                let mut result = Vec::new();
                let mut total = 0;
                for (r,s) in records(p)? {
                    total+=s.len();
                    if total>LIMIT { return Err(no("too much ICC localized text")); }
                    let text = char::decode_utf16(s.chunks_exact(2).map(|x| u16::from_be_bytes([x[0],x[1]])))
                        .collect::<Result<_,_>>().map_err(|_| bad("invalid UTF-16 in ICC locale"))?;
                    result.push(Localized { locale:r[..4].try_into().unwrap(),text });
                }
                Ok(result)
            },
            _ => Err(no("expected ICC text, desc or mluc element")),
        }
    }

    pub fn xyz(&self) -> R<Vec<[i32;3]>> {
        if self.kind()!=*b"XYZ " || (self.bytes.len()-8)%12!=0 { return Err(bad("invalid ICC XYZ array")); }
        Ok(self.bytes[8..].chunks_exact(12).map(|b| std::array::from_fn(|i| word(&b[4*i..]) as i32)).collect())
    }
}

fn records(p:&[u8]) -> R<Vec<(&[u8],&[u8])>> {
    if p.len()<16 || &p[..4]!=b"mluc" { return Err(bad("missing ICC mluc header")); }
    let count = word(&p[8..]);
    let stride = word(&p[12..]);
    if stride<12 || count>65536 || count>(p.len()-16)/stride { return Err(bad("invalid ICC locale table")); }
    let end = 16+stride*count;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for r in p[16..end].chunks_exact(stride) {
        let n = word(&r[4..]);
        let at = word(&r[8..]);
        if n%2!=0 || at<end || at>p.len() || n>p.len()-at || !seen.insert(&r[..4]) {
            return Err(bad("invalid ICC locale extent or duplicate language"));
        }
        out.push((r,&p[at..at+n]));
    }
    Ok(out)
}

impl<'a> Icc<'a> {
    pub fn read(data:&'a [u8]) -> R<Self> {
        if data.len()<132 || data.len()>LIMIT || word(data)!=data.len() || &data[36..40]!=b"acsp" {
            return Err(bad("invalid ICC profile signature or size"));
        }
        let n = word(&data[128..]);
        if n>65536 || n>(data.len()-132)/12 { return Err(bad("invalid ICC tag table size")); }
        let end = 132+n*12;
        let mut tags = Vec::new();
        let mut names = BTreeSet::new();
        let mut regions = BTreeSet::new();
        for entry in data[132..end].chunks_exact(12) {
            let signature = entry[..4].try_into().unwrap();
            let offset = word(&entry[4..]);
            let len = word(&entry[8..]);
            if !names.insert(signature) || offset%4!=0 || offset<end || offset>data.len() || len<8 || len>data.len()-offset {
                return Err(bad("invalid ICC element bounds or duplicate signature"));
            }
            tags.push(IccTag { signature,offset,bytes:&data[offset..offset+len] });
            regions.insert((offset,offset+len));
        }
        let mut prev = end;
        for (a,z) in regions {
            if prev>a { return Err(bad("partially overlapping ICC elements")); }
            prev = z;
        }
        Ok(Self { data,tags })
    }
    pub fn tags(&self) -> &[IccTag<'a>] { &self.tags }
    pub fn tag(&self,name:[u8;4]) -> Option<&IccTag<'a>> { self.tags.iter().find(|t| t.signature==name) }
    pub fn id_matches(&self) -> Option<bool> {
        if self.data[8]<4 || self.data[84..100]==[0;16] { None }
        else { Some(self.data[84..100]==identifier(self.data)) }
    }

    /// A replacement is the complete typed element including its reserved word.
    pub fn edit(&self,name:[u8;4],replacement:Option<&[u8]>) -> R<Vec<u8>> {
        let mut entries = Vec::new();
        let mut found = false;
        if replacement.is_some_and(|p| p.len()<8 || p.len()>LIMIT || p[4..8]!=[0;4]) {
            return Err(bad("invalid ICC replacement element"));
        }
        for tag in &self.tags {
            if tag.signature==name {
                found = true;
                if let Some(p) = replacement {
                    if p==tag.bytes { return Ok(self.data.to_vec()); }
                    entries.push((name,0,p));
                }
            } else { entries.push((tag.signature,tag.offset,tag.bytes)); }
        }
        if !found { entries.push((name,0,replacement.ok_or_else(|| bad("missing ICC tag"))?)); }
        let n = entries.len();
        let mut out = self.data[..128].to_vec();
        out.extend(be(n));
        out.resize(132+12*n,0);
        let mut offsets = BTreeMap::new();
        for (i,(signature,origin,p)) in entries.into_iter().enumerate() {
            let offset = if let Some(&at) = offsets.get(&origin) { at } else {
                let at = out.len();
                if p.len()>LIMIT-at { return Err(no("ICC profile exceeds size limit")); }
                out.extend(p);
                out.resize(out.len().next_multiple_of(4),0);
                offsets.insert(origin,at);
                at
            };
            let pos = 132+12*i;
            out[pos..pos+4].copy_from_slice(&signature);
            out[pos+4..pos+8].copy_from_slice(&be(offset));
            out[pos+8..pos+12].copy_from_slice(&be(p.len()));
        }
        let len = be(out.len());
        out[..4].copy_from_slice(&len);
        if out[8]>=4 && out[84..100]!=[0;16] {
            let id = identifier(&out);
            out[84..100].copy_from_slice(&id);
        }
        Icc::read(&out)?;
        Ok(out)
    }

    /// Edit one language in an mluc element. Preserve every other
    /// string's UTF-16 bytes, including aliases and record extensions.
    pub fn localize(&self,name:[u8;4],locale:[u8;4],text:Option<&str>) -> R<Vec<u8>> {
        let original = self.tag(name).ok_or_else(|| bad("missing ICC localized tag"))?.bytes;
        let rows = records(original)?;
        let found = rows.iter().any(|(r,_)| r[..4]==locale);
        let stride = word(&original[12..]);
        if stride>LIMIT { return Err(no("oversized ICC locale stride")); }
        if !found && text.is_none() { return Err(bad("missing ICC language")); }
        let n = rows.len()+usize::from(!found)-usize::from(text.is_none());
        if n==0 { return self.edit(name,None); }
        if n>(LIMIT-16)/stride || text.is_some_and(|s| s.len()>LIMIT/2 || s.contains('\0')) {
            return Err(bad("invalid localized ICC edit"));
        }
        let mut out = original[..16].to_vec();
        out[8..12].copy_from_slice(&be(n));
        out.resize(16+n*stride,0);
        let mut pos = 16;
        let mut seen = BTreeMap::new();
        let bytes:Vec<u8> = text.unwrap_or("").encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut fresh = vec![0;stride];
        fresh[..4].copy_from_slice(&locale);
        for (r,old) in rows.into_iter().chain((!found).then_some((fresh.as_slice(),&[][..]))) {
            let (key,s) = if r[..4]==locale {
                if text.is_none() { continue; }
                ((0,0),bytes.as_slice())
            } else { ((word(&r[8..]),old.len()),old) };
            let at = if let Some(&v) = seen.get(&key) { v } else {
                let v = out.len();
                if s.len()>LIMIT-v { return Err(no("ICC locale data too large")); }
                out.extend(s);
                seen.insert(key,v);
                v
            };
            out[pos..pos+stride].copy_from_slice(r);
            out[pos+4..pos+8].copy_from_slice(&be(s.len()));
            out[pos+8..pos+12].copy_from_slice(&be(at));
            pos+=stride;
        }
        self.edit(name,Some(&out))
    }
}

// ICC.1 section 7.2.18 mandates RFC 1321 for the profile identifier.
// This identifier is not a signature or proof of origin.
fn identifier(bytes:&[u8]) -> [u8;16] {
    let mut b = bytes.to_vec();
    for range in [44..48,64..68,84..100] { b[range].fill(0); }
    md5(&b)
}

pub(super) fn md5(bytes:&[u8]) -> [u8;16] {
    let mut b = bytes.to_vec();
    b.push(128);
    b.resize((b.len()+8).next_multiple_of(64)-8,0);
    b.extend((bytes.len() as u64*8).to_le_bytes());
    let table:[u32;64] = std::array::from_fn(|i| {
        let s = crate::math::sin_pi((i+1) as f64/std::f64::consts::PI);
        (4294967296.*s.abs()) as u32
    });
    let mut h = [0x67452301u32,0xefcdab89,0x98badcfe,0x10325476];
    for block in b.chunks_exact(64) {
        let mut state = h;
        for i in 0..64 {
            let [a,b,c,d] = state;
            let (f,word,shift) = match i/16 {
                0 => ((b&c)|(!b&d),i,[7,12,17,22]),
                1 => ((b&d)|(c&!d),(5*i+1)%16,[5,9,14,20]),
                2 => (b^c^d,(3*i+5)%16,[4,11,16,23]),
                _ => (c^(b|!d),(7*i)%16,[6,10,15,21]),
            };
            let w = u32::from_le_bytes(block[4*word..4*word+4].try_into().unwrap());
            let sum = a.wrapping_add(f).wrapping_add(w).wrapping_add(table[i]);
            state = [d,b.wrapping_add(sum.rotate_left(shift[i%4])),b,c];
        }
        for (s,x) in h.iter_mut().zip(state) { *s = s.wrapping_add(x); }
    }
    let mut out = [0;16];
    for (chunk,n) in out.chunks_exact_mut(4).zip(h) { chunk.copy_from_slice(&n.to_le_bytes()); }
    out
}
