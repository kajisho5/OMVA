//! MPEG systems and program streams (ISO/IEC 11172-1 and H.222.0 §2.5).
//! Each elementary stream retains an index of its payloads in the file.
use crate::byte_stream::{Marks,Mpeg,Video};
use crate::input::{Input,Source};
use crate::matroska::{heard,language_code,Frame,Timed};
use crate::movie::{Sample,Samples};
use crate::mux::foreign::{self,Facts,Foreign,ForeignTrack,Played};
use crate::mux::new_entries;
use crate::{corrupt,mpeg_audio,mpeg_ps,unsupported,PErr,R};
use std::collections::{BTreeMap,BTreeSet};
use std::sync::Arc;

const CLOCK:u32 = 90_000;
const TURN:i64 = 1<<33;

fn bad(message:&str) -> PErr { corrupt("invalid_bitstream",message) }
fn limit(message:&str) -> PErr { unsupported("unsupported_format",message) }

pub fn is_mpeg_ps<S:Source+?Sized>(source:&S) -> R<bool> {
    Ok(source.bytes(0,4)?==[0,0,1,0xba])
}

// Extend each 33-bit timestamp to the turn nearest the current pack clock.
fn near(t:u64,clock:i64) -> i64 {
    clock+(t as i64-clock+TURN/2).rem_euclid(TURN)-TURN/2
}

struct Elementary {
    file:Input,
    // Start of each payload in the elementary stream and in the file.
    index:Vec<(u64,u64)>,
    length:u64,
}

impl Source for Elementary {
    fn length(&self) -> u64 { self.length }

    fn read_at(&self,mut at:u64,mut into:&mut [u8]) -> R<()> {
        if into.is_empty() { return Ok(()); }
        if into.len() as u64>self.length.saturating_sub(at) {
            return Err(bad("read beyond the program stream payload"));
        }
        let first = self.index.partition_point(|&(start,_)| start<=at)-1;
        for (i,&(start,file_at)) in self.index.iter().enumerate().skip(first) {
            let end = self.index.get(i+1).map_or(self.length,|p| p.0);
            let count = into.len().min((end-at) as usize);
            let (now,rest) = into.split_at_mut(count);
            self.file.read_at(file_at+(at-start),now)?;
            if rest.is_empty() { return Ok(()); }
            into = rest;
            at += count as u64;
        }
        Err(bad("incomplete program stream payload index"))
    }
}

#[derive(Clone,Copy,PartialEq)]
struct Sound {
    codec:&'static str,
    rate:u32,
    channels:u16,
    samples:u32,
}

impl Sound {
    // ETSI TS 102 366, Tables 4.13 and 5.8. One frame holds six blocks.
    fn header(data:&[u8],ac3:bool) -> R<(Self,usize)> {
        if !ac3 {
            let h = mpeg_audio::Header::read(data).ok_or_else(|| bad("invalid MPEG audio frame header"))?;
            return Ok((Self {codec:h.codec(),rate:h.sample_rate,channels:h.channels.into(),samples:h.samples()},h.length as usize));
        }
        if data[..2]!=[0x0b,0x77] { return Err(bad("missing AC-3 sync word")); }
        if data[5]>>3>8 { return Err(limit("expected the AC-3 bitstream syntax")); }
        let code = usize::from(data[4]&63);
        let rates = [32,40,48,56,64,80,96,112,128,160,192,224,256,320,384,448,512,576,640];
        let kbps = rates.get(code/2).ok_or_else(|| bad("invalid AC-3 frame size code"))?;
        let (rate,words) = match data[4]>>6 {
            0 => (48_000,2*kbps),
            1 => (44_100,320*kbps/147+code%2),
            2 => (32_000,3*kbps),
            _ => return Err(bad("invalid AC-3 sample rate")),
        };
        let mode = usize::from(data[6]>>5);
        let lfe = (data[6]>>[4,4,2,2,2,0,2,0][mode])&1;
        let channels = [2,1,2,3,3,4,4,5][mode]+u16::from(lfe);
        Ok((Self {codec:"ac3",rate,channels,samples:1536},2*words))
    }

    fn entry(self,data:&[u8]) -> R<Vec<u8>> {
        let (kind,config) = if self.codec=="ac3" {
            (b"ac-3",new_entries::ac3(data)?.ok_or_else(|| bad("incomplete AC-3 configuration"))?)
        } else {
            (b"mp4a",new_entries::esds(if self.rate<32_000 {0x69} else {0x6b},true,&[])?)
        };
        new_entries::sound(kind,&config,self.rate,self.channels,16)
    }
}

#[derive(Default)]
struct Audio {
    first:Option<Sound>,
    entry:Vec<u8>,
    frames:Vec<Frame>,
}

impl Audio {
    fn read(&mut self,data:&[u8],base:u64,marks:&mut Marks,ac3:bool) -> R<usize> {
        let mut pos = 0;
        while data.len()-pos>=7 {
            let rest = &data[pos..];
            let (header,len) = Sound::header(rest,ac3)?;
            if len>rest.len() { break; }
            if *self.first.get_or_insert(header)!=header {
                return Err(limit("audio format changes within the program stream"));
            }
            let offset = base+pos as u64;
            let pts = marks.take(offset);
            if self.frames.is_empty() {
                if pts.is_none() { return Err(limit("the first audio frame has no PTS")); }
                self.entry = header.entry(rest)?;
            }
            // heard() advances untimed frames by their exact sample counts.
            let time = (i128::from(pts.unwrap_or(0))*1_000_000_000).div_euclid(i128::from(CLOCK));
            self.frames.push(Frame {
                offset,size:len as u32,time:i64::try_from(time).map_err(|_| foreign::too_long())?,
                is_timed:pts.is_some(),samples:header.samples,duration:None,discarded:0,is_sync:true,
            });
            pos += len;
        }
        Ok(pos)
    }
}

#[derive(Default)]
struct Pictures {
    mpeg:Mpeg,
    decode:BTreeMap<i64,i64>,
    prefix:u32,
    extension:bool,
    sequence:bool,
    needs_slice:bool,
}

impl Pictures {
    // A sequence extension multiplies the frame rate of its header. It may
    // occur only once per header (H.262 §6.2.1). Codes may cross packets.
    fn check(&mut self,bytes:&[u8]) -> R<()> {
        for &byte in bytes {
            if self.prefix==0x1b5 && byte>>4==1 {
                if !self.sequence || self.extension { return Err(bad("misplaced MPEG sequence extension")); }
                self.extension = true;
            }
            self.prefix = self.prefix<<8|u32::from(byte);
            match self.prefix {
                0x100|0x1b3|0x1b7|0x1b8 => {
                    if self.needs_slice { return Err(bad("MPEG picture has no slices")); }
                    self.needs_slice = self.prefix==0x100;
                    if self.prefix==0x1b3 { self.sequence = true; self.extension = false; }
                }
                0x101..=0x1af => self.needs_slice = false,
                _ => {}
            }
        }
        Ok(())
    }

    fn finish(self) -> R<(Timed,Video)> {
        if self.needs_slice { return Err(bad("last MPEG picture has no slices")); }
        let video = self.mpeg.finish()?;
        let pictures = &video.pictures;
        let mut times:Vec<_> = pictures.iter().map(|p| p.time).collect();
        times.sort_unstable();
        let first = *times.first().ok_or_else(|| bad("empty MPEG video"))?;
        if times.windows(2).any(|pair| pair[0]==pair[1]) { return Err(bad("two MPEG pictures share a presentation time")); }
        // DTS is often sparse. Between stated decode times advance on the
        // presentation grid, while keeping samples in bitstream order.
        let delay = pictures.iter().zip(&times).map(|(p,t)| t-p.time).max().unwrap_or(0);
        let mut lead = pictures.iter().zip(&times).find_map(|(p,t)| self.decode.get(&p.time).map(|d| t-d)).unwrap_or(delay);
        let mut decode = Vec::new();
        for (picture,&time) in pictures.iter().zip(&times) {
            if let Some(&dts) = self.decode.get(&picture.time) { lead = time-dts; }
            decode.push(time-lead);
        }
        let origin = decode[0];
        if origin>first { return Err(bad("first MPEG picture decoded after its presentation")); }
        let last = video.last.or(video.usual).ok_or_else(|| limit("unknown MPEG frame period"))?;
        let mut samples = Samples::default();
        for (i,p) in pictures.iter().enumerate() {
            let duration = decode.get(i+1).map_or(last,|next| next-decode[i]);
            if duration<=0 { return Err(bad("non-increasing MPEG decode times")); }
            samples.push(1,&Sample {
                offset:p.offset,size:p.size,time:decode[i]-origin,
                duration:u32::try_from(duration).map_err(|_| foreign::too_long())?,
                shift:i32::try_from(p.time-decode[i]).map_err(|_| foreign::too_long())?,
                sync:p.sync,depends:0,entry:0,
            });
        }
        let length = times[times.len()-1]-first+last;
        let played = vec![Played {start:first,media:first-origin,length}];
        Ok((Timed {timescale:CLOCK,samples,played},video))
    }
}

enum Media {
    Video(Pictures),
    Audio(Audio),
}

struct Stream {
    bytes:Elementary,
    marks:Marks,
    media:Media,
    data:Vec<u8>,
    base:u64,
    ac3:bool,
}

impl Stream {
    fn new(file:&Input,id:u8) -> Self {
        let bytes = Elementary {file:file.clone(),index:vec![],length:0};
        let media = if id>=0xe0 { Media::Video(Pictures::default()) } else { Media::Audio(Audio::default()) };
        Self {bytes,marks:Marks::default(),media,data:vec![],base:0,ac3:id<0xc0}
    }

    fn packet(&mut self,at:u64,packet:mpeg_ps::Packet<'_>,clock:i64) -> R<()> {
        let offset = self.bytes.length;
        let time = packet.pts.map(|pts| near(pts,clock));
        if let Media::Video(video) = &mut self.media {
            video.check(packet.data)?;
            if let (Some(pts),Some(dts)) = (time,packet.dts) {
                let dts = near(dts,pts);
                if dts>pts { return Err(bad("DTS later than PTS")); }
                if video.decode.insert(pts,dts).is_some() { return Err(bad("repeated MPEG presentation time")); }
            }
        }
        self.marks.add(offset,time);
        self.bytes.index.push((offset,at));
        self.bytes.length += packet.data.len() as u64;
        self.data.extend_from_slice(packet.data);
        if self.data.len()>=65536 { self.consume(false)?; }
        Ok(())
    }

    fn consume(&mut self,last:bool) -> R<()> {
        let n = match &mut self.media {
            Media::Video(v) => v.mpeg.read(&self.data,self.base,&mut self.marks,last)?,
            Media::Audio(a) => a.read(&self.data,self.base,&mut self.marks,self.ac3)?,
        };
        self.data.drain(..n);
        self.base += n as u64;
        if last && !self.data.is_empty() { return Err(corrupt("truncated","incomplete audio frame at program end")); }
        Ok(())
    }

    fn finish(mut self,language:[u8;3],left_out:&mut BTreeSet<String>) -> R<(Input,ForeignTrack)> {
        self.consume(true)?;
        let (handler,entry,size,timed) = match self.media {
            Media::Video(v) => {
                let (timed,video) = v.finish()?;
                left_out.extend(video.left_out);
                (*b"vide",video.entry,video.size,timed)
            }
            Media::Audio(a) => {
                let first = a.first.ok_or_else(|| bad("no complete audio frame"))?;
                let timed = heard(&a.frames,first.rate,1_000_000_000/u64::from(CLOCK),0,false)?;
                (*b"soun",a.entry,(0.,0.),timed)
            }
        };
        let Timed {timescale,samples,played} = timed;
        let track = ForeignTrack {
            handler,entry,timescale,samples,played,size,matrix:[1.,0.,0.,1.,0.,0.],
            language,language_tag:None,name:String::new(),is_enabled:false,groups:vec![],
        };
        Ok((Input::made(Arc::new(self.bytes)),track))
    }
}

#[derive(Default)]
struct Program {
    clock:Option<i64>,
    old:bool,
    streams:BTreeMap<u8,Stream>,
    languages:BTreeMap<u8,[u8;3]>,
    left_out:BTreeSet<String>,
}

fn sized<'a>(data:&mut &'a [u8]) -> R<&'a [u8]> {
    let (size,rest) = data.split_first_chunk().ok_or_else(|| bad("missing program map length"))?;
    let (block,tail) = rest.split_at_checked(usize::from(u16::from_be_bytes(*size)))
        .ok_or_else(|| bad("program map field runs beyond its end"))?;
    *data = tail;
    Ok(block)
}

impl Program {
    // H.222.0 Tables 2-41 and 2-62, and the CRC of Annex A.
    fn map(&mut self,packet:&[u8]) -> R<()> {
        if !(16..=1024).contains(&packet.len()) || packet[7]&1==0 {
            return Err(bad("invalid program stream map length or marker"));
        }
        let mut crc = u32::MAX;
        for &byte in packet {
            crc ^= u32::from(byte)<<24;
            for _ in 0..8 { crc = (crc<<1)^if crc>>31!=0 { 0x04c11db7 } else { 0 }; }
        }
        if crc!=0 { return Err(bad("invalid program stream map checksum")); }
        if packet[6]&128==0 { return Ok(()); }
        let mut fields = &packet[8..packet.len()-4];
        if !sized(&mut fields)?.is_empty() {
            self.left_out.insert("program stream descriptors".to_string());
        }
        let mut entries = sized(&mut fields)?;
        if !fields.is_empty() { return Err(bad("unexpected bytes in program stream map")); }
        while !entries.is_empty() {
            let &[kind,id,ref rest @ ..] = entries else { return Err(bad("incomplete program stream map entry")); };
            entries = rest;
            if matches!(id,0xe0..=0xef) && !matches!(kind,1|2) || matches!(id,0xc0..=0xdf) && !matches!(kind,3|4) {
                return Err(limit(&format!("stream {id:#x} carries unsupported type {kind:#x}")));
            }
            let mut descriptors = sized(&mut entries)?;
            while !descriptors.is_empty() {
                let &[tag,n,ref body @ ..] = descriptors else { return Err(bad("truncated MPEG descriptor")); };
                let (d,tail) = body.split_at_checked(n.into()).ok_or_else(|| bad("descriptor length exceeds program map"))?;
                descriptors = tail;
                if tag==10 {
                    if d.is_empty() || !d.len().is_multiple_of(4) || !d[..3].iter().all(u8::is_ascii_alphabetic) {
                        return Err(bad("invalid ISO 639 language descriptor"));
                    }
                    let code = language_code(std::str::from_utf8(&d[..3]).map_err(|_| bad("invalid language code"))?);
                    if self.languages.insert(id,code).is_some_and(|prev| prev!=code) {
                        return Err(limit("language changes in program stream map"));
                    }
                    if d.len()==4 && d[3]==0 { continue; }
                }
                self.left_out.insert(format!("stream {id:#x} descriptor {tag:#x}"));
            }
        }
        Ok(())
    }

    fn packet(&mut self,file:&Input,at:u64,data:&[u8]) -> R<usize> {
        let &[0,0,1,id,ref body @ ..] = data else { return Err(bad("missing program packet start code")); };
        if id==0xba {
            self.old = body.first().is_some_and(|v| v>>4==2);
            let (scr,size) = if self.old { (mpeg_ps::pack_header_1(body)?,8) } else {
                let (ticks,n) = mpeg_ps::pack_header(body)?;
                (ticks/300,n)
            };
            let clock = self.clock.map_or(scr as i64,|prev| near(scr,prev));
            if self.clock.is_some_and(|prev| clock<prev) { return Err(limit("program clock goes backwards")); }
            if clock>i64::MAX/100_000 { return Err(foreign::too_long()); }
            self.clock = Some(clock);
            return Ok(size+4);
        }
        let clock = self.clock.ok_or_else(|| bad("MPEG program stream must start with a pack header"))?;
        let [a,b,rest @ ..] = body else { return Err(corrupt("truncated","missing program packet length")); };
        let len = usize::from(u16::from_be_bytes([*a,*b]));
        let body = rest.get(..len).ok_or_else(|| corrupt("truncated","program packet exceeds file length"))?;
        match id {
            0xbb => mpeg_ps::system_header(body)?,
            0xbc => self.map(&data[..6+len])?,
            0xbe => {
                let pad = if self.old { body.strip_prefix(&[15]).ok_or_else(|| bad("invalid MPEG-1 padding header"))? } else { body };
                if pad.iter().any(|&b| b!=255) { return Err(bad("invalid MPEG padding stream byte")); }
            }
            0xbd|0xc0..=0xef => {
                let mut p = if self.old { mpeg_ps::packet_1(id,body)? } else { mpeg_ps::parse(id,body)? };
                let key = if id==0xbd {
                    let (&sub,_) = p.data.split_first().ok_or_else(|| bad("empty DVD private packet"))?;
                    if !(0x80..=0x87).contains(&sub) {
                        self.left_out.insert(format!("private stream 1, substream {sub:#x}"));
                        return Ok(len+6);
                    }
                    // DVD AC-3: substream number, frame count and a two-byte pointer.
                    p.data = p.data.get(4..).ok_or_else(|| bad("truncated DVD AC-3 substream header"))?;
                    sub
                } else { id };
                if !p.data.is_empty() {
                    let stream = self.streams.entry(key).or_insert_with(|| Stream::new(file,key));
                    stream.packet(at+(6+len-p.data.len()) as u64,p,clock)?;
                }
            }
            0xbf|0xf0..=0xff => { self.left_out.insert(format!("program stream {id:#x}")); }
            _ => return Err(bad("unexpected elementary start code outside a program packet")),
        }
        Ok(len+6)
    }
}

pub fn read(input:Input) -> R<(Input,Foreign)> {
    let mut program = Program::default();
    let mut at = 0;
    let size = input.length();
    while at<size {
        let window = input.bytes(at,1<<20)?;
        let mut pos = 0;
        // A length field has 16 bits. Leave a partial packet for the next window.
        while pos<window.len() && (window.len()-pos>=65541 || at+window.len() as u64==size) {
            let offset = at+pos as u64;
            let data = &window[pos..];
            if data.starts_with(&[0,0,1,0xb9]) {
                if size-offset!=4 { return Err(limit("bytes after MPEG program end code")); }
                pos += 4;
                break;
            }
            pos += program.packet(&input,offset,data).map_err(|e| PErr {
                message:format!("program stream at byte {offset}: {}",e.message),..e
            })?;
        }
        at += pos as u64;
    }
    if program.streams.is_empty() { return Err(limit("no supported streams in the MPEG program")); }
    let mut parts = Vec::new();
    let mut tracks = Vec::new();
    let mut enabled = BTreeSet::new();
    let mut base = 0u64;
    for (id,stream) in program.streams {
        let key = if stream.ac3 { 0xbd } else { id };
        let language = program.languages.get(&key).copied().unwrap_or(*b"und");
        let (part,mut track) = stream.finish(language,&mut program.left_out).map_err(|e| PErr {
            message:format!("MPEG stream {id:#x}: {}",e.message),..e
        })?;
        track.is_enabled = enabled.insert(track.handler);
        let chunks = track.samples.chunks().iter().map(|c| crate::movie::Chunk {offset:base+c.offset,..*c}).collect();
        track.samples.place(chunks);
        base += part.length();
        parts.push(part);
        tracks.push(track);
    }
    foreign::begin_at_zero(&mut tracks,CLOCK);
    let (movie,_) = foreign::movie(Input::joined(parts),tracks,Facts::default())?;
    Ok((movie,Foreign {format:"mpeg",size,unrecognized:0,left_out:program.left_out.into_iter().collect()}))
}
