//! Length-changing edits preserve item siblings, locales and compressed samples.
use super::{R,bad,no,word,Atom,atom,LIMIT,ebml};
use std::ops::Range;

#[derive(Debug)]
pub enum MovieValue<'a> {
    Title(String),
    Picture { mime:&'a str,name:Option<&'a str>,bytes:&'a [u8] },
}

#[derive(Debug)]
pub struct MovieItem<'a> {
    pub value:MovieValue<'a>,
    pub offset:usize,
    pub locale:Option<u32>,
    slot:Slot<'a>,
}

#[derive(Debug)]
enum Slot<'a> {
    Apple { path:Vec<usize>,value:Range<usize>,remove:Range<usize>,parents:usize,format:u32 },
    Matroska(ebml::Slot<'a>),
}

pub struct MovieMetadata<'a> { file:&'a [u8],items:Vec<MovieItem<'a>>,budget:usize }

fn start(file:&[u8],part:&[u8]) -> usize { part.as_ptr() as usize-file.as_ptr() as usize }

fn text(data:&[u8],format:u32) -> R<String> {
    let s = match format {
        0|1|4 => std::str::from_utf8(data).map_err(|_| bad("invalid title UTF-8"))?.to_owned(),
        2|5 if data.len().is_multiple_of(2) => {
            let words = data.chunks_exact(2).map(|b| u16::from_be_bytes([b[0],b[1]]));
            char::decode_utf16(words).collect::<Result<String,_>>().map_err(|_| bad("invalid UTF-16 title"))?
        },
        _ => return Err(no("unknown QuickTime title encoding")),
    };
    Ok(s.trim_end_matches('\0').to_owned())
}

fn image_type(data:&[u8]) -> Option<(u32,&'static str)> {
    if data.starts_with(&[255,216,255]) { Some((13,"image/jpeg")) }
    else if data.starts_with(b"\x89PNG\r\n\x1a\n") { Some((14,"image/png")) }
    else if data.starts_with(b"BM") { Some((27,"image/bmp")) }
    else if data.starts_with(b"GIF8") { Some((12,"image/gif")) }
    else { None }
}

fn keys(data:&[u8]) -> R<Vec<&[u8]>> {
    if data.len()<8 { return Err(bad("short metadata key table")); }
    let mut list = vec![&[][..]];
    let mut p = &data[8..];
    for _ in 0..word(&data[4..]) {
        if list.len()>65536 { return Err(no("too many QuickTime metadata keys")); }
        let key = atom(&mut p)?;
        list.push(if key.kind==*b"mdta" { key.body } else { &[] });
    }
    Ok(list)
}

impl<'a> MovieMetadata<'a> {
    pub fn read(file:&'a [u8]) -> R<Self> {
        let mut m = Self { file,items:Vec::new(),budget:LIMIT };
        if file.starts_with(b"\x1aE\xdf\xa3") {
            ebml::read(file,&mut m)?;
        } else {
            m.scan(file,&mut Vec::new())?;
        }
        Ok(m)
    }

    pub fn items(&self) -> &[MovieItem<'a>] { &self.items }

    fn charge(&mut self,n:usize) -> R<()> {
        self.budget = self.budget.checked_sub(n).ok_or_else(|| no("movie metadata limit exceeded"))?;
        Ok(())
    }

    pub(super) fn matroska(&mut self,value:MovieValue<'a>,offset:usize,s:ebml::Slot<'a>) -> R<()> {
        self.charge(512+match &value { MovieValue::Title(t)=>t.len(),_=>0 })?;
        self.items.push(MovieItem { value,offset,locale:None,slot:Slot::Matroska(s) });
        Ok(())
    }

    fn scan(&mut self,mut p:&'a [u8],path:&mut Vec<usize>) -> R<()> {
        if path.len()>12 { return Err(bad("excessive movie metadata depth")); }
        let mut moov = false;
        while !p.is_empty() {
            if !path.is_empty() && p==[0;4] { break; }
            let a = atom(&mut p)?;
            path.push(start(self.file,a.all));
            match &a.kind {
                b"moov"|b"trak"|b"udta" => {
                    moov |= path.len()==1 && &a.kind==b"moov";
                    self.scan(a.body,path)?;
                },
                b"meta" => {
                    let data = a.body.strip_prefix(&[0;4]).unwrap_or(a.body);
                    let mut names = Vec::new();
                    let mut tail = data;
                    while !tail.is_empty() {
                        let k = atom(&mut tail)?;
                        if &k.kind==b"keys" { names = keys(k.body)?; }
                    }
                    let mut tail = data;
                    while !tail.is_empty() {
                        let list = atom(&mut tail)?;
                        if &list.kind==b"ilst" {
                            path.push(start(self.file,list.all));
                            self.list(list.body,path,&names)?;
                            path.pop();
                        }
                    }
                },
                b"\xa9nam"|b"name" if path.len()>1 => {
                    let classic = a.kind[0]==169;
                    let mut tail = a.body;
                    while !tail.is_empty() {
                        let first = start(self.file,tail);
                        let (bytes,locale) = if classic {
                            if tail.len()<4 { return Err(bad("short QuickTime title header")); }
                            let n = usize::from(u16::from_be_bytes([tail[0],tail[1]]));
                            let lang = u16::from_be_bytes([tail[2],tail[3]]);
                            let body = tail.get(4..4+n).ok_or_else(|| bad("truncated QuickTime title"))?;
                            tail = &tail[4+n..];
                            (body,Some(u32::from(lang)))
                        } else { (std::mem::take(&mut tail),None) };
                        self.charge(512+bytes.len())?;
                        let offset = start(self.file,bytes);
                        let end = offset+bytes.len();
                        let only = first==start(self.file,a.body) && tail.is_empty();
                        let slot = Slot::Apple { path:path.clone(),value:first..end,format:1,
                            remove:if only { start(self.file,a.all)..end } else { first..end },
                            parents:path.len()-usize::from(only) };
                        self.items.push(MovieItem { value:MovieValue::Title(text(bytes,1)?),offset,locale,slot });
                    }
                },
                _ => (),
            }
            path.pop();
        }
        if path.is_empty() && !moov { return Err(bad("movie has no moov box")); }
        Ok(())
    }

    fn list(&mut self,mut p:&'a [u8],path:&mut Vec<usize>,names:&[&[u8]]) -> R<()> {
        while !p.is_empty() {
            let item = atom(&mut p)?;
            let name = names.get(word(&item.kind)).copied().unwrap_or(&item.kind);
            let picture = match name {
                b"\xa9nam"|b"title"|b"com.apple.quicktime.title" => false,
                b"covr"|b"artwork"|b"com.apple.quicktime.artwork" => true,
                _ => continue,
            };
            path.push(start(self.file,item.all));
            let mut tail = item.body;
            while !tail.is_empty() {
                let data = atom(&mut tail)?;
                if data.kind!=*b"data" { continue; }
                let bytes = data.body.get(8..).ok_or_else(|| bad("short QuickTime metadata value"))?;
                let format = word(data.body) as u32;
                let locale = Some(word(&data.body[4..]) as u32);
                let offset = start(self.file,bytes);
                self.charge(512+if picture { 0 } else { bytes.len() })?;
                let value = if picture {
                    let mime = match format {
                        13=>"image/jpeg",14=>"image/png",27=>"image/bmp",12=>"image/gif",
                        _=>image_type(bytes).map_or("application/octet-stream",|(_,s)| s),
                    };
                    MovieValue::Picture { mime,name:None,bytes }
                } else { MovieValue::Title(text(bytes,format)?) };
                path.push(start(self.file,data.all));
                let only = data.all.len()==item.body.len();
                let end = offset+bytes.len();
                let remove = start(self.file,if only { item.all } else { data.all })..end;
                let slot = Slot::Apple { path:path.clone(),value:offset..end,remove,format,
                    parents:path.len()-1-usize::from(only) };
                self.items.push(MovieItem { value,offset,locale,slot });
                path.pop();
            }
            path.pop();
        }
        Ok(())
    }

    /// Pass None to remove this value. Indices refer to this exact input.
    pub fn edit_title(&self,i:usize,new:Option<&str>) -> R<Vec<u8>> {
        let Some(item @ MovieItem { value:MovieValue::Title(_),.. }) = self.items.get(i)
            else { return Err(bad("movie title index required")); };
        if new.is_some_and(|s| s.len()>LIMIT || s.contains('\0')) { return Err(bad("invalid replacement title")); }
        match &item.slot {
            Slot::Matroska(s) => s.edit(self.file,new.map(str::as_bytes)),
            Slot::Apple { value,format,.. } => {
                let mut b = Vec::new();
                if let Some(s) = new {
                    if value.start<item.offset {
                        let n = u16::try_from(s.len()).map_err(|_| no("QuickTime title exceeds 16 bits"))?;
                        b.extend(n.to_be_bytes());
                        b.extend(&self.file[value.start+2..item.offset]);
                    }
                    if matches!(format,2|5) { b.extend(s.encode_utf16().flat_map(u16::to_be_bytes)); }
                    else { b.extend(s.as_bytes()); }
                }
                self.patch(item,new.map(|_| b.as_slice()),None)
            },
        }
    }

    pub fn edit_picture(&self,i:usize,new:Option<&[u8]>) -> R<Vec<u8>> {
        let Some(item @ MovieItem { value:MovieValue::Picture { mime,.. },.. }) = self.items.get(i)
            else { return Err(bad("movie picture index required")); };
        if new.is_some_and(|s| s.len()>LIMIT || s.is_empty()) { return Err(bad("invalid replacement cover")); }
        let kind = new.and_then(image_type);
        match &item.slot {
            Slot::Matroska(s) => {
                if kind.is_some_and(|(_,m)| m!=*mime) { return Err(bad("replacement must match attachment media type")); }
                s.edit(self.file,new)
            },
            _ if new.is_some() && kind.is_none() => Err(no("unknown cover image type")),
            _ => self.patch(item,new,kind.map(|x| x.0)),
        }
    }

    fn patch(&self,item:&MovieItem,new:Option<&[u8]>,kind:Option<u32>) -> R<Vec<u8>> {
        let Slot::Apple { path,value,remove,parents,.. } = &item.slot else { return Err(bad("expected Apple metadata")); };
        let (span,count) = if new.is_some() { (value,path.len()) } else { (remove,*parents) };
        let data = new.unwrap_or_default();
        let delta = data.len() as i128-span.len() as i128;
        let mut out = Vec::new();
        out.try_reserve_exact(self.file.len()-span.len()+data.len()).map_err(|_| no("movie edit allocation failed"))?;
        out.extend(&self.file[..span.start]);
        out.extend(data);
        out.extend(&self.file[span.end..]);
        if let Some(t) = kind { out[value.start-8..value.start-4].copy_from_slice(&t.to_be_bytes()); }
        for &at in &path[..count] {
            match word(&out[at..]) {
                0 => (),
                1 => adjust(&mut out[at+8..at+16],0,delta)?,
                _ => adjust(&mut out[at..at+4],0,delta)?,
            }
        }
        if delta!=0 { relocate(&mut out,0,span.end,delta)?; }
        Ok(out)
    }
}

fn adjust(bytes:&mut [u8],cut:usize,delta:i128) -> R<()> {
    let n = bytes.iter().fold(0i128,|n,&x| (n<<8)+i128::from(x));
    if n<cut as i128 { return Ok(()); }
    let moved = n+delta;
    if moved<0 || moved>=1i128<<(8*bytes.len()) { return Err(no("movie address exceeds field width")); }
    bytes.copy_from_slice(&moved.to_be_bytes()[16-bytes.len()..]);
    Ok(())
}

// Addresses are relative to the file for chunks, explicit fragment bases
// and random access points. Fragment-local distances survive a moov edit.
fn relocate(mut p:&mut [u8],depth:u8,cut:usize,delta:i128) -> R<()> {
    if depth>16 { return Err(bad("excessive movie box depth")); }
    while !p.is_empty() {
        let Atom { kind,body,all } = atom(&mut &*p)?;
        let header = all.len()-body.len();
        let (part,rest) = p.split_at_mut(all.len());
        p = rest;
        let b = &mut part[header..];
        match &kind {
            b"moov"|b"trak"|b"mdia"|b"minf"|b"stbl"|b"moof"|b"traf"|b"mfra" =>
                relocate(b,depth+1,cut,delta)?,
            b"stco"|b"co64"|b"saio" => {
                if b.len()<8 { return Err(bad("short movie offset table")); }
                let aux = &kind==b"saio";
                if aux && depth==2 { continue; }
                let width = if &kind==b"co64" || (aux && b[0]!=0) { 8 } else { 4 };
                let base = if aux && b[3]&1!=0 { 16 } else { 8 };
                if b.len()<base || (b.len()-base)/width!=word(&b[base-4..]) || !(b.len()-base).is_multiple_of(width) {
                    return Err(bad("movie offset count mismatch"));
                }
                for field in b[base..].chunks_exact_mut(width) { adjust(field,cut,delta)?; }
            },
            b"tfhd" if b.get(3).is_some_and(|v| v&1!=0) => {
                adjust(b.get_mut(8..16).ok_or_else(|| bad("short fragment base offset"))?,cut,delta)?;
            },
            b"tfra" => {
                if b.len()<16 { return Err(bad("short fragment index")); }
                let width = if b[0]==1 { 8 } else { 4 };
                let size = 2*width+3+[0,2,4].iter().map(|s| usize::from((b[11]>>s)&3)).sum::<usize>();
                if (b.len()-16)/size!=word(&b[12..]) || !(b.len()-16).is_multiple_of(size) {
                    return Err(bad("fragment index length mismatch"));
                }
                for e in b[16..].chunks_exact_mut(size) { adjust(&mut e[width..2*width],cut,delta)?; }
            },
            _ => (),
        }
    }
    Ok(())
}
