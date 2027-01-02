use crate::{corrupt,unsupported,PErr,R};
use std::io::{Read,Write,Seek,SeekFrom};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }
fn io(e:std::io::Error) -> PErr { bad(&format!("AVI I/O: {e}")) }

#[derive(Clone,Debug)]
pub struct Stream {
    /// vids or auds. The format is the complete strf payload.
    pub kind:[u8;4],
    pub handler:[u8;4],
    pub scale:u32,
    pub rate:u32,
    pub sample_size:u32,
    pub format:Vec<u8>,
}

pub struct Packet<'a> {
    pub stream:usize,
    pub key:bool,
    pub data:&'a [u8],
}

#[derive(Debug)]
pub struct Location {
    pub stream:usize,
    pub offset:u64,
    pub length:u32,
}

#[derive(Debug)]
pub struct Movie {
    pub width:u32,
    pub height:u32,
    pub streams:Vec<Stream>,
    pub packets:Vec<Location>,
    pub segments:usize,
}

fn get(p:&[u8],i:usize) -> u32 {
    u32::from_le_bytes([p[i],p[i+1],p[i+2],p[i+3]])
}

fn fetch<T:Read+Seek>(r:&mut T,offset:u64,p:&mut [u8]) -> R<()> {
    r.seek(SeekFrom::Start(offset)).map_err(io)?;
    r.read_exact(p).map_err(io)
}

#[derive(Clone,Copy,PartialEq)]
enum List { File, Header, Stream, Movie, Record }

struct Scan {
    result:Movie,
    stream:Option<Stream>,
    declared:Option<u32>,
    movi:usize,
    chunks:usize,
}

impl Scan {
    // Walk only the fixed RIFF hierarchy. Index offsets and counts never
    // control allocation, seeking, or decode order.
    fn list<T:Read+Seek>(&mut self,r:&mut T,mut at:u64,end:u64,level:List) -> R<()> {
        while at<end {
            self.chunks += 1;
            if self.chunks>4_000_000 { return Err(limit("too many AVI chunks")); }
            if end-at<8 { return Err(bad("truncated AVI chunk header")); }
            let mut h = [0;8];
            fetch(r,at,&mut h)?;
            let id = &h[..4];
            let n = get(&h,4);
            let p = at+8;
            if u64::from(n)+u64::from(n%2)>end-p {
                if id==b"idx1" && level==List::File && self.movi!=0 { break; }
                return Err(bad("AVI chunk exceeds parent"));
            }
            let stop = p+u64::from(n);
            match (level,id) {
                (_,b"LIST")=>{
                    if n<4 { return Err(bad("short AVI LIST")); }
                    let mut tag = [0;4];
                    fetch(r,p,&mut tag)?;
                    match (level,&tag) {
                        (List::File,b"hdrl")=>self.list(r,p+4,stop,List::Header)?,
                        (List::Header,b"strl")=>{
                            if self.result.streams.len()>=100 { return Err(limit("over 100 AVI streams")); }
                            self.list(r,p+4,stop,List::Stream)?;
                            let s = self.stream.take().ok_or_else(|| bad("missing strh"))?;
                            if s.format.is_empty() { return Err(bad("missing strf")); }
                            self.result.streams.push(s);
                        }
                        (List::File,b"movi")=>{
                            self.movi += 1;
                            self.list(r,p+4,stop,List::Movie)?;
                        }
                        (List::Movie,b"rec ")=>self.list(r,p+4,stop,List::Record)?,
                        (List::Movie|List::Record,_)=>return Err(limit("unsupported nested AVI recording list")),
                        _=>(),
                    }
                }
                (List::Header,b"avih")=>{
                    if n<56 || self.declared.is_some() { return Err(bad("short or repeated avih")); }
                    let mut h = [0;56];
                    fetch(r,p,&mut h)?;
                    if get(&h,12)&32!=0 { return Err(limit("AVI presentation requires mandatory index order")); }
                    self.declared = Some(get(&h,24));
                    self.result.width = get(&h,32);
                    self.result.height = get(&h,36);
                }
                (List::Stream,b"strh")=>{
                    if n<56 || self.stream.is_some() { return Err(bad("short or repeated strh")); }
                    let mut h = [0;56];
                    fetch(r,p,&mut h)?;
                    if get(&h,20)==0 || get(&h,24)==0 { return Err(bad("zero AVI time base")); }
                    if !matches!(&h[..4],b"vids"|b"auds") { return Err(limit("AVI stream type outside audio/video")); }
                    self.stream = Some(Stream {kind:[h[0],h[1],h[2],h[3]],handler:[h[4],h[5],h[6],h[7]],
                        scale:get(&h,20),rate:get(&h,24),sample_size:get(&h,44),format:Vec::new()});
                }
                (List::Stream,b"strf")=>{
                    let s = self.stream.as_mut().ok_or_else(|| bad("strf before strh"))?;
                    if n>65536 { return Err(limit("AVI stream format exceeds 64 KiB")); }
                    if !s.format.is_empty() || n<if &s.kind==b"vids" {40} else {16} { return Err(bad("short or repeated strf")); }
                    s.format.resize(n as usize,0);
                    fetch(r,p,&mut s.format)?;
                }
                (List::Movie|List::Record,_) if id.starts_with(b"ix") || id==b"JUNK"=>(),
                (List::Movie|List::Record,_)=>{
                    if !id[..2].iter().all(u8::is_ascii_digit) { return Err(limit("unknown AVI movie chunk")); }
                    let stream = usize::from(10*(id[0]-48)+id[1]-48);
                    let s = self.result.streams.get(stream).ok_or_else(|| bad("unknown AVI stream number"))?;
                    if !matches!((&s.kind,&id[2..]),(b"vids",b"db"|b"dc")|(b"auds",b"wb")) {
                        return Err(limit("unsupported AVI packet type"));
                    }
                    if s.sample_size!=0 && n%s.sample_size!=0 { return Err(bad("partial fixed-size AVI sample")); }
                    if self.result.packets.len()>=2_000_000 { return Err(limit("AVI packet count exceeds two million")); }
                    self.result.packets.push(Location {stream,offset:p,length:n});
                }
                _=>(),
            }
            at = stop+u64::from(n%2);
        }
        Ok(())
    }
}

pub fn read<T:Read+Seek>(r:&mut T) -> R<Movie> {
    let length = r.seek(SeekFrom::End(0)).map_err(io)?;
    let mut at = 0;
    let mut scan = Scan {result:Movie {width:0,height:0,streams:vec![],packets:vec![],segments:0},
        stream:None,declared:None,movi:0,chunks:0};
    while at<length {
        if length-at<12 { return Err(bad("truncated RIFF")); }
        let mut h = [0;12];
        fetch(r,at,&mut h)?;
        if &h[..4]!=b"RIFF" || &h[8..]!=if at==0 { b"AVI " } else { b"AVIX" } { return Err(bad("invalid AVI segment signature")); }
        let n = u64::from(get(&h,4));
        if n<4 || n>length-at-8 || n%2!=0 { return Err(bad("invalid RIFF segment length")); }
        let end = at+8+n;
        scan.list(r,at+12,end,List::File)?;
        scan.result.segments += 1;
        at = end;
    }
    let video = scan.result.streams.iter().any(|s| &s.kind==b"vids");
    if (video && (scan.result.width==0 || scan.result.height==0)) || scan.result.streams.is_empty() || scan.movi==0 {
        return Err(bad("missing AVI headers or movie list"));
    }
    if scan.declared!=Some(scan.result.streams.len() as u32) {
        return Err(bad("avih stream count disagrees with strl lists"));
    }
    Ok(scan.result)
}

fn words(out:&mut Vec<u8>,values:&[u32]) {
    for &x in values { out.extend(x.to_le_bytes()); }
}

fn chunk(out:&mut Vec<u8>,id:&[u8;4],data:&[u8]) {
    out.extend(id);
    words(out,&[data.len() as u32]);
    out.extend(data);
    if data.len()%2==1 { out.push(0); }
}

fn tag(i:usize,code:&[u8;2]) -> [u8;4] { [48+(i/10) as u8,48+(i%10) as u8,code[0],code[1]] }
fn media(i:usize,s:&Stream) -> [u8;4] {
    tag(i,if &s.kind==b"auds" { b"wb" } else if get(&s.format,16)==0 { b"db" } else { b"dc" })
}

#[derive(Clone,Copy)]
pub enum Version { Avi1, OpenDml }

fn ticks(s:&Stream,bytes:u32) -> R<u32> {
    if s.sample_size==0 { Ok(1) }
    else if bytes.is_multiple_of(s.sample_size) { Ok(bytes/s.sample_size) }
    else { Err(bad("partial AVI fixed sample")) }
}

fn put<T:Write>(w:&mut T,p:&[u8]) -> R<()> { w.write_all(p).map_err(io) }
fn patch<T:Write+Seek>(w:&mut T,offset:u64,p:&[u8]) -> R<()> {
    let restore = w.stream_position().map_err(io)?;
    w.seek(SeekFrom::Start(offset)).map_err(io)?;
    put(w,p)?;
    w.seek(SeekFrom::Start(restore)).map_err(io)?;
    Ok(())
}

/// Indexes need sizes before any payload is written. A movie can supply
/// these without keeping the media in memory.
pub(crate) trait Payload {
    fn info(&self) -> (usize,bool,usize);
    fn send<T:Write>(&self,out:&mut T) -> R<()>;
}

impl Payload for Packet<'_> {
    fn info(&self) -> (usize,bool,usize) { (self.stream,self.key,self.data.len()) }
    fn send<T:Write>(&self,out:&mut T) -> R<()> { put(out,self.data) }
}

/// Write to an empty seekable destination. Put the first video stream first.
/// The caller supplies packets in playback order and codec format blocks.
pub fn write<T:Write+Seek>(w:&mut T,version:Version,width:u16,height:u16,streams:&[Stream],packets:&[Packet<'_>]) -> R<()> {
    write_streams(w,version,width,height,streams,&[],packets)
}

pub(crate) fn write_streams<T:Write+Seek>(w:&mut T,version:Version,width:u16,height:u16,
    streams:&[Stream],starts:&[u32],packets:&[impl Payload]) -> R<()> {
    let pictures = streams.iter().any(|s| &s.kind==b"vids");
    if streams.is_empty() || streams.len()>100 || pictures && (&streams[0].kind!=b"vids" ||
        width==0 || height==0 || width>32767 || height>32767) { return Err(limit("invalid AVI dimensions or stream layout")); }
    if packets.is_empty() || packets.len()>2_000_000 { return Err(limit("expected one to two million AVI packets")); }
    if w.seek(SeekFrom::End(0)).map_err(io)?!=0 { return Err(bad("AVI output must be empty")); }
    let dml = matches!(version,Version::OpenDml);
    for s in streams {
        let min = match &s.kind { b"vids"=>40,b"auds"=>16,_=>return Err(limit("unknown AVI stream type")) };
        if !(min..=65536).contains(&s.format.len()) || s.rate==0 || s.scale==0 {
            return Err(bad("invalid AVI stream format or timing"));
        }
    }
    let mut lengths = vec![0u32;streams.len()];
    let mut bounds = vec![0];
    let mut used = 0;
    let mut max = 0;
    let mut first_count = 0;
    for (i,p) in packets.iter().enumerate() {
        let (stream,_,n) = p.info();
        let s = streams.get(stream).ok_or_else(|| bad("AVI stream number out of range"))?;
        if n>512*1024*1024 { return Err(limit("AVI packet exceeds 512 MiB")); }
        if used+n+40>768*1024*1024 {
            if !dml { return Err(limit("use OpenDML for this AVI size")); }
            bounds.push(i);
            used = 0;
        }
        used += n+40;
        max = max.max(n as u32);
        let duration = ticks(s,n as u32)?;
        lengths[stream] = lengths[stream].checked_add(duration).ok_or_else(|| limit("AVI stream duration overflow"))?;
        if pictures && bounds.len()==1 { first_count = lengths[0]; }
    }
    if streams.len()*bounds.len()>262144 { return Err(limit("too many AVI index segments")); }
    let segments = bounds.len();
    bounds.push(packets.len());
    let video = &streams[0];
    let us = if pictures { (1_000_000u64*u64::from(video.scale)+u64::from(video.rate)/2)/u64::from(video.rate) } else { 0 };
    if (pictures && us==0) || us>u64::from(u32::MAX) { return Err(limit("frame duration outside AVI range")); }
    let mut header = b"hdrl".to_vec();
    let mut avih = vec![];
    words(&mut avih,&[us as u32,0,0,16,first_count,0,streams.len() as u32,max,
        u32::from(width),u32::from(height),0,0,0,0]);
    chunk(&mut header,b"avih",&avih);
    let mut entries = Vec::new();
    for (i,s) in streams.iter().enumerate() {
        let mut list = b"strl".to_vec();
        let mut h = s.kind.to_vec();
        h.extend(s.handler);
        let rect = if &s.kind==b"vids" {
            let (x,y) = (get(&s.format,4),(get(&s.format,8) as i32).unsigned_abs());
            if x>32767 || y>32767 { return Err(limit("AVI stream rectangle exceeds signed 16 bits")); }
            x + (y<<16)
        } else { 0 };
        let start = starts.get(i).copied().unwrap_or(0);
        words(&mut h,&[0,0,0,s.scale,s.rate,start,lengths[i],max,u32::MAX,s.sample_size,0,rect]);
        chunk(&mut list,b"strh",&h);
        chunk(&mut list,b"strf",&s.format);
        if dml {
            let mut index = Vec::new();
            words(&mut index,&[4,segments as u32,u32::from_le_bytes(media(i,s)),0,0,0]);
            // RIFF prefix, hdrl LIST header, stream LIST header, indx header, fixed fields.
            entries.push((12+8+header.len()+8+list.len()+8+24) as u64);
            index.resize(24+segments*16,0);
            chunk(&mut list,b"indx",&index);
        }
        chunk(&mut header,b"LIST",&list);
    }
    if dml {
        let mut odml = b"odml".to_vec();
        let frames = if pictures { lengths[0] } else { 0 };
        chunk(&mut odml,b"dmlh",&frames.to_le_bytes());
        chunk(&mut header,b"LIST",&odml);
    }
    for (segment,range) in bounds.windows(2).enumerate() {
        let start = w.stream_position().map_err(io)?;
        put(w,b"RIFF")?;
        put(w,&[0;4])?;
        if segment==0 {
            put(w,b"AVI LIST")?;
            put(w,&(header.len() as u32).to_le_bytes())?;
            put(w,&header)?;
        } else { put(w,b"AVIX")?; }
        put(w,b"LIST")?;
        put(w,&[0;4])?;
        let movi = w.stream_position().map_err(io)?;
        put(w,b"movi")?;
        let mut legacy = Vec::new();
        let mut indices = vec![Vec::new();streams.len()];
        let mut durations = vec![0;streams.len()];
        for packet in &packets[range[0]..range[1]] {
            let (i,key,size) = packet.info();
            let s = &streams[i];
            let id = media(i,s);
            let n = size as u32;
            let offset = (w.stream_position().map_err(io)?-movi) as u32;
            if segment==0 {
                legacy.extend(id);
                words(&mut legacy,&[if key {16} else {0},offset,n]);
            }
            if dml {
                words(&mut indices[i],&[offset+8,if key { n } else { n|0x80000000 }]);
                durations[i] += ticks(s,n)?;
            }
            put(w,&id)?;
            put(w,&n.to_le_bytes())?;
            packet.send(w)?;
            if n%2!=0 { put(w,&[0])?; }
        }
        if dml {
            for (i,index) in indices.iter().enumerate() {
                let offset = w.stream_position().map_err(io)?;
                let mut h = vec![];
                let mut id = tag(i,b"ix");
                id.rotate_left(2);
                h.extend(id);
                words(&mut h,&[24+index.len() as u32,0x01000002,(index.len()/8) as u32,u32::from_le_bytes(media(i,&streams[i]))]);
                h.extend(movi.to_le_bytes());
                h.extend([0;4]);
                put(w,&h)?;
                put(w,index)?;
                let mut entry = offset.to_le_bytes().to_vec();
                words(&mut entry,&[32+index.len() as u32,durations[i]]);
                patch(w,entries[i]+segment as u64*16,&entry)?;
            }
        }
        let len = w.stream_position().map_err(io)?-movi;
        patch(w,movi-4,&(len as u32).to_le_bytes())?;
        if segment==0 {
            put(w,b"idx1")?;
            put(w,&(legacy.len() as u32).to_le_bytes())?;
            put(w,&legacy)?;
        }
        let size = w.stream_position().map_err(io)?-start-8;
        patch(w,start+4,&(size as u32).to_le_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn movie(v:Version) -> Vec<u8> {
        let mut format = vec![];
        words(&mut format,&[40,2,2,0x180001,0,16,0,0,0,0]);
        let s = Stream {kind:*b"vids",handler:*b"DIB ",scale:1,rate:25,sample_size:0,format};
        let p = Packet {stream:0,key:true,data:&[7;16]};
        let mut w = Cursor::new(Vec::new());
        write(&mut w,v,2,2,&[s],&[p]).unwrap();
        w.into_inner()
    }

    #[test]
    fn index_targets() {
        let bytes = movie(Version::OpenDml);
        let find = |id:&[u8]| bytes.windows(4).position(|x| x==id).unwrap();
        let ix = find(b"ix00");
        let data = find(b"movi")+12;
        assert_eq!(&bytes[ix+8..ix+12],&[2,0,0,1]);
        assert_eq!(get(&bytes,find(b"indx")+32),ix as u32);
        assert_eq!(get(&bytes,ix+20)+get(&bytes,ix+32),data as u32);
        assert_eq!(get(&bytes,find(b"idx1")+16),4);
        let m = read(&mut Cursor::new(&bytes)).unwrap();
        assert_eq!(m.packets[0].offset,data as u64);
        assert_eq!(m.packets[0].length,16);
    }

    #[test]
    fn declared_streams_match_stream_lists() {
        for v in [Version::Avi1,Version::OpenDml] {
            let mut bytes = movie(v);
            let h = bytes.windows(4).position(|x| x==b"avih").unwrap()+8;
            for count in [0u32,2,u32::MAX] {
                bytes[h+24..h+28].copy_from_slice(&count.to_le_bytes());
                assert!(read(&mut Cursor::new(&bytes)).is_err());
            }
        }
    }

    #[test]
    fn second_header_cannot_replace_invalid_dimensions() {
        let mut bytes = movie(Version::OpenDml);
        let h = bytes.windows(4).position(|x| x==b"avih").unwrap();
        let copy = bytes[h..h+64].to_vec();
        bytes[h+40..h+44].fill(0);
        bytes.splice(h+64..h+64,copy);
        for offset in [4,16] {
            let len = get(&bytes,offset)+64;
            bytes[offset..offset+4].copy_from_slice(&len.to_le_bytes());
        }
        assert!(read(&mut Cursor::new(&bytes)).is_err());
    }

    #[test]
    fn recovery() {
        let mut bytes = movie(Version::Avi1);
        let n = bytes.len();
        bytes[n-8..].fill(255);
        assert_eq!(read(&mut Cursor::new(&bytes)).unwrap().packets.len(),1);
        bytes.truncate(n-24);
        bytes[4..8].copy_from_slice(&((n-32) as u32).to_le_bytes());
        assert_eq!(read(&mut Cursor::new(&bytes)).unwrap().packets.len(),1);
        for end in 0..bytes.len() { assert!(read(&mut Cursor::new(&bytes[..end])).is_err()); }
    }
}
