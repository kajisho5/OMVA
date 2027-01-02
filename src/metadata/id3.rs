//! ID3v2.2–2.4. Index frames separately from decoding their contents.
//! The caller can retain an unfamiliar private frame without interpreting it.
use std::borrow::Cow;
use std::ops::Range;
use super::{bad,no,word,size,sync,crc32,compression::{inflate,zlib_store},R,LIMIT};

#[derive(Debug,PartialEq,Eq,Clone,Copy)]
pub enum Encoding { Latin1,Utf16Le,Utf16Be,Utf16BeNoBom,Utf8 }

#[derive(Debug,PartialEq,Eq)]
pub enum Id3Value {
    /// Text frames, user text, comments, lyrics and URLs.
    Text { encoding:Encoding,language:Option<[u8;3]>,description:String,values:Vec<String> },
    Picture { encoding:Encoding,mime:String,kind:u8,description:String,data:Vec<u8> },
    Object { encoding:Encoding,mime:String,filename:String,description:String,data:Vec<u8> },
    /// Counter bytes are big-endian and may be wider than u64.
    Counter(Vec<u8>),
    Popularity { email:String,rating:u8,counter:Vec<u8> },
    Binary(Vec<u8>),
}

impl Id3Value {
    pub fn text(encoding:Encoding,value:&str) -> Self {
        Self::Text { encoding,language:None,description:String::new(),values:vec![value.to_owned()] }
    }
}

#[derive(Debug)]
pub struct Id3Frame {
    pub id:String,pub flags:[u8;2],range:Range<usize>,
}
pub struct Id3Tag<'a> {
    file:&'a [u8],start:usize,body:Cow<'a,[u8]>,end:usize,frames:Vec<Id3Frame>,
    extended:usize,crc:Option<usize>,padding:usize,restrictions:Option<u8>,
}

fn take<'a>(data:&mut &'a [u8],n:usize) -> R<&'a [u8]> {
    let (p,q) = data.split_at_checked(n).ok_or_else(|| bad("truncated ID3 field"))?;
    *data = q;
    Ok(p)
}
fn escape(bytes:&[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i,&b) in bytes.iter().enumerate() {
        out.push(b);
        if b==255 && bytes.get(i+1).is_none_or(|&x| x==0 || x>=224) { out.push(0); }
    }
    out
}
fn unescape(mut p:&[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some((&x,rest)) = p.split_first() {
        out.push(x);
        p = if x==255 && rest.first()==Some(&0) { &rest[1..] } else { rest };
    }
    out
}
fn valid_id(b:&[u8]) -> bool { b.iter().all(|x| x.is_ascii_uppercase() || x.is_ascii_digit()) }
fn latin(bytes:&[u8]) -> String { bytes.iter().map(|&x| char::from(x)).collect() }
fn until<'a>(data:&mut &'a [u8],width:usize,required:bool) -> R<&'a [u8]> {
    if let Some(i) = data.chunks_exact(width).position(|p| p.iter().all(|&x| x==0)) {
        let s = take(data,i*width)?;
        take(data,width)?;
        Ok(s)
    } else if required { Err(bad("missing ID3 string terminator")) }
    else { Ok(std::mem::take(data)) }
}

struct TextReader { code:u8,order:Option<bool> }
impl TextReader {
    fn new(data:&mut &[u8],version:u8) -> R<Self> {
        let code = take(data,1)?[0];
        if code>3 || (code>1 && version<4) { return Err(bad("unknown ID3 text encoding for tag version")); }
        Ok(Self { code,order:None })
    }
    fn encoding(&self) -> Encoding {
        match self.code {
            0 => Encoding::Latin1,
            1 if self.order==Some(false) => Encoding::Utf16Be,
            1 => Encoding::Utf16Le,
            2 => Encoding::Utf16BeNoBom,
            _ => Encoding::Utf8,
        }
    }
    fn string(&mut self,p:&mut &[u8],required:bool) -> R<String> {
        let mut s = until(p,if matches!(self.code,1|2) { 2 } else { 1 },required)?;
        match self.code {
            0 => Ok(latin(s)),
            3 => String::from_utf8(s.to_vec()).map_err(|_| bad("invalid ID3 UTF-8")),
            _ => {
                if s.len()%2!=0 { return Err(bad("odd UTF-16 byte count")); }
                if s.is_empty() { return Ok(String::new()); }
                let le = if self.code==1 {
                    if matches!(s[..2],[255,254]|[254,255]) {
                        let order = s[0]==255;
                        if self.order.is_some_and(|v| v!=order) { return Err(bad("mixed ID3 UTF-16 byte orders")); }
                        self.order = Some(order);
                        s = &s[2..];
                    }
                    self.order.ok_or_else(|| bad("missing ID3 UTF-16 byte order mark"))?
                } else { false };
                char::decode_utf16(s.chunks_exact(2).map(|p| {
                    if le { u16::from_le_bytes([p[0],p[1]]) } else { u16::from_be_bytes([p[0],p[1]]) }
                })).collect::<Result<_,_>>().map_err(|_| bad("unpaired ID3 UTF-16 surrogate"))
            },
        }
    }
}

fn text_kind(id:&str) -> bool {
    id.starts_with(['T','W']) || matches!(id,"COM"|"COMM"|"ULT"|"USLT"|"USER"|"IPLS"|"IPL")
}
fn language(id:&str) -> bool { matches!(id,"COM"|"COMM"|"USLT"|"ULT"|"USER") }
fn described(id:&str) -> bool { matches!(id,"TXX"|"TXXX"|"WXX"|"WXXX"|"COM"|"COMM"|"ULT"|"USLT") }

fn decode(id:&str,version:u8,mut p:&[u8]) -> R<Id3Value> {
    use Id3Value::*;
    if p.is_empty() { return Err(bad("empty ID3 payload")); }
    if id.starts_with('W') && !described(id) {
        return Ok(Id3Value::text(Encoding::Latin1,&latin(p.strip_suffix(&[0]).unwrap_or(p))));
    }
    if text_kind(id) {
        let mut reader = TextReader::new(&mut p,version)?;
        let lang = if language(id) { Some(take(&mut p,3)?.try_into().unwrap()) } else { None };
        let description = if described(id) { reader.string(&mut p,true)? } else { String::new() };
        let mut values = Vec::new();
        if id.starts_with('W') { values.push(latin(p.strip_suffix(&[0]).unwrap_or(p))); }
        else {
            loop {
                if values.len()==65536 { return Err(no("too many ID3 text values")); }
                values.push(reader.string(&mut p,false)?);
                if p.is_empty() { break; }
            }
        }
        return Ok(Text { encoding:reader.encoding(),language:lang,description,values });
    }
    match id {
        "PIC"|"APIC" => {
            let mut reader = TextReader::new(&mut p,version)?;
            let mime = if version==2 {
                match take(&mut p,3)? { b"PNG"=>"image/png".into(),b"JPG"=>"image/jpeg".into(),x=>latin(x) }
            } else { latin(until(&mut p,1,true)?) };
            let kind = take(&mut p,1)?[0];
            let description = reader.string(&mut p,true)?;
            if p.is_empty() { return Err(bad("missing ID3 picture data")); }
            Ok(Picture { encoding:reader.encoding(),mime,kind,description,data:p.to_vec() })
        },
        "GEO"|"GEOB" => {
            let mut reader = TextReader::new(&mut p,version)?;
            let mime = latin(until(&mut p,1,true)?);
            let filename = reader.string(&mut p,true)?;
            let description = reader.string(&mut p,true)?;
            Ok(Object { encoding:reader.encoding(),mime,filename,description,data:p.to_vec() })
        },
        "CNT"|"PCNT" if p.len()>=4 => Ok(Counter(p.to_vec())),
        "CNT"|"PCNT" => Err(bad("short ID3 play counter")),
        "POP"|"POPM" => {
            let email = latin(until(&mut p,1,true)?);
            let rating = take(&mut p,1)?[0];
            if !p.is_empty() && p.len()<4 { return Err(bad("short POPM counter")); }
            Ok(Popularity { email,rating,counter:p.to_vec() })
        },
        _ => Ok(Binary(p.to_vec())),
    }
}

impl Encoding {
    fn marker(self,version:u8) -> R<u8> {
        match self {
            Self::Latin1 => Ok(0),
            Self::Utf16Le|Self::Utf16Be => Ok(1),
            Self::Utf16BeNoBom if version==4 => Ok(2),
            Self::Utf8 if version==4 => Ok(3),
            _ => Err(bad("encoding requires ID3v2.4")),
        }
    }
    fn put(self,out:&mut Vec<u8>,s:&str,end:bool) -> R<()> {
        if s.contains('\0') || s.len()>LIMIT || out.len()>LIMIT-s.len() { return Err(bad("invalid ID3 string")); }
        match self {
            Self::Latin1 => {
                for c in s.chars() { out.push(u8::try_from(c).map_err(|_| bad("text outside Latin-1"))?); }
            },
            Self::Utf8 => out.extend(s.as_bytes()),
            _ => {
                let le = self==Self::Utf16Le;
                if self!=Self::Utf16BeNoBom { out.extend(if le { [255,254] } else { [254,255] }); }
                for c in s.encode_utf16() { out.extend(if le { c.to_le_bytes() } else { c.to_be_bytes() }); }
                if end { out.push(0); }
            },
        }
        if end { out.push(0); }
        Ok(())
    }
}

fn encode(id:&str,version:u8,value:&Id3Value) -> R<Vec<u8>> {
    use Id3Value::*;
    let mut p = Vec::new();
    let latin = Encoding::Latin1;
    match value {
        Text { encoding,language:lang,description,values } if text_kind(id) => {
            if values.is_empty() || lang.is_some()!=language(id) || (!described(id) && !description.is_empty()) ||
                (id.starts_with('W') && values.len()!=1) { return Err(bad("wrong text fields for frame ID")); }
            if !id.starts_with('W') || described(id) { p.push(encoding.marker(version)?); }
            if let Some(v) = lang { p.extend(v); }
            if described(id) { encoding.put(&mut p,description,true)?; }
            let enc = if id.starts_with('W') { latin } else { *encoding };
            for (i,s) in values.iter().enumerate() { enc.put(&mut p,s,i+1<values.len())?; }
        },
        Picture { encoding,mime,kind,description,data } if matches!(id,"PIC"|"APIC") && !data.is_empty() => {
            p.push(encoding.marker(version)?);
            if version==2 {
                let code = match mime.as_str() { "image/png"=>"PNG","image/jpeg"=>"JPG",s=>s };
                if code.len()!=3 || !code.is_ascii() { return Err(bad("expected three-byte PIC format")); }
                p.extend(code.as_bytes());
            } else { latin.put(&mut p,mime,true)?; }
            p.push(*kind);
            encoding.put(&mut p,description,true)?;
            p.extend(data);
        },
        Object { encoding,mime,filename,description,data } if matches!(id,"GEO"|"GEOB") => {
            p.push(encoding.marker(version)?);
            latin.put(&mut p,mime,true)?;
            encoding.put(&mut p,filename,true)?;
            encoding.put(&mut p,description,true)?;
            p.extend(data);
        },
        Counter(b) if matches!(id,"CNT"|"PCNT") => p.extend(b),
        Popularity { email,rating,counter } if matches!(id,"POP"|"POPM") => {
            latin.put(&mut p,email,true)?;
            p.push(*rating);
            p.extend(counter);
        },
        Binary(b) => p.extend(b),
        _ => return Err(bad("ID3 value does not match frame ID")),
    }
    if p.is_empty() || p.len()>LIMIT { return Err(bad("ID3 frame size")); }
    if !matches!(value,Binary(_)) && decode(id,version,&p)?!=*value { return Err(bad("ambiguous ID3 encoding")); }
    Ok(p)
}

fn checksum(version:u8,crc:u32) -> Vec<u8> {
    if version==3 { crc.to_be_bytes().to_vec() }
    else { [28,21,14,7,0].map(|k| ((crc>>k)&127) as u8).to_vec() }
}

impl<'a> Id3Tag<'a> {
    /// Parse the leading tag, or an appended tag with a v2.4 footer.
    pub fn read(file:&'a [u8]) -> R<Self> {
        let start = if file.starts_with(b"ID3") { 0 } else {
            let end = if file.len()>=128 && file[file.len()-128..].starts_with(b"TAG") { file.len()-128 } else { file.len() };
            if end<20 || !file[end-10..].starts_with(b"3DI") { return Err(bad("no ID3v2 tag")); }
            (end-20).checked_sub(sync(&file[end-4..end])?).ok_or_else(|| bad("invalid appended ID3 tag length"))?
        };
        let input = &file[start..];
        if input.len()<10 || !input.starts_with(b"ID3") || input[4]==255 { return Err(bad("invalid ID3 header")); }
        let v = input[3];
        let flags = input[5];
        if !(2..=4).contains(&v) || flags&(255>>v)!=0 { return Err(bad("invalid ID3 version or flags")); }
        if v==2 && flags&64!=0 { return Err(no("ID3v2.2 assigns no compression format")); }
        let len = sync(&input[6..10])?;
        if len>LIMIT { return Err(no("ID3 tag exceeds 16 MiB")); }
        let footer = v==4 && flags&16!=0;
        let end = 10+len+10*usize::from(footer);
        if input.len()<end || (start!=0 && !footer) { return Err(bad("truncated ID3 tag")); }
        if footer && (&input[len+10..len+13]!=b"3DI" || input[len+13..end]!=input[3..10]) {
            return Err(bad("ID3 footer disagrees with header"));
        }
        let stored = &input[10..len+10];
        let body:Cow<'_,[u8]> = if v<4 && flags&128!=0 { Cow::Owned(unescape(stored)) } else { Cow::Borrowed(stored) };
        let mut extended = 0;
        let mut crc = None;
        let mut restrictions = None;
        if flags&64!=0 {
            if body.len()<6 { return Err(bad("short ID3 extended header")); }
            if v==3 {
                if !matches!(body[4],0|128) || body[5]!=0 { return Err(bad("unknown ID3v2.3 extended flags")); }
                if body[4]==128 { crc = Some(10); }
                extended = if crc.is_some() { 14 } else { 10 };
                if word(&body)!=extended-4 || body.len()<extended { return Err(bad("invalid ID3v2.3 extended header size")); }
            } else {
                extended = sync(&body[..4])?;
                if !(6..=body.len()).contains(&extended) || body[4]!=1 || body[5]&!0x70!=0 {
                    return Err(bad("invalid ID3v2.4 extended header"));
                }
                let mut rest = &body[6..extended];
                for (mask,len) in [(64,0),(32,5),(16,1)] {
                    if body[5]&mask==0 { continue; }
                    if take(&mut rest,1)?[0] as usize!=len { return Err(bad("ID3 extended flag length")); }
                    if mask==32 { crc = Some(extended-rest.len()); }
                    let b = take(&mut rest,len)?;
                    if mask==16 { restrictions = Some(b[0]); }
                }
                if !rest.is_empty() { return Err(bad("trailing ID3 extended data")); }
            }
        }
        let mut frames = Vec::new();
        let mut pos = extended;
        while pos<body.len() && body[pos]!=0 {
            if frames.len()>=65536 { return Err(no("too many ID3 frames")); }
            let h = if v==2 { 6 } else { 10 };
            let header = body.get(pos..pos+h).ok_or_else(|| bad("short ID3 frame header"))?;
            let id = &header[..if v==2 { 3 } else { 4 }];
            if !valid_id(id) { return Err(bad("invalid ID3 frame ID")); }
            let (n,f) = match v {
                2 => (word(&header[2..])&0xffffff,[0,0]),
                3 => (word(&header[4..]),[header[8],header[9]]),
                _ => (sync(&header[4..8])?,[header[8],header[9]]),
            };
            if n==0 || n>body.len()-pos-h { return Err(bad("invalid ID3 frame extent")); }
            let next = pos+h+n;
            frames.push(Id3Frame { id:latin(id),flags:f,range:pos..next });
            pos = next;
        }
        let padding = body.len()-pos;
        if (footer && padding!=0) || body[pos..].iter().any(|&x| x!=0) ||
            (v==3 && extended>0 && word(&body[6..])!=padding) { return Err(bad("invalid ID3 padding")); }
        if let Some(index) = crc {
            let expected = checksum(v,crc32(&body[extended..if v==3 { pos } else { body.len() }]));
            if body[index..index+expected.len()]!=expected { return Err(bad("ID3 extended CRC mismatch")); }
        }
        Ok(Self { file,start,body,end:start+end,frames,extended,crc,padding,restrictions })
    }

    pub fn version(&self) -> u8 { self.file[self.start+3] }
    pub fn frames(&self) -> &[Id3Frame] { &self.frames }
    pub fn extent(&self) -> Range<usize> { self.start..self.end }
    pub fn find(&self,id:&str) -> Option<usize> { self.frames.iter().position(|f| f.id==id) }
    /// Includes the frame header. Whole-tag unsynchronisation has been undone.
    pub fn raw(&self,i:usize) -> R<&[u8]> {
        let f = self.frames.get(i).ok_or_else(|| bad("ID3 index out of range"))?;
        Ok(&self.body[f.range.clone()])
    }
    fn flags(&self) -> u8 { self.file[self.start+5] }
    fn parts(&self,i:usize) -> R<Parts> {
        let raw = self.raw(i)?;
        let version = self.version();
        let mut p = &raw[if version==2 { 6 } else { 10 }..];
        let flags = self.frames[i].flags[1];
        if (version==3 && flags&31!=0) || (version==4 && flags&!0x4f!=0) {
            return Err(no("unknown ID3 frame format flag"));
        }
        let unsync = version==4 && (flags&2!=0 || self.flags()&128!=0);
        let data;
        if unsync { data = unescape(p); p = &data; }
        let compressed = (version==3 && flags&128!=0) || (version==4 && flags&8!=0);
        if (version==3 && flags&64!=0) || (version==4 && flags&4!=0) {
            return Err(no("ID3 frame requires a registered private encryption method"));
        }
        let mut length = None;
        if version==3 && compressed { length = Some(word(take(&mut p,4)?)); }
        let group = if (version==3 && flags&32!=0) || (version==4 && flags&64!=0) {
            Some(take(&mut p,1)?[0])
        } else { None };
        if version==4 && flags&1!=0 { length = Some(sync(take(&mut p,4)?)?); }
        let bytes = if compressed {
            let n = length.ok_or_else(|| bad("compressed ID3 frame without data length"))?;
            inflate(p,n.min(LIMIT))?
        } else { p.to_vec() };
        if length.is_some_and(|n| n!=bytes.len()) { return Err(bad("wrong ID3 data length indicator")); }
        Ok(Parts { bytes,compressed,group,unsync,length:length.is_some() })
    }
    pub fn value(&self,index:usize) -> R<Id3Value> {
        let parts = self.parts(index)?;
        decode(&self.frames[index].id,self.version(),&parts.bytes)
    }

    fn frame(&self,id:&str,flags:[u8;2],mut parts:Parts,value:&Id3Value) -> R<Vec<u8>> {
        let v = self.version();
        if id.len()!=if v==2 { 3 } else { 4 } || !valid_id(id.as_bytes()) { return Err(bad("invalid frame ID for ID3 version")); }
        parts.bytes = encode(id,v,value)?;
        if let Some(r) = self.restrictions { check_restrictions(r,id,value)?; }
        let n = parts.bytes.len();
        let mut content = Vec::new();
        if v==3 && parts.length { content.extend((n as u32).to_be_bytes()); }
        if let Some(group) = parts.group { content.push(group); }
        if v==4 && parts.length { content.extend(size(n)); }
        if parts.compressed { content.extend(zlib_store(&parts.bytes)); }
        else { content.extend(parts.bytes); }
        if parts.unsync { content = escape(&content); }
        let len = content.len();
        if len>LIMIT || (v==2 && len>=1<<24) { return Err(no("ID3 payload too large")); }
        let mut out = id.as_bytes().to_vec();
        match v {
            2 => out.extend(&(len as u32).to_be_bytes()[1..]),
            3 => out.extend((len as u32).to_be_bytes()),
            _ => out.extend(size(len)),
        }
        if v!=2 { out.extend(flags); }
        out.extend(content);
        Ok(out)
    }

    fn splice(&self,range:Range<usize>,new:&[u8],count:usize) -> R<Vec<u8>> {
        let mut out = self.file[..self.start].to_vec();
        if count!=0 {
            let v = self.version();
            let flags = self.flags();
            let mut body = self.body[..range.start].to_vec();
            body.extend(new);
            body.extend(&self.body[range.end..]);
            if let Some(i) = self.crc {
                let end = if v==3 { body.len()-self.padding } else { body.len() };
                let bytes = checksum(v,crc32(&body[self.extended..end]));
                body[i..i+bytes.len()].copy_from_slice(&bytes);
            }
            if v<4 && flags&128!=0 { body = escape(&body); }
            let footer = v==4 && flags&16!=0;
            if body.len()>LIMIT || count>65536 { return Err(no("ID3 edit exceeds limits")); }
            if let Some(r) = self.restrictions {
                let k = usize::from(r>>6);
                if count>[128,64,32,32][k] || body.len()+10+usize::from(footer)*10>[1<<20,128<<10,40<<10,4<<10][k] {
                    return Err(bad("ID3 tag size restriction"));
                }
            }
            let mut header = self.file[self.start..self.start+10].to_vec();
            header[6..].copy_from_slice(&size(body.len()));
            out.extend(&header);
            out.extend(body);
            if footer { header[..3].copy_from_slice(b"3DI"); out.extend(header); }
        }
        out.extend(&self.file[self.end..]);
        Ok(out)
    }

    /// Replace one identified frame or remove it. Removing the final
    /// frame removes the entire tag, preserving the media on either side.
    pub fn edit(&self,index:usize,replacement:Option<&Id3Value>) -> R<Vec<u8>> {
        let frame = self.frames.get(index).ok_or_else(|| bad("ID3 index out of range"))?;
        if let Some(value) = replacement {
            let mut flags = frame.flags;
            flags[0]&=match self.version() { 3=>0xc0,4=>0x60,_=>0 };
            let data = self.frame(&frame.id,flags,self.parts(index)?,value)?;
            self.splice(frame.range.clone(),&data,self.frames.len())
        } else { self.splice(frame.range.clone(),&[],self.frames.len()-1) }
    }
    pub fn append(&self,id:&str,value:&Id3Value) -> R<Vec<u8>> {
        let unsync = self.version()==4 && self.flags()&128!=0;
        let frame = self.frame(id,[0,if unsync { 2 } else { 0 }],Parts { unsync,..Default::default() },value)?;
        let pos = self.body.len()-self.padding;
        self.splice(pos..pos,&frame,self.frames.len()+1)
    }
}

#[derive(Default)]
struct Parts { bytes:Vec<u8>,compressed:bool,group:Option<u8>,unsync:bool,length:bool }

fn check_restrictions(r:u8,id:&str,value:&Id3Value) -> R<()> {
    let strings = |encoding:Encoding,n:usize| {
        if (r&32!=0 && !matches!(encoding,Encoding::Latin1|Encoding::Utf8)) ||
            n>[usize::MAX,1024,128,30][usize::from(r>>3&3)] {
            Err(bad("ID3 text restriction"))
        } else { Ok(()) }
    };
    match value {
        Id3Value::Text { encoding,description,values,.. } =>
            strings(*encoding,description.chars().count()+values.iter().map(|s| s.chars().count()).sum::<usize>()),
        Id3Value::Object { encoding,filename,description,.. } =>
            strings(*encoding,description.chars().count()+filename.chars().count()),
        Id3Value::Picture { encoding,mime,description,data,kind } => {
            strings(*encoding,description.chars().count())?;
            if r&4!=0 && !matches!(mime.as_str(),"image/png"|"image/jpeg") { return Err(bad("ID3 image type restriction")); }
            if r&3!=0 {
                let (w,h) = dimensions(data).ok_or_else(|| bad("cannot verify restricted image dimensions"))?;
                let ok = match r&3 {
                    1 => w.max(h)<=256,
                    2 => w.max(h)<=64,
                    _ if *kind==1 => (w,h)==(32,32),
                    _ => (w,h)==(64,64),
                };
                if !ok || w.min(h)==0 { return Err(bad("ID3 image size restriction")); }
            }
            Ok(())
        },
        Id3Value::Binary(_) if text_kind(id) || matches!(id,"APIC"|"GEOB") => Err(bad("expected typed ID3 value for restricted tag")),
        _ => Ok(()),
    }
}

fn dimensions(p:&[u8]) -> Option<(usize,usize)> {
    if p.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && p.len()>=24 {
        return Some((word(&p[16..]),word(&p[20..])));
    }
    let mut rest = p.strip_prefix(&[255,216])?;
    while rest.first()==Some(&255) {
        rest = &rest[1..];
        if rest.first()==Some(&255) { continue; }
        let kind = *rest.first()?;
        if kind==218 || kind==217 || rest.len()<3 { return None; }
        let len = u16::from_be_bytes([rest[1],rest[2]]) as usize;
        let block = rest.get(1..1+len)?;
        if len<2 { return None; }
        if matches!(kind,192..=195|197..=199|201..=203|205..=207) && len>=7 {
            return Some((u16::from_be_bytes([block[5],block[6]]) as usize,u16::from_be_bytes([block[3],block[4]]) as usize));
        }
        rest = &rest[1+len..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_text_encoding_and_tag_version() {
        for v in 2..=4 {
            let mut empty = b"ID3\x04\0\0\0\0\0\0".to_vec();
            empty[3] = v;
            empty.extend(b"media");
            let title = if v==2 { "TT2" } else { "TIT2" };
            let id = if v==2 { "COM" } else { "COMM" };
            for encoding in [Encoding::Latin1,Encoding::Utf16Le,Encoding::Utf16Be,Encoding::Utf16BeNoBom,Encoding::Utf8] {
                let s = if encoding==Encoding::Latin1 { "áÿ" } else { "試験 🐈" };
                let value = Id3Value::Text { encoding,description:"test".into(),language:Some(*b"und"),values:vec![s.into()] };
                let file = Id3Tag::read(&empty).unwrap().append(id,&value);
                if v<4 && matches!(encoding,Encoding::Utf16BeNoBom|Encoding::Utf8) {
                    assert!(file.is_err());
                    continue;
                }
                let file = file.unwrap();
                let a = Id3Tag::read(&file).unwrap();
                assert_eq!(a.value(0).unwrap(),value);
                let b = a.append(title,&Id3Value::text(encoding,s)).unwrap();
                let tag = Id3Tag::read(&b).unwrap();
                let c = tag.edit(1,Some(&Id3Value::text(encoding,"More"))).unwrap();
                let changed = Id3Tag::read(&c).unwrap();
                assert_eq!(a.raw(0).unwrap(),changed.raw(0).unwrap());
                assert_eq!(changed.edit(1,None).unwrap(),file);
                assert_eq!(a.edit(0,None).unwrap(),b"media");
                assert_eq!(tag.value(1).unwrap(),Id3Value::text(encoding,s));
            }
        }
    }
}
