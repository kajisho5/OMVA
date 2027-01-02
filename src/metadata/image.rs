//! Embedding rules for JPEG markers, PNG chunks and RIFF WebP.
//! Copy every other byte, including the compressed image data.
use super::{R,bad,no,word,atom,crc32,LIMIT,profile::md5,compression::{inflate,zlib_store},Exif,Icc,Xmp,Id3Tag,Id3Value};
use std::collections::BTreeMap;
use std::ops::Range;

const XMP:&[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const EXT:&[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const ICC:&[u8] = b"ICC_PROFILE\0";
const PNG:&[u8] = b"\x89PNG\r\n\x1a\n";
const TEXT:&[u8] = b"XML:com.adobe.xmp\0";
const C2PA:&[u8] = &[216,254,195,214,27,14,72,60,146,151,88,40,135,126,196,129];

#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum RecordKind { Exif,Xmp,ExtendedXmp,Icc,C2pa }
use RecordKind::{C2pa,ExtendedXmp};
#[derive(Debug)]
pub struct Record { pub kind:RecordKind,pub data:Vec<u8>,ranges:Vec<Range<usize>> }
pub struct ImageMetadata<'a> { file:&'a [u8],records:Vec<Record>,vp8x:Option<usize> }

fn le(p:&[u8]) -> usize { u32::from_le_bytes(p[..4].try_into().unwrap()) as usize }
fn guid(b:&[u8]) -> String { md5(b).iter().map(|x| format!("{x:02X}")).collect() }

fn add(out:&mut Vec<Record>,kind:RecordKind,data:&[u8],ranges:Vec<Range<usize>>) -> R<()> {
    if data.len()>LIMIT || out.len()>=64 || out.iter().map(|r| r.data.len()).sum::<usize>()+data.len()>LIMIT*2 {
        return Err(no("embedded metadata size or count limit"));
    }
    out.push(Record { kind,data:data.to_vec(),ranges });
    Ok(())
}

type Fragments<'a> = BTreeMap<usize,(&'a [u8],Range<usize>)>;
fn jpeg(file:&[u8],out:&mut Vec<Record>) -> R<()> {
    let mut icc = Fragments::new();
    let mut ext = Fragments::new();
    let mut groups:BTreeMap<u16,Fragments<'_>> = BTreeMap::new();
    let mut icc_count = None;
    let mut xmp_id = None;
    let mut pos = 2;
    let mut fragments = 0;
    while pos<file.len() {
        if file[pos]!=255 { return Err(bad("expected JPEG marker")); }
        while file.get(pos+1)==Some(&255) { pos+=1; }
        let code = *file.get(pos+1).ok_or_else(|| bad("short JPEG marker"))?;
        if matches!(code,217|218) { break; }
        if matches!(code,1|208..=215) { pos+=2; continue; }
        if file.len()-pos<4 { return Err(bad("short JPEG marker length")); }
        let len = u16::from_be_bytes([file[pos+2],file[pos+3]]) as usize;
        if len<2 || len>file.len()-pos-2 { return Err(bad("invalid JPEG marker extent")); }
        let end = pos+2+len;
        let range = pos..end;
        let p = &file[pos+4..end];
        match code {
            225 if p.starts_with(b"Exif\0\0") => add(out,RecordKind::Exif,p,vec![range])?,
            225 if p.starts_with(XMP) => add(out,RecordKind::Xmp,&p[XMP.len()..],vec![range])?,
            225 if p.starts_with(EXT) => {
                let b = &p[EXT.len()..];
                if b.len()<41 { return Err(bad("short extended XMP segment")); }
                let id = (&b[..32],word(&b[32..]));
                if xmp_id.replace(id).is_some_and(|v| v!=id) || ext.insert(word(&b[36..]),(&b[40..],range)).is_some() {
                    return Err(bad("inconsistent extended XMP fragments"));
                }
                fragments+=1;
            },
            226 if p.starts_with(ICC) => {
                let b = &p[ICC.len()..];
                if b.len()<3 || b[0]==0 || b[1]<b[0] || icc_count.replace(b[1]).is_some_and(|x| x!=b[1]) ||
                    icc.insert(b[0] as usize,(&b[2..],range)).is_some() { return Err(bad("invalid ICC fragment index")); }
            },
            235 if p.starts_with(b"JP") && p.len()>=16 && &p[12..16]==b"jumb" => {
                let id = u16::from_be_bytes([p[2],p[3]]);
                if groups.entry(id).or_default().insert(word(&p[4..]),(&p[8..],range)).is_some() {
                    return Err(bad("duplicate APP11 fragment"));
                }
                fragments+=1;
            },
            _ => (),
        }
        if fragments>8192 { return Err(no("too many APP fragments")); }
        pos = end;
    }
    if let Some(n) = icc_count {
        if n as usize!=icc.len() { return Err(bad("missing ICC fragment")); }
        let (bytes,ranges) = join(icc,RecordKind::Icc)?;
        add(out,RecordKind::Icc,&bytes,ranges)?;
    }
    if let Some((id,n)) = xmp_id {
        let (bytes,ranges) = join(ext,ExtendedXmp)?;
        if n!=bytes.len() || guid(&bytes).as_bytes()!=id { return Err(bad("extended XMP length or GUID mismatch")); }
        add(out,ExtendedXmp,&bytes,ranges)?;
    }
    for pieces in groups.into_values() {
        let (bytes,ranges) = join(pieces,C2pa)?;
        let mut rest = bytes.as_slice();
        let top = atom(&mut rest)?;
        let mut inner = top.body;
        let d = atom(&mut inner)?;
        if &d.kind==b"jumd" && d.body.starts_with(b"c2pa") {
            if !rest.is_empty() { return Err(bad("trailing C2PA JPEG payload")); }
            add(out,C2pa,&bytes,ranges)?;
        }
    }
    Ok(())
}

fn join(pieces:Fragments<'_>,kind:RecordKind) -> R<(Vec<u8>,Vec<Range<usize>>)> {
    let mut bytes = Vec::new();
    let mut ranges = Vec::new();
    for (i,(index,(mut b,r))) in pieces.into_iter().enumerate() {
        let expected = if kind==ExtendedXmp { bytes.len() } else { i+1 };
        if index!=expected { return Err(bad("gap between image metadata fragments")); }
        if kind==C2pa && i>0 {
            let n = if word(b)==1 { 16 } else { 8 };
            if b.len()<n || !bytes.starts_with(&b[..n]) { return Err(bad("inconsistent APP11 box headers")); }
            b = &b[n..];
        }
        if bytes.len()+b.len()>LIMIT { return Err(no("large JPEG metadata record")); }
        bytes.extend(b);
        ranges.push(r);
    }
    Ok((bytes,ranges))
}

fn png(file:&[u8],out:&mut Vec<Record>) -> R<()> {
    let mut pos = 8;
    while file.len()-pos>=12 {
        let n = word(&file[pos..]);
        if n>file.len()-pos-12 { return Err(bad("invalid PNG chunk size")); }
        let end = pos+12+n;
        let p = &file[pos+8..end-4];
        let range = vec![pos..end];
        if crc32(&file[pos+4..end-4]) as usize!=word(&file[end-4..]) { return Err(bad("PNG CRC mismatch")); }
        match &file[pos+4..pos+8] {
            b"eXIf" => add(out,RecordKind::Exif,p,range)?,
            b"caBX" => add(out,C2pa,p,range)?,
            b"iCCP" => {
                let k = p.iter().position(|&x| x==0).ok_or_else(|| bad("invalid ICC profile name"))?;
                if !(1..=79).contains(&k) || p.get(k+1)!=Some(&0) { return Err(bad("invalid iCCP compression")); }
                add(out,RecordKind::Icc,&inflate(&p[k+2..],LIMIT)?,range)?;
            },
            b"iTXt" if p.starts_with(TEXT) => {
                let suffix = &p[TEXT.len()..];
                if suffix.len()<4 || suffix[0]>1 || suffix[1]!=0 { return Err(bad("invalid XMP iTXt header")); }
                let mut rest = &suffix[2..];
                for _ in 0..2 {
                    let k = rest.iter().position(|&x| x==0).ok_or_else(|| bad("invalid language fields in iTXt"))?;
                    rest = &rest[k+1..];
                }
                if suffix[0]==0 { add(out,RecordKind::Xmp,rest,range)?; }
                else { add(out,RecordKind::Xmp,&inflate(rest,LIMIT)?,range)?; }
            },
            b"IEND" if n==0 => return Ok(()),
            _ => (),
        }
        pos = end;
    }
    Err(bad("missing PNG IEND"))
}

fn riff(file:&[u8],out:&mut Vec<Record>) -> R<Option<usize>> {
    let len = le(&file[4..]);
    if len<4 || len>file.len()-8 { return Err(bad("invalid RIFF extent")); }
    let mut pos = 12;
    let mut flags = None;
    while pos<len+8 {
        if pos>len { return Err(bad("short RIFF chunk header")); }
        let n = le(&file[pos+4..]);
        if n>len-pos || n%2>len-pos-n { return Err(bad("RIFF chunk outside parent")); }
        let end = pos+n+8;
        let tag = &file[pos..pos+4];
        let value = match tag {
            b"ICCP" => Some(RecordKind::Icc),b"EXIF" => Some(RecordKind::Exif),b"XMP " => Some(RecordKind::Xmp),
            b"C2PA" => Some(C2pa),b"VP8X" if n==10 => { flags = Some(pos+8); None },
            _ => None,
        };
        if let Some(kind) = value { add(out,kind,&file[pos+8..end],vec![pos..end+n%2])?; }
        pos = end+n%2;
    }
    Ok(flags)
}

fn segment(out:&mut Vec<u8>,id:u8,pieces:&[&[u8]]) -> R<()> {
    let len = 2+pieces.iter().map(|p| p.len()).sum::<usize>();
    if len>65535 { return Err(no("JPEG metadata segment exceeds 65535 bytes")); }
    out.extend([255,id]);
    out.extend((len as u16).to_be_bytes());
    for p in pieces { out.extend(*p); }
    Ok(())
}
fn wrap(file:&[u8],kind:RecordKind,bytes:&[u8]) -> R<Vec<u8>> {
    if bytes.len()>LIMIT { return Err(no("oversized image metadata")); }
    match kind {
        RecordKind::Exif => { Exif::read(bytes)?; },
        RecordKind::Icc => { Icc::read(bytes)?; },
        RecordKind::Xmp|ExtendedXmp => { Xmp::read(bytes)?; },
        C2pa => return Err(no("use a signed manifest generation workflow")),
    }
    let mut out = Vec::new();
    let tiff = bytes.strip_prefix(b"Exif\0\0").unwrap_or(bytes);
    if file.starts_with(&[255,216]) {
        match kind {
            RecordKind::Exif => segment(&mut out,225,&[b"Exif\0\0",tiff])?,
            RecordKind::Icc => {
                let n = u8::try_from(bytes.len().div_ceil(65519)).map_err(|_| no("too many ICC segments"))?;
                for (i,part) in bytes.chunks(65519).enumerate() {
                    segment(&mut out,226,&[ICC,&[i as u8+1,n],part])?;
                }
            },
            RecordKind::Xmp if bytes.len()<=65533-XMP.len() => segment(&mut out,225,&[XMP,bytes])?,
            RecordKind::Xmp|ExtendedXmp => {
                let id = guid(bytes);
                if kind==RecordKind::Xmp {
                    let header = format!(r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:n="http://ns.adobe.com/xmp/note/" n:HasExtendedXMP="{id}"/></rdf:RDF>"#);
                    segment(&mut out,225,&[XMP,header.as_bytes()])?;
                }
                for (i,part) in bytes.chunks(65458).enumerate() {
                    segment(&mut out,225,&[EXT,id.as_bytes(),&(bytes.len() as u32).to_be_bytes(),&((i*65458) as u32).to_be_bytes(),part])?;
                }
            },
            _ => return Err(bad("invalid JPEG record")),
        }
    } else if file.starts_with(PNG) {
        let (code,p) = match kind {
            RecordKind::Exif => (b"eXIf",tiff.to_vec()),
            RecordKind::Icc => (b"iCCP",[&b"ICC\0\0"[..],&zlib_store(bytes)].concat()),
            _ => (b"iTXt",[TEXT,&[0;4],bytes].concat()),
        };
        out.extend((p.len() as u32).to_be_bytes());
        out.extend(code);
        out.extend(p);
        out.extend(crc32(&out[4..]).to_be_bytes());
    } else {
        let code = match kind { RecordKind::Icc=>b"ICCP",RecordKind::Exif=>b"EXIF",_=>b"XMP " };
        out.extend(code);
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
        if bytes.len()%2!=0 { out.push(0); }
    }
    Ok(out)
}

impl<'a> ImageMetadata<'a> {
    pub fn read(file:&'a [u8]) -> R<Self> {
        let mut records = Vec::new();
        let mut vp8x = None;
        if file.starts_with(PNG) { png(file,&mut records)?; }
        else if file.starts_with(&[255,216]) { jpeg(file,&mut records)?; }
        else if file.starts_with(b"RIFF") && file.len()>=12 && &file[8..12]==b"WEBP" {
            vp8x = riff(file,&mut records)?;
        } else { return Err(no("expected JPEG, PNG or WebP file")); }
        records.sort_by_key(|r| r.ranges.iter().map(|p| p.start).min());
        Ok(Self { file,records,vp8x })
    }
    pub fn records(&self) -> &[Record] { &self.records }
    pub fn find(&self,kind:RecordKind) -> Option<usize> { self.records.iter().position(|r| r.kind==kind) }

    /// Replace one extracted record or remove it. Altering an asset
    /// covered by an embedded manifest requires a new signed binding.
    pub fn edit(&self,index:usize,replacement:Option<&[u8]>) -> R<Vec<u8>> {
        let selected = self.records.get(index).ok_or_else(|| bad("unknown image metadata record"))?;
        if replacement==Some(&selected.data) { return Ok(self.file.to_vec()); }
        if self.find(C2pa).is_some() { return Err(no("editing a signed image needs provenance rebinding")); }
        let mut edits = Vec::new();
        let mut replace = |r:&Record,data:Option<&[u8]>| -> R<()> {
            let mut payload = if let Some(b) = data { wrap(self.file,r.kind,b)? } else { Vec::new() };
            let first = r.ranges.iter().map(|range| range.start).min();
            for range in &r.ranges {
                edits.push((range.clone(),if Some(range.start)==first { std::mem::take(&mut payload) } else { Vec::new() }));
            }
            Ok(())
        };
        replace(selected,replacement)?;
        if let Some(ext) = self.find(ExtendedXmp) {
            let id = guid(&self.records[ext].data);
            if index==ext {
                let standard = &self.records[self.find(RecordKind::Xmp).ok_or_else(|| bad("missing standard XMP packet"))?];
                let packet = Xmp::read(&standard.data)?;
                let field = packet.fields().iter().position(|f| f.namespace=="http://ns.adobe.com/xmp/note/" &&
                    f.local_name()=="HasExtendedXMP" && f.value.as_deref()==Some(&id)).ok_or_else(|| bad("extended XMP reference missing"))?;
                let updated = packet.edit(field,replacement.map(guid).as_deref())?;
                if XMP.len()+updated.len()>65533 { return Err(no("extended XMP reference does not fit APP1")); }
                replace(standard,Some(&updated))?;
            } else if selected.kind==RecordKind::Xmp {
                if let Some(data) = replacement {
                    if data.len()+XMP.len()>65533 || !Xmp::read(data)?.fields().iter().any(|f|
                        f.namespace=="http://ns.adobe.com/xmp/note/" && f.local_name()=="HasExtendedXMP" && f.value.as_deref()==Some(&id)) {
                        return Err(bad("edit would invalidate extended XMP reference"));
                    }
                } else { replace(&self.records[ext],None)?; }
            }
        }
        if self.file.starts_with(b"RIFF") && replacement.is_none() &&
            self.records.iter().filter(|r| r.kind==selected.kind).count()==1 {
            let pos = self.vp8x.ok_or_else(|| bad("metadata without WebP extended header"))?;
            let mask = match selected.kind { RecordKind::Icc=>32,RecordKind::Exif=>8,_=>4 };
            edits.push((pos..pos+1,vec![self.file[pos]&!mask]));
        }
        edits.sort_by_key(|x| x.0.start);
        let mut out = Vec::new();
        let mut pos = 0;
        for (r,p) in edits {
            out.extend(&self.file[pos..r.start]);
            out.extend(p);
            pos = r.end;
        }
        out.extend(&self.file[pos..]);
        if self.file.starts_with(b"RIFF") {
            let suffix = self.file.len()-8-le(&self.file[4..]);
            let n = u32::try_from(out.len()-suffix-8).map_err(|_| no("RIFF length overflow"))?;
            out[4..8].copy_from_slice(&n.to_le_bytes());
        }
        ImageMetadata::read(&out)?;
        Ok(out)
    }
}

/// Extract C2PA Manifest Stores from actual file structures. Do not scan
/// arbitrary payload bytes for UUIDs or assume that absence implies trust.
pub fn manifest_stores(file:&[u8]) -> R<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut budget = LIMIT*2;
    let mut push = |p:&[u8]| -> R<()> {
        if p.len()>budget || p.len()>LIMIT || out.len()>=128 { return Err(no("manifest store size limit")); }
        budget-=p.len();
        out.push(p.to_vec());
        Ok(())
    };
    if file.starts_with(PNG) || file.starts_with(&[255,216]) {
        for r in ImageMetadata::read(file)?.records {
            if r.kind==C2pa { push(&r.data)?; }
        }
    } else if file.starts_with(b"RIFF") && file.len()>=12 {
        let mut records = Vec::new();
        riff(file,&mut records)?;
        for r in records { if r.kind==C2pa { push(&r.data)?; } }
    } else if file.starts_with(b"II*\0") || file.starts_with(b"MM\0*") || file.starts_with(b"Exif\0\0") {
        for d in Exif::read(file)?.directories() {
            if let Some(f) = d.field(0xcd41) {
                if f.format!=7 { return Err(bad("invalid TIFF C2PA field type")); }
                push(f.bytes)?;
            }
        }
    } else if file.starts_with(b"ID3") {
        let tag = Id3Tag::read(file)?;
        let mut count = 0;
        for (i,f) in tag.frames().iter().enumerate() {
            if matches!(f.id.as_str(),"GEOB"|"GEO") {
                count+=1;
                if count>256 { return Err(no("too many embedded ID3 objects")); }
                if let Id3Value::Object { mime,data,.. } = tag.value(i)? {
                    if matches!(mime.as_str(),"application/c2pa"|"application/x-c2pa-manifest-store") { push(&data)?; }
                }
            }
        }
    } else {
        let mut rest = file;
        while !rest.is_empty() {
            let b = atom(&mut rest)?;
            if &b.kind==b"jumb" { push(b.all)?; }
            if &b.kind!=b"uuid" || !b.body.starts_with(C2PA) { continue; }
            if b.body.get(16..20)!=Some(&[0;4]) { return Err(bad("unsupported C2PA box version")); }
            let data = &b.body[20..];
            let n = data.iter().position(|&x| x==0).ok_or_else(|| bad("missing C2PA box purpose"))?;
            if matches!(&data[..n],b"manifest"|b"original"|b"update") {
                let mut store = data.get(n+9..).ok_or_else(|| bad("short C2PA Merkle offset"))?;
                let value = atom(&mut store)?;
                if &value.kind!=b"jumb" { return Err(bad("missing C2PA manifest superbox")); }
                push(value.all)?;
            }
        }
    }
    Ok(out)
}
