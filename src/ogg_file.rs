//! RFC 3533 pages, RFC 7845, RFC 9639 section 10 and Vorbis I.
//! The links of a chain follow each other on the same tracks, as they are played.
mod vorbis;
use crate::{corrupt,unsupported,flac,ogg,theora_full,PErr,R};
use crate::input::{Input,Source};
use crate::movie::{Sample,Samples};
use crate::mux::{boxes::boxed,compose::full,new_entries,foreign::{self,Facts,Foreign,ForeignTrack,Played}};
use std::collections::BTreeMap;

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",&format!("Ogg: {s}")) }

pub fn is_ogg<S:Source+?Sized>(source:&S) -> R<bool> { Ok(source.bytes(0,4)?==b"OggS") }

fn word<const N:usize>(p:&[u8],i:usize) -> [u8;N] { std::array::from_fn(|k| p[i+k]) }

fn comments(mut p:&[u8],track:&mut Logical) -> R<()> {
    fn number(p:&mut &[u8]) -> R<usize> {
        let (v,rest) = p.split_first_chunk().ok_or_else(|| bad("missing comment length"))?;
        *p = rest;
        Ok(u32::from_le_bytes(*v) as usize)
    }
    let vendor = number(&mut p)?;
    p = p.get(vendor..).ok_or_else(|| bad("invalid vendor length"))?;
    for _ in 0..number(&mut p)? {
        let n = number(&mut p)?;
        let (field,rest) = p.split_at_checked(n).ok_or_else(|| bad("comment exceeds packet"))?;
        p = rest;
        if let Some((name,value)) = std::str::from_utf8(field).ok().and_then(|f| f.split_once('=')) {
            if name.eq_ignore_ascii_case("TITLE") && track.name.is_empty() {
                track.name = value.into();
                continue;
            }
            if name.eq_ignore_ascii_case("LANGUAGE") && track.language.is_empty() {
                track.language = value.into();
                continue;
            }
        }
        track.omitted += 1;
    }
    Ok(())
}

enum Clock {
    Opus,
    Vorbis(Vec<u32>,u32),
    Flac(flac::StreamInfo),
    /// The bits of a position behind the key frame, what the version counts from, and how long
    /// a picture is shown.
    Theora(u8,i64,u32),
    Other,
}

#[derive(Default)]
struct Logical {
    sequence:u32,
    partial:u32,
    prefix:Vec<u8>,
    headers:Vec<Vec<u8>>,
    clock:Option<Clock>,
    rate:u32,
    skip:i64,
    entry:Vec<u8>,
    /// That of the pictures.
    size:(f64,f64),
    name:String,
    language:String,
    omitted:usize,
    samples:Samples,
    offset:u64,
    parts:Vec<Input>,
    base:Option<i64>,
    last:i64,
    ended:bool,
}

impl Logical {
    fn header(&mut self,p:Vec<u8>) -> R<()> {
        if self.headers.is_empty() {
            if ![&b"OpusHead"[..],b"\x01vorbis",b"\x7fFLAC",b"\x80theora"].iter().any(|s| p.starts_with(s)) {
                self.clock = Some(Clock::Other);
            } else { self.headers.push(p); }
            return Ok(());
        }
        let head = &self.headers[0];
        if head.starts_with(b"OpusHead") {
            if head.len()<19 || head[8]>15 || head[9]==0 || !p.starts_with(b"OpusTags") {
                return Err(bad("invalid Opus headers"));
            }
            ogg::mapping(head,&p)?;
            self.rate = 48000;
            self.skip = i64::from(u16::from_le_bytes(word(head,10)));
            let config = new_entries::opus(head)?.ok_or_else(|| bad("short Opus channel map"))?;
            self.entry = new_entries::sound(b"Opus",&config,self.rate,head[9].into(),16)?;
            self.clock = Some(Clock::Opus);
            comments(&p[8..],self)?;
        } else if head.starts_with(b"\x01vorbis") {
            if head.len()!=30 || head[7..11]!=[0;4] || head[11]==0 || head[29]&1==0 {
                return Err(bad("invalid Vorbis identification"));
            }
            if self.headers.len()==1 {
                comments(p.strip_prefix(b"\x03vorbis").ok_or_else(|| bad("missing Vorbis comments"))?,self)?;
                self.headers.push(p);
                return Ok(());
            }
            self.rate = u32::from_le_bytes(word(head,12));
            if self.rate==0 { return Err(bad("zero Vorbis rate")); }
            let setup = p.strip_prefix(b"\x05vorbis").ok_or_else(|| bad("missing Vorbis setup"))?;
            self.clock = Some(Clock::Vorbis(vorbis::modes(setup,head[11].into(),head[28])?,0));
            let mut packed = vec![2];
            for h in &self.headers {
                packed.extend(std::iter::repeat_n(255,h.len()/255));
                packed.push((h.len()%255) as u8);
            }
            for h in &self.headers { packed.extend(h); }
            packed.extend(p);
            self.entry = new_entries::sound(b"mp4a",&new_entries::esds(0xdd,true,&packed)?,self.rate,head[11].into(),16)?;
        } else if head.starts_with(b"\x80theora") {
            if self.headers.len()==1 {
                comments(p.strip_prefix(b"\x81theora").ok_or_else(|| bad("missing Theora comments"))?,self)?;
                self.headers.push(p);
                return Ok(());
            }
            let info = *theora_full::Decoder::new(head,&self.headers[1],&p)?.info();
            let side = |n:usize| u16::try_from(n).map_err(|_| unsupported("unsupported_format","Ogg: the size of the Theora pictures does not fit into its field"));
            let facts = new_entries::PictureFacts {
                width:side(info.pic_width)?,height:side(info.pic_height)?,
                pixel:Some((info.aspect[0],info.aspect[1])).filter(|(a,b)| *a>0 && *b>0 && a!=b),..Default::default()
            };
            let config = [boxed(b"mkvc",b"V_THEORA")?,boxed(b"mkvp",&theora_full::laced([head,&self.headers[1],&p]))?].concat();
            self.entry = new_entries::pictures(b"mkv ",&config,&facts)?;
            self.size = (f64::from(facts.width),f64::from(facts.height));
            self.rate = info.fps[0];
            // Since 3.2.1 a position counts the pictures up to its end (Theora I, §A.2.3).
            self.clock = Some(Clock::Theora(info.shift,i64::from(info.version[2]==0),info.fps[1]));
        } else {
            if head.len()!=51 || head[5..7]!=[1,0] || &head[9..17]!=b"fLaC\0\0\0\x22" || p.len()<4 ||
                p.len()-4!=u32::from_be_bytes([0,p[1],p[2],p[3]]) as usize {
                return Err(bad("invalid FLAC mapping or metadata block"));
            }
            let expected = u16::from_be_bytes(word(head,7)) as usize;
            if p[0]&127==4 { comments(&p[4..],self)?; }
            else if p[0]&127!=1 { self.omitted+=1; }
            if p[0]&128==0 {
                if self.headers.len()>=65536 { return Err(bad("too many FLAC headers")); }
                self.headers.push(vec![]);
                return Ok(());
            }
            if expected!=0 && self.headers.len()!=expected { return Err(bad("FLAC header count mismatch")); }
            let mut block = self.headers[0][13..].to_vec();
            block[0] |= 128;
            let info = flac::StreamInfo::parse(&block[4..])?;
            self.rate = info.sample_rate;
            self.entry = new_entries::sound(b"fLaC",&full(b"dfLa",&block)?,self.rate,info.channels as u16,info.bits_per_sample as u16)?;
            self.clock = Some(Clock::Flac(info));
        }
        self.headers.clear();
        Ok(())
    }

    fn packet(&mut self,bytes:&[u8],last:bool) -> R<()> {
        self.partial = self.partial.checked_add(bytes.len() as u32).ok_or_else(|| bad("packet exceeds movie size field"))?;
        let n = if self.clock.is_some() { bytes.len().min(16-self.prefix.len()) } else { bytes.len() };
        if self.prefix.len()+n>16<<20 { return Err(unsupported("unsupported_format","Ogg configuration exceeds 16 MiB")); }
        self.prefix.extend(&bytes[..n]);
        if !last { return Ok(()); }
        let size = std::mem::take(&mut self.partial);
        let Some(clock) = &mut self.clock else { let p = std::mem::take(&mut self.prefix); return self.header(p); };
        if matches!(clock,Clock::Other) { self.prefix.clear(); return Ok(()); }
        // An empty packet of Theora shows the picture in front once more.
        let is_theora = matches!(clock,Clock::Theora(..));
        let first = *self.prefix.first().or(is_theora.then_some(&0x40)).ok_or_else(|| bad("empty audio packet"))?;
        let duration = match clock {
            Clock::Opus=>{
                let c = first>>3;
                let unit = match c {
                    0..=11=>[480,960,1920,2880][usize::from(c&3)],
                    12..=15=>480<<(c&1),
                    _=>120<<(c&3),
                };
                let frames = match first&3 {
                    0=>1,1|2=>2,
                    _=>u32::from(self.prefix.get(1).ok_or_else(|| bad("missing Opus frame count"))?&63),
                };
                if frames==0 || unit*frames>5760 { return Err(bad("invalid Opus duration")); }
                unit*frames
            }
            Clock::Vorbis(modes,previous)=>{
                let n = vorbis::duration(first,modes,previous)?;
                if self.samples.count()==0 { self.skip = i64::from(n); }
                n
            }
            Clock::Flac(info)=>flac::Header::read(&self.prefix,info)?.count as u32,
            Clock::Theora(_,_,duration)=>{
                if first&0x80!=0 { return Err(bad("Theora header behind pictures")); }
                *duration
            }
            Clock::Other=>return Err(bad("unknown audio mapping")),
        };
        self.prefix.clear();
        if self.samples.count()>=u32::MAX as usize { return Err(bad("sample count exceeds movie field")); }
        self.samples.push(1,&Sample {offset:self.offset,size,time:self.samples.length(),duration,shift:0,sync:!is_theora || first&0x40==0,depends:0,entry:0});
        self.offset += u64::from(size);
        Ok(())
    }

    fn position(&mut self,g:i64,complete:bool) -> R<()> {
        if matches!(self.clock,Some(Clock::Other)) { return Ok(()); }
        if self.samples.count()==0 {
            if g!=0 && (complete || g!= -1) { return Err(bad("nonzero header granule")); }
            return Ok(());
        }
        if !complete {
            if g!= -1 { return Err(bad("granule without packet")); }
            return Ok(());
        }
        // Some old files do not state the position although a picture ends here.
        let g = match self.clock {
            Some(Clock::Theora(..)) if g== -1 => return Ok(()),
            Some(Clock::Theora(shift,from,duration)) => {
                let pictures = (g>>shift).checked_add(g&((1<<shift)-1)).and_then(|n| n.checked_add(from)).filter(|_| g>=0);
                let end = pictures.and_then(|n| n.checked_mul(i64::from(duration)));
                end.ok_or_else(|| bad("invalid granule of Theora"))?
            }
            _ => g,
        };
        let is_exact = !self.ended || matches!(self.clock,Some(Clock::Theora(..)));
        let nominal = self.samples.length()-if matches!(self.clock,Some(Clock::Vorbis(..))) { self.skip } else {0};
        if g<self.last || g>i64::MAX/1_000_000 { return Err(bad("invalid granule sequence")); }
        let base = *self.base.get_or_insert_with(|| if self.ended { (g-nominal).max(0) } else { g-nominal });
        if base<0 && !matches!(self.clock,Some(Clock::Vorbis(..))) ||
            g>base+nominal || (is_exact && g!=base+nominal) {
            return Err(bad("granule disagrees with packet durations"));
        }
        self.last = g;
        Ok(())
    }

    fn finish(self,start:i64) -> R<ForeignTrack> {
        let base = self.base.ok_or_else(|| bad("no samples, or no final granule"))?;
        let end = self.last-if matches!(self.clock,Some(Clock::Opus)) {self.skip} else {0};
        if end<base.max(0) { return Err(bad("pre-skip exceeds stream")); }
        let played = vec![Played { start:start+base.max(0),media:self.skip-base.min(0),length:end-base.max(0) }];
        let language = crate::matroska::language_code(&self.language);
        let language_tag = (!self.language.is_empty() && self.language.as_bytes()!=language).then_some(self.language);
        let handler = if matches!(self.clock,Some(Clock::Theora(..))) { *b"vide" } else { *b"soun" };
        Ok(ForeignTrack {handler,entry:self.entry,timescale:self.rate,samples:self.samples,played,
            size:self.size,matrix:[1.,0.,0.,1.,0.,0.],language,language_tag,name:self.name,is_enabled:true,groups:vec![]})
    }
}

/// The fields of a sample entry that state something about all samples of a link and not how
/// to decode them: what Opus is to skip at its start and the rate of the original, and the
/// block sizes and totals of FLAC.
fn about_link(entry:&[u8]) -> Vec<std::ops::Range<usize>> {
    let find = |name:&[u8]| entry.windows(4).position(|w| w==name).map(|at| at+4);
    if let Some(at) = find(b"dOps") { return vec![at+2..at+8]; }
    // Behind the version, the flags and the header of the block. 4 bits belong to the depth.
    find(b"dfLa").map_or(vec![], |at| vec![at+8..at+18,at+22..at+42])
}

fn without(entry:&[u8]) -> Vec<u8> {
    let mut entry = entry.to_vec();
    let parts = about_link(&entry);
    if let [_,totals] = &parts[..] {
        if let Some(byte) = entry.get_mut(totals.start-1) { *byte &= 0xf0; }
    }
    for part in parts {
        if let Some(fields) = entry.get_mut(part) { fields.fill(0); }
    }
    entry
}

/// The entry for two links of FLAC: between the smallest and the largest block of both, and
/// with no statement about the size of the frames, the samples and their checksum.
fn merged(a:&[u8],b:&[u8]) -> Vec<u8> {
    let ([sizes,_],[_,_]) = (&about_link(a)[..],&about_link(b)[..]) else { return a.to_vec() };
    let mut entry = without(a);
    let size = |entry:&[u8],at:usize| [entry[sizes.start+at],entry[sizes.start+at+1]];
    let most = size(a,2).max(size(b,2));
    entry[sizes.start..sizes.start+4].copy_from_slice(&[size(a,0).min(size(b,0)),most].concat());
    entry
}

#[test]
fn links_of_flac_state_nothing_about_one_of_them() {
    let entry = |sizes:[u8;4],sums:u8| {
        let info = [&sizes[..],&[sums;6],&[0x0b,0xb8,0x00,0xf0|sums&15],&[sums;20]].concat();
        [&[0,0,0,0][..],b"dfLa",&[0;4],&[0x80,0,0,34],&info].concat()
    };
    let (a,b) = (entry([16,0,16,0],3),entry([2,0,18,0],5));
    assert_eq!(without(&a),without(&b));
    assert_eq!(merged(&a,&b),entry([2,0,18,0],0));
    let other = entry([16,0,16,0],3).iter().map(|&byte| if byte==0x0b {0x0a} else {byte}).collect::<Vec<_>>();
    assert_ne!(without(&a),without(&other),"the rate belongs to the format");
}

/// Let `next` be played behind `track`.
fn append(track:&mut ForeignTrack,next:ForeignTrack) -> R<()> {
    if without(&track.entry)!=without(&next.entry) || track.timescale!=next.timescale {
        return Err(unsupported("unsupported_format","Ogg: the parts of a chained file have different formats"));
    }
    track.entry = merged(&track.entry,&next.entry);
    let media = track.samples.length();
    for sample in next.samples.iter() { track.samples.push(1,&Sample {time:media+sample.time,..sample}); }
    track.played.extend(next.played.into_iter().map(|p| Played {media:p.media+media,..p}));
    Ok(())
}

/// Opus needs 80 ms in front of each packet to sound right (RFC 7845, section 4.6).
fn groups(track:&ForeignTrack) -> R<Vec<u8>> {
    if !track.entry.windows(4).any(|w| w==b"dOps") || track.samples.count()==0 { return Ok(vec![]); }
    let shortest = track.samples.durations().runs().iter().map(|run| run.1).min().unwrap_or(1).max(1);
    foreign::roll(track.samples.count() as u32,3840u32.div_ceil(shortest) as u16)
}

pub fn read(input:Input) -> R<(Input,Foreign)> {
    let mut pos = 0;
    let mut data = vec![];
    let mut tracks = vec![];
    let mut facts = Facts::default();
    let mut left_out = vec![];
    let mut link_ns = 0i128;
    let mut offset = 0;
    while pos<input.length() {
        let mut ids = BTreeMap::new();
        let mut streams = Vec::<Logical>::new();
        let mut active = 0;
        let mut beginning = true;
        loop {
            let h = input.bytes(pos,27)?;
            if h.len()!=27 || &h[..4]!=b"OggS" || h[4]!=0 || h[5]&!7!=0 {
                return Err(bad(&format!("invalid page at byte {pos}")));
            }
            let count = h[26] as usize;
            let lengths = input.bytes(pos+27,count)?;
            let n = 27+count+lengths.iter().map(|&v| v as usize).sum::<usize>();
            let page = input.bytes(pos,n)?;
            if page.len()!=n || ogg::crc(&page)!=u32::from_le_bytes(word(&h,22)) {
                return Err(bad(&format!("short page or CRC mismatch at byte {pos}")));
            }
            let serial = u32::from_le_bytes(word(&h,14));
            if h[5]&2!=0 {
                if !beginning || ids.insert(serial,streams.len()).is_some() { return Err(bad("unexpected BOS page")); }
                streams.push(Logical::default());
                active += 1;
            } else { beginning = false; }
            let i = *ids.get(&serial).ok_or_else(|| bad("stream without BOS"))?;
            let s = &mut streams[i];
            if s.ended || s.sequence!=u32::from_le_bytes(word(&h,18)) || (s.partial!=0)!=(h[5]&1!=0) {
                return Err(bad("wrong sequence number or continuation"));
            }
            s.sequence = s.sequence.wrapping_add(1);
            let mut at = 27+count;
            let mut from = None;
            for &len in &lengths {
                if s.clock.is_some() && !matches!(s.clock,Some(Clock::Other)) { from.get_or_insert(at); }
                let next = at+len as usize;
                s.packet(&page[at..next],len<255)?;
                at = next;
            }
            if let Some(start) = from { s.parts.push(input.part(pos+start as u64..pos+n as u64)); }
            pos += n as u64;
            s.ended = h[5]&4!=0;
            s.position(i64::from_le_bytes(word(&h,6)),lengths.iter().any(|&v| v<255))?;
            if s.ended {
                if s.partial!=0 { return Err(bad("packet crosses end of stream")); }
                active -= 1;
                if active==0 { break; }
            }
        }
        let mut end = link_ns;
        let (known,mut number) = (tracks.len(),0);
        for (i,mut s) in streams.into_iter().enumerate() {
            if matches!(s.clock,Some(Clock::Other)) {
                left_out.push(format!("Ogg logical stream {i} with unknown mapping"));
                continue;
            }
            if s.omitted!=0 { left_out.push(format!("stream {i}: {} metadata fields",s.omitted)); }
            if !s.name.is_empty() && facts.title.as_ref()!=Some(&s.name) {
                match &facts.title {
                    None=>facts.title = Some(s.name.clone()),
                    Some(_)=>left_out.push(format!("the title {:?} of a later part or stream",s.name)),
                }
            }
            let rate = i128::from(s.rate);
            let start = (link_ns*rate+500_000_000)/1_000_000_000;
            if start>i128::from(i64::MAX/2) { return Err(bad("chained clock overflow")); }
            data.append(&mut s.parts);
            let bytes = s.offset;
            let mut t = s.finish(start as i64)?;
            let p = t.played[0];
            end = end.max(link_ns+((i128::from(p.start+p.length)-start)*1_000_000_000+rate/2)/rate);
            let mut chunks = t.samples.chunks().to_vec();
            for c in &mut chunks { c.offset += offset; }
            t.samples.place(chunks);
            offset += bytes;
            if known==0 { tracks.push(t); } else {
                append(tracks.get_mut(number).ok_or_else(|| unsupported("unsupported_format","Ogg: a later part of a chained file has more streams"))?,t)?;
            }
            number += 1;
        }
        if number<known { return Err(unsupported("unsupported_format","Ogg: a later part of a chained file has fewer streams")); }
        link_ns = end;
    }
    if tracks.is_empty() { return Err(bad("no stream whose format is known")); }
    for track in &mut tracks { track.groups = groups(track)?; }
    let (movie,_) = foreign::movie(Input::joined(data),tracks,facts)?;
    Ok((movie,Foreign {format:"ogg",size:input.length(),unrecognized:0,left_out}))
}
