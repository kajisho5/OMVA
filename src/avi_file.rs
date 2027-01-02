//! RIFF AVI and OpenDML as a movie. Stream headers give the time base.
//! Indexes can describe sync samples but never decide where the media lies.

use crate::avi::{Location, Stream};
use crate::byte_stream::{self, Codec, Marks, Units};
use crate::input::{Input, Source};
use crate::movie::{Chunk, Sample, Samples};
use crate::mux::boxes::boxed;
use crate::mux::compose::full;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use crate::transport::frames_of;
use crate::{adpcm_file, corrupt, unsupported, PErr, R};
use std::collections::BTreeSet;
use std::sync::Arc;

fn bad(msg: &str) -> PErr { corrupt("invalid_bitstream", msg) }
fn limit(msg: &str) -> PErr { unsupported("unsupported_format", msg) }

pub fn is_avi<S: Source + ?Sized>(source: &S) -> R<bool> {
    let h = source.bytes(0, 12)?;
    Ok(h.len() == 12 && &h[..4] == b"RIFF" && &h[8..] == b"AVI ")
}

fn word(d: &[u8], i: usize) -> u16 { u16::from_le_bytes([d[i], d[i+1]]) }
fn long(d: &[u8], i: usize) -> u32 { u32::from(word(d, i)) | (u32::from(word(d, i+2)) << 16) }

struct Header {
    stream: Stream,
    start: u32,
    enabled: bool,
    language: [u8; 3],
    name: String,
}

struct Packet {
    place: Location,
    id: [u8; 4],
    key: Option<bool>,
}

#[derive(Default)]
struct File {
    headers: Vec<Header>,
    count: Option<u32>,
    has_dimensions: bool,
    packets: Vec<Packet>,
    movie: Option<u64>,
    facts: Facts,
    lost: BTreeSet<String>,
}

#[derive(PartialEq, Clone, Copy)]
enum List { Root, Header, Stream, Info, Movie, Record }

impl File {
    fn note(&mut self, what: &str) {
        self.lost.insert(what.into());
    }

    fn text(&mut self, input: &Input, at: u64, length: u32) -> R<Option<String>> {
        if length <= 65536 {
            let d = input.bytes(at, length as usize)?;
            if let Ok(s) = std::str::from_utf8(&d) {
                let s = s.trim_end_matches('\0');
                if !s.contains('\0') { return Ok(Some(s.to_owned())); }
            }
        }
        self.note("AVI text outside the supported encoding or length");
        Ok(None)
    }

    // RIFF language table, ignoring regional variants.
    fn language(&mut self, code: u16) -> [u8; 3] {
        let languages = "und ar bg ca zh cs da de el en es fi fr he hu is it ja ko nl no pl pt rm ro ru sh sk sq sv th tr ur id";
        if code > 0x3ff { self.note("AVI language variant"); }
        match languages.split(' ').nth((code & 0x3ff) as usize) {
            Some(s) => crate::matroska::language_code(s),
            None => { self.note("unknown AVI language code"); *b"und" }
        }
    }

    fn packet(&mut self, id: [u8;4], offset: u64, length: u32) -> R<()> {
        if !id[..2].iter().all(u8::is_ascii_digit) { return Err(limit("unknown AVI movie chunk")); }
        let stream = usize::from((id[0]-b'0')*10 + (id[1]-b'0'));
        let h = self.headers.get(stream).ok_or_else(|| bad("unknown AVI stream number"))?;
        if !matches!((&h.stream.kind, &id[2..]), (b"vids", b"dc"|b"db") | (b"auds", b"wb")) {
            return Err(limit("unsupported AVI packet type"));
        }
        if h.stream.sample_size!=0 && !length.is_multiple_of(h.stream.sample_size) {
            return Err(bad("incomplete fixed-size AVI sample"));
        }
        if self.packets.len() >= 2_000_000 { return Err(limit("over two million AVI packets")); }
        self.packets.push(Packet { place: Location { stream, offset, length }, id, key: None });
        Ok(())
    }

    fn mark(&mut self, id: &[u8], offset: u64, size: u32, key: bool) -> bool {
        let Ok(i) = self.packets.binary_search_by_key(&offset, |p| p.place.offset) else { return false };
        let p = &mut self.packets[i];
        if p.id != id || p.place.length != size { return false; }
        p.key = Some(key);
        true
    }

    // idx1 offsets point to chunk headers and may be absolute or relative
    // to 'movi'. OpenDML standard indexes point directly to the payload.
    fn index(&mut self, input: &Input, at: u64, n: u32, old: bool) -> R<()> {
        let damaged = "unusable AVI index entries";
        if old {
            if !n.is_multiple_of(16) { self.note(damaged); }
            for i in 0..n/16 {
                let d = input.bytes(at+16*u64::from(i), 16)?;
                let flags = long(&d, 4);
                if flags & 1 != 0 { continue; }
                let pos = u64::from(long(&d, 8)) + 8;
                let relative = self.movie.and_then(|base| base.checked_add(pos));
                let mut mark = |p| self.mark(&d[..4], p, long(&d, 12), flags & 16 != 0);
                if !relative.is_some_and(&mut mark) && !mark(pos) {
                    self.note(damaged);
                } else if flags & 0x160 != 0 {
                    return Err(limit("multipart or untimed AVI index entry"));
                }
            }
        } else {
            if n < 24 { self.note(damaged); return Ok(()); }
            let d = input.bytes(at, 24)?;
            if d[..4] != [2,0,0,1] || long(&d, 4) > (n-24)/8 {
                self.note(damaged);
                return Ok(());
            }
            let base = u64::from(long(&d, 12)) | (u64::from(long(&d, 16)) << 32);
            for i in 0..long(&d, 4) {
                let row = input.bytes(at+24+8*u64::from(i), 8)?;
                let size = long(&row, 4);
                let target = base.checked_add(u64::from(long(&row, 0)));
                if !target.is_some_and(|p| self.mark(&d[8..12], p, size & 0x7fff_ffff, size >> 31 == 0)) {
                    self.note(damaged);
                }
            }
        }
        Ok(())
    }

    fn list(&mut self, input: &Input, mut at: u64, end: u64, level: List) -> R<()> {
        let mut header: Option<Header> = None;
        while at < end {
            if end-at < 8 { return Err(bad(&format!("short AVI chunk header at byte {at}"))); }
            let mut h = [0;8];
            input.read_at(at, &mut h)?;
            let id = [h[0], h[1], h[2], h[3]];
            let n = long(&h, 4);
            let p = at+8;
            if u64::from(n)+u64::from(n%2) > end-p {
                if &id == b"idx1" && level == List::Root && self.movie.is_some() {
                    self.note("damaged AVI index");
                    break;
                }
                return Err(bad(&format!("AVI chunk at byte {at} exceeds its parent")));
            }
            let stop = p+u64::from(n);
            match (level, &id) {
                (_, b"LIST") => {
                    if n < 4 { return Err(bad("short AVI LIST")); }
                    let mut name = [0;4];
                    input.read_at(p, &mut name)?;
                    let kind = match (level, &name) {
                        (List::Root, b"hdrl") => Some(List::Header),
                        (List::Header, b"strl") => Some(List::Stream),
                        (List::Root, b"INFO") => Some(List::Info),
                        (List::Root, b"movi") => { self.movie = Some(p); Some(List::Movie) }
                        (List::Movie, b"rec ") => Some(List::Record),
                        (List::Movie|List::Record, _) => return Err(limit("nested AVI recording list")),
                        (List::Header, b"odml") => None,
                        _ => { self.note("other AVI lists"); None }
                    };
                    if let Some(kind) = kind { self.list(input, p+4, stop, kind)?; }
                }
                (List::Header, b"avih") => {
                    if n < 56 || self.count.is_some() { return Err(bad("short or duplicate avih")); }
                    let d = input.bytes(p, 56)?;
                    if long(&d, 12)&32 != 0 { return Err(limit("AVI requires indexed playback order")); }
                    self.count = Some(long(&d, 24));
                    self.has_dimensions = long(&d,32)!=0 && long(&d,36)!=0;
                }
                (List::Stream, b"strh") => {
                    if n < 56 || header.is_some() { return Err(bad("short or duplicate strh")); }
                    let d = input.bytes(p, 56)?;
                    let kind = [d[0], d[1], d[2], d[3]];
                    if !matches!(&kind, b"vids"|b"auds") { return Err(limit("AVI stream outside video and sound")); }
                    if long(&d, 20)==0 || long(&d, 24)==0 { return Err(bad("zero AVI time base")); }
                    header = Some(Header {
                        stream: Stream { kind, handler: [d[4],d[5],d[6],d[7]], scale: long(&d,20), rate: long(&d,24),
                            sample_size: long(&d,44), format: Vec::new() },
                        start: long(&d,28), enabled: long(&d,8)&1 == 0, language: self.language(word(&d,14)),
                        name: String::new(),
                    });
                }
                (List::Stream, b"strf") => {
                    let s = &mut header.as_mut().ok_or_else(|| bad("strf before strh"))?.stream;
                    let min = if &s.kind==b"vids" {40} else {16};
                    if n < min || !s.format.is_empty() { return Err(bad("short or repeated strf")); }
                    if n > 65536 { return Err(limit("AVI format over 64 KiB")); }
                    s.format = input.bytes(p, n as usize)?;
                }
                (List::Stream, b"strn") => {
                    let h = header.as_mut().ok_or_else(|| bad("strn before strh"))?;
                    h.name = self.text(input, p, n)?.unwrap_or_default();
                }
                (List::Info, b"INAM") if self.facts.title.is_none() => self.facts.title = self.text(input,p,n)?,
                (List::Root, b"idx1") => self.index(input,p,n,true)?,
                (_, b"JUNK"|b"PAD ") | (List::Stream, b"indx") => {}
                (_, id) if id.starts_with(b"ix") => self.index(input,p,n,false)?,
                (List::Movie|List::Record, _) => self.packet(id,p,n)?,
                _ => self.note("other AVI metadata"),
            }
            at = stop+u64::from(n%2);
        }
        if level == List::Stream {
            if self.headers.len()>=100 { return Err(limit("over 100 AVI streams")); }
            let h = header.ok_or_else(|| bad("AVI stream without strh"))?;
            if h.stream.format.is_empty() { return Err(bad("AVI stream without strf")); }
            self.headers.push(h);
        }
        Ok(())
    }
}

/// `first`: how the first picture begins.
fn video(s: &Stream, first: &[u8]) -> R<(Vec<u8>, (f64,f64), bool)> {
    let d = &s.format;
    let width = u16::try_from(long(d,4)).map_err(|_| limit("AVI picture width"))?;
    let height = u16::try_from((long(d,8) as i32).unsigned_abs()).map_err(|_| limit("AVI picture height"))?;
    if width == 0 || height == 0 || long(d,0)<40 || long(d,0) as usize>d.len() || word(d,12)!=1 {
        return Err(bad("invalid AVI bitmap header"));
    }
    let facts = PictureFacts { width, height, ..Default::default() };
    let (entry, independent) = match &d[16..20] {
        b"MJPG"|b"JPEG"|b"mjpg" => (new_entries::pictures(b"jpeg", &[], &facts)?, true),
        b"FFV1" => {
            let record = if d.len()>40 { boxed(b"glbl",&d[40..])? } else { Vec::new() };
            (new_entries::pictures(b"FFV1", &record, &facts)?, false)
        }
        b"PNG "|b"png " => (new_entries::pictures(b"png ", &[], &facts)?, true),
        b"FMP4"|b"DIVX"|b"XVID"|b"DX50"|b"mp4v"|b"MP4V" => {
            let esds = new_entries::esds(0x20, false, &d[40..])?;
            (new_entries::pictures(b"mp4v", &esds, &facts)?, false)
        }
        tag @ (b"VP80"|b"VP90") => {
            let is_vp9 = tag==b"VP90";
            let config = crate::matroska::vp_record(is_vp9,&[],None,first).ok_or_else(|| bad("the first AVI picture is no key frame"))?;
            (new_entries::pictures(if is_vp9 { b"vp09" } else { b"vp08" }, &boxed(b"vpcC",&config)?, &facts)?, false)
        }
        b"AV01" if d.len()>=44 && d[40]==0x81 => (new_entries::pictures(b"av01", &boxed(b"av1C",&d[40..])?, &facts)?, false),
        b"MPG1"|b"mpg1"|b"PIM1" => (new_entries::pictures(b"mp4v", &new_entries::esds(0x6A, false, &d[40..])?, &facts)?, false),
        b"MPG2"|b"mpg2"|b"MPEG" => (new_entries::pictures(b"mp4v", &new_entries::esds(0x61, false, &d[40..])?, &facts)?, false),
        _ => {
            // Of these every picture stands for itself, so Matroska can have them with the
            // same header.
            let code: [u8; 4] = d[16..20].try_into().map_err(|_| bad("short AVI bitmap header"))?;
            if code == *b"H261" || crate::plain_pictures::Coding::of_windows(d, Default::default()).is_ok_and(|coding| coding.is_some()) {
                let config = [boxed(b"mkvc",b"V_MS/VFW/FOURCC")?, boxed(b"mkvp",d)?].concat();
                return Ok((new_entries::pictures(b"mkv ", &config, &facts)?, (f64::from(width), f64::from(height)), code != *b"H261"));
            }
            // A bitmap can be bottom-up with padded rows. Keep its original
            // format instead of attributing a different layout to these bytes.
            let name: &[u8] = match &d[16..20] {
                [0,0,0,0]|b"YUY2"|b"UYVY"|b"I420"|b"YV12"|b"NV12" => b"V_UNCOMPRESSED",
                b"H264"|b"h264"|b"X264" => b"h264",
                tag if tag.iter().all(u8::is_ascii_graphic) => tag,
                _ => return Err(limit("unsupported AVI bitmap compression")),
            };
            let config = [boxed(b"mkvc",name)?, boxed(b"strf",d)?].concat();
            (new_entries::pictures(b"mkv ", &config, &facts)?, name==b"V_UNCOMPRESSED")
        }
    };
    Ok((entry, (f64::from(width), f64::from(height)), independent))
}

// An optional block size denotes sound stored as fixed-size PCM frames.
fn audio(s: &Stream) -> R<(Vec<u8>, Option<u32>)> {
    let d = &s.format;
    let (mut kind, channels, rate, align, bits) = (word(d,0),word(d,2),long(d,4),word(d,12),word(d,14));
    if channels==0 || rate==0 || align==0 { return Err(bad("invalid AVI sound format")); }
    let extra = if d.len()==16 { &[][..] } else {
        if d.len()<18 { return Err(bad("short AVI sound extension length")); }
        d.get(18..18+usize::from(word(d,16))).ok_or_else(|| bad("short AVI sound extension"))?
    };
    if kind==0xfffe {
        if extra.len()<22 || extra[8..22] != [0,0,0,0,16,0,128,0,0,170,0,56,155,113] {
            return Err(limit("unknown AVI extensible sound format"));
        }
        kind = word(extra,6);
    }
    let sound = |typ, config: &[u8], depth| new_entries::sound(typ, config, rate, channels, depth);
    match kind {
        1|3 => {
            if !matches!((kind,bits), (1,8|16|24|32)|(3,32|64)) { return Err(limit("AVI PCM depth")); }
            let frame = u32::from(align);
            if frame != u32::from(bits/8)*u32::from(channels) || s.sample_size != 0 && s.sample_size!=frame {
                return Err(bad("AVI PCM block alignment disagrees with channel count or depth"));
            }
            if u64::from(s.scale)*u64::from(rate)!=u64::from(s.rate) { return Err(bad("AVI PCM clocks disagree")); }
            let entry = if bits==8 { sound(b"raw ", &[], bits)? } else {
                let config = full(b"pcmC", &[1,bits as u8])?;
                sound(if kind==1 { b"ipcm" } else { b"fpcm" }, &config, bits)?
            };
            Ok((entry,Some(frame)))
        }
        0xff => {
            crate::sample_entry::aac_frames(extra).ok_or_else(|| bad("invalid AVI AAC configuration"))?;
            Ok((sound(b"mp4a", &new_entries::esds(0x40,true,extra)?,16)?,None))
        }
        _ => {
            let [a,b] = kind.to_be_bytes();
            // A-law and µ-law: every point in time is a sample, as in all other formats.
            let frame = (matches!(kind,6|7) && bits==8 && align==channels && u64::from(s.scale)*u64::from(rate)==u64::from(s.rate)).then_some(u32::from(align));
            let typ = [b'm',b's',a,b];
            let adpcm = adpcm_file::Config::of_windows(d)?;
            let entry = adpcm.map(|v| v.entry(&typ,d)).unwrap_or_else(|| sound(&typ, &boxed(b"strf",d)?, bits))?;
            Ok((entry,frame))
        }
    }
}

/// H.264 has start codes in AVI, and the file only says in which order the pictures are
/// decoded. The bytes of the track are not those of the file then.
fn h264(input: &Input, h: Header, packets: &[Packet], lost: &mut BTreeSet<String>) -> R<(ForeignTrack, Input)> {
    let s = h.stream;
    let mut marks = Marks::default();
    let (mut at, mut slot) = (0, i64::from(h.start));
    for p in packets {
        if p.place.length > 0 {
            marks.add(at, Some(slot));
            at += u64::from(p.place.length);
        }
        slot += 1;
    }
    let stream = joined(input, packets);
    let video = byte_stream::pictures(&stream, Some(Units::new(Codec::H264).ordered()), marks)?;
    lost.extend(video.left_out);
    let pictures = video.pictures;
    let times = pictures.iter().map(|p| time(p.time, s.scale)).collect::<R<Vec<_>>>()?;
    let mut order = Vec::from_iter(0..pictures.len());
    order.sort_by_key(|&number| times[number]);
    let last = order.last().map_or(0, |&number| pictures[number].time);
    let length = time((slot - last).max(1), s.scale)?;
    let place = |number: usize| (pictures[number].offset, pictures[number].size, pictures[number].sync);
    let (samples, delay) = foreign::in_order(place, &times, &order, length)?;
    let from = video.hidden.map(|slot| time(slot, s.scale)).transpose()?;
    let played = played(&times, &order, from, delay, &samples, s.rate)?;
    let content = match video.arranged {
        Some(arranged) => Input::made(Arc::new(arranged.of(Arc::new(stream)))),
        None => stream,
    };
    Ok((ForeignTrack {
        handler: *b"vide", entry: video.entry, timescale: s.rate, samples, played: vec![played],
        size: video.size, matrix:[1.,0.,0.,1.,0.,0.], language:h.language, language_tag:None,
        name:h.name, is_enabled:h.enabled, groups:Vec::new(),
    }, content))
}

fn track(input: &Input, h: Header, packets: Vec<Packet>, lost: &mut BTreeSet<String>) -> R<ForeignTrack> {
    let s = h.stream;
    let is_video = &s.kind == b"vids";
    let (entry,size,independent,pcm) = if is_video {
        let first = packets.iter().find(|p| p.place.length>0).map_or(Ok(Vec::new()), |p| input.bytes(p.place.offset,p.place.length.min(16) as usize))?;
        let (entry,size,intra) = video(&s,&first)?;
        (entry,size,intra,None)
    } else {
        let (entry,pcm) = audio(&s)?;
        (entry,(0.0,0.0),true,pcm)
    };
    let mut samples = Samples::default();
    let scale = if pcm.is_some() { 1 } else { s.scale };
    // The rate of ADPCM is often stated in whole bytes a second. Its blocks tell the exact time.
    let adpcm = if is_video { None } else { adpcm_file::Config::of_windows(&s.format)? };
    if let Some(config) = &adpcm {
        let unit = if s.sample_size != 0 { s.sample_size } else { packets.iter().map(|p| p.place.length).find(|&length| length>0).unwrap_or(0) };
        let (stated, exact) = (u128::from(s.rate)*config.frames(unit as usize)? as u128, u128::from(config.rate)*u128::from(s.scale));
        // The rate of the samples says how the sound is played.
        if stated.abs_diff(exact)*50 > exact { lost.insert("the speed in the header of an ADPCM stream, which its format contradicts".into()); }
    }
    let timescale = match &adpcm { Some(config) => config.rate, _ if pcm.is_some() => s.rate/s.scale, _ => s.rate };
    let mut ticks = u64::from(h.start);
    let mut index = 0;
    while index < packets.len() {
        let p = &packets[index];
        index += 1;
        let Location { offset, length, .. } = p.place;
        if length==0 {
            if is_video { ticks += 1; }
            continue;
        }
        let mut units = 1;
        if is_video {
            // A zero-byte frame repeats its predecessor.
            while index<packets.len() && packets[index].place.length==0 {
                units += 1;
                index += 1;
            }
        } else if s.sample_size != 0 {
            if !length.is_multiple_of(s.sample_size) { return Err(bad("an AVI sound chunk ends within a block")); }
            units = length/s.sample_size;
        }
        if let Some(size) = pcm {
            if !length.is_multiple_of(size) { return Err(bad("partial AVI PCM frame")); }
            samples.push(length/size, &Sample {
                offset, size, time: samples.length(), duration:1, shift:0, sync:true, depends:0, entry:0,
            });
            continue;
        }
        // These show their pictures in the order in which they are coded.
        if !independent && !matches!(s.format.get(16..20), Some(b"FFV1"|b"VP80"|b"VP90"|b"AV01")) {
            lost.insert("the order in which the pictures are shown, if it is not that of the file".into());
        }
        if !independent && p.key.is_none() { lost.insert("AVI video without verified sync index".into()); }
        let duration = match &adpcm {
            Some(config) => config.frames(length as usize)?.try_into().map_err(|_| foreign::too_long())?,
            None => units.checked_mul(scale).ok_or_else(foreign::too_long)?,
        };
        samples.push(1, &Sample {
            offset, size:length, time: samples.length(), duration, shift: 0,
            sync: independent || p.key.unwrap_or(false), depends: 0, entry: 0,
        });
    }
    if let Some(config) = &adpcm { samples = config.divided(samples)?; }
    // A decoder of AAC needs the frame in front of each.
    let groups = if !is_video && word(&s.format,0)==0xff { foreign::roll(samples.count() as u32, 1)? } else { Vec::new() };
    let length = samples.length();
    let mut start = ticks.checked_mul(u64::from(scale)).ok_or_else(foreign::too_long)?;
    if adpcm.is_some() {
        start = u64::try_from(u128::from(start)*u128::from(timescale)/u128::from(s.rate)).map_err(|_| foreign::too_long())?;
    }
    if start.saturating_add(length as u64)>u64::from(timescale)*i32::MAX as u64 { return Err(foreign::too_long()); }
    Ok(ForeignTrack {
        handler: if is_video { *b"vide" } else { *b"soun" },
        entry, timescale, samples, played: vec![Played { start:start as i64, media:0, length }],
        size, matrix:[1.,0.,0.,1.,0.,0.], language:h.language, language_tag:None,
        name:h.name, is_enabled:h.enabled, groups,
    })
}

/// The content of the packets without what stands between them.
fn joined(input: &Input, packets: &[Packet]) -> Input {
    let parts = packets.iter().filter(|p| p.place.length > 0);
    Input::joined(parts.map(|p| input.part(p.place.offset..p.place.offset + u64::from(p.place.length))).collect::<Vec<_>>())
}

/// MPEG audio and AC-3. The packets need not begin where a frame does.
fn frames(input: &Input, h: Header, packets: &[Packet], codec: &'static str, lost: &mut BTreeSet<String>) -> R<(ForeignTrack, Input)> {
    let stream = joined(input, packets);
    let Some((entry, timed, outside)) = frames_of(&stream, codec)? else { return Err(bad("an AVI sound stream without a frame")) };
    for (count, place) in outside.into_iter().zip(["in front of the first frame", "behind the last whole frame"]) {
        if count > 0 { lost.insert(format!("{count} bytes of sound {place}")); }
    }
    let begins = i128::from(h.start)*i128::from(h.stream.scale)*i128::from(timed.timescale)/i128::from(h.stream.rate);
    if begins > i128::from(timed.timescale)*i128::from(i32::MAX) { return Err(foreign::too_long()); }
    let played = timed.played.into_iter().map(|p| Played { start: p.start+begins as i64, ..p }).collect();
    Ok((ForeignTrack {
        handler: *b"soun", entry, timescale: timed.timescale, samples: timed.samples, played,
        size:(0.,0.), matrix:[1.,0.,0.,1.,0.,0.], language:h.language, language_tag:None,
        name:h.name, is_enabled:h.enabled, groups:Vec::new(),
    }, stream))
}

/// What MPEG-4 Visual calls a picture that is decoded before the ones it is shown behind, in
/// the first two bits behind the start code B6 (ISO/IEC 14496-2).
const B_PICTURE: u8 = 2;

/// `picture_coding_type` of B pictures (H.262, table 6-12). Ten bits stand in front of it.
const B_MPEG: u8 = 3;

/// Pictures of MPEG-1, MPEG-2 and MPEG-4 Visual. The file only says in which order they are
/// decoded: a picture of any other kind is shown behind the B pictures that follow it.
fn mpeg(input: &Input, mut h: Header, packets: &[Packet], lost: &mut BTreeSet<String>) -> R<ForeignTrack> {
    let codes = |d: &[u8]| Vec::from_iter(d.windows(4).enumerate().filter(|(_,w)| w[..3]==[0,0,1]).map(|(at,w)| (at,w[3])));
    let is_visual = !matches!(h.stream.format.get(16..20), Some(b"MPG1"|b"mpg1"|b"PIM1"|b"MPG2"|b"mpg2"|b"MPEG"));
    let start = if is_visual { 0xb6 } else { 0 };
    let has_layer = |d: &[u8]| codes(d).iter().any(|code| if is_visual { matches!(code.1, 0x20..=0x2f) } else { code.1==0xb3 });
    let (mut slot, mut slots, mut order, mut waiting) = (i64::from(h.start), Vec::new(), Vec::new(), None);
    let (mut coded, mut first) = (Vec::new(), None);
    for p in packets {
        let Location { offset, length, .. } = p.place;
        slot += 1;
        if length==0 { continue; }
        let d = input.bytes(offset, length as usize)?;
        let found = codes(&d);
        let mut pictures = found.iter().filter(|code| code.1==start);
        let Some(&(at,_)) = pictures.next() else { return Err(bad("an AVI packet without a picture of MPEG")) };
        if pictures.next().is_some() { return Err(limit(if is_visual { "several MPEG-4 pictures in one AVI packet" } else { "several MPEG pictures in one AVI packet, or two fields" })); }
        if coded.is_empty() && !has_layer(&h.stream.format[40..]) {
            // They are only in front of the first picture then.
            let end = found.iter().find(|code| if is_visual { matches!(code.1, 0xb3|0xb6) } else { matches!(code.1, 0|0xb8) }).map_or(0, |code| code.0);
            if !has_layer(&d[..end]) { return Err(bad("MPEG pictures without the header of their layer")); }
            h.stream.format.truncate(40);
            h.stream.format[..4].copy_from_slice(&40u32.to_le_bytes());
            h.stream.format.extend(&d[..end]);
        }
        let number = coded.len();
        let is_b = if is_visual { d.get(at+4).is_some_and(|byte| byte>>6==B_PICTURE) } else { d.get(at+5).is_some_and(|byte| byte>>3&7==B_MPEG) };
        if is_b { order.push(number); } else {
            if let Some(before) = waiting.replace(number) {
                order.push(before);
                first.get_or_insert(before);
            }
        }
        if p.key.is_none() { lost.insert("AVI video without verified sync index".into()); }
        coded.push((offset, length, p.key.unwrap_or(false)));
        slots.push(slot-1);
    }
    order.extend(waiting);
    let first = first.or(waiting).ok_or_else(|| bad("an AVI file with no picture that a decoder can begin with"))?;
    let (entry,size,_) = video(&h.stream,&[])?;
    let mut times = vec![0; coded.len()];
    for (&slot,&number) in slots.iter().zip(&order) { times[number] = time(slot, h.stream.scale)?; }
    let length = time(slot-slots.last().copied().unwrap_or(0), h.stream.scale)?;
    let (samples, delay) = foreign::in_order(|number| coded[number], &times, &order, length)?;
    // B pictures in front of the first other one refer to one that is not in the file.
    let played = played(&times, &order, Some(times[first]), delay, &samples, h.stream.rate)?;
    Ok(ForeignTrack {
        handler: *b"vide", entry, timescale: h.stream.rate, samples, played: vec![played],
        size, matrix:[1.,0.,0.,1.,0.,0.], language:h.language, language_tag:None,
        name:h.name, is_enabled:h.enabled, groups:Vec::new(),
    })
}

/// So many units of an AVI stream in ticks.
fn time(units: i64, scale: u32) -> R<i64> {
    units.checked_mul(i64::from(scale)).filter(|time| time.unsigned_abs() < 1<<62).ok_or_else(foreign::too_long)
}

/// What is played of pictures that are shown at `times`: all from the one at `from` on.
fn played(times: &[i64], order: &[usize], from: Option<i64>, delay: i64, samples: &Samples, rate: u32) -> R<Played> {
    let first = order.first().map_or(0, |&number| times[number]);
    let front = from.map_or(0, |from| from-first).clamp(0, samples.length());
    let played = Played { start: first+front, media: delay+front, length: (samples.length()-front).max(1) };
    if played.start.saturating_add(played.length)>i64::from(rate)*i64::from(i32::MAX) { return Err(foreign::too_long()); }
    Ok(played)
}

/// Whether the first picture begins with a start code.
fn begins_with_code(input: &Input, packets: &[Packet]) -> R<bool> {
    let Some(p) = packets.iter().find(|p| p.place.length > 0) else { return Ok(false) };
    let d = input.bytes(p.place.offset,4)?;
    Ok(d.starts_with(&[0,0,1]) || d==[0,0,0,1])
}

/// Let `samples` lie behind `length` other bytes.
fn follow(samples: &mut Samples, length: u64) {
    let chunks = samples.chunks().iter().map(|c| Chunk { offset: c.offset+length, ..*c }).collect();
    samples.place(chunks);
}

pub fn read(input: Input) -> R<(Input, Foreign)> {
    let size = input.length();
    let mut file = File::default();
    let mut at = 0;
    while at<size {
        let h = input.bytes(at,12)?;
        if h.len()!=12 || &h[..4]!=b"RIFF" || &h[8..]!=if at==0 { b"AVI " } else { b"AVIX" } {
            return Err(bad(&format!("invalid AVI segment at byte {at}")));
        }
        let n = u64::from(long(&h,4));
        if n<4 || !n.is_multiple_of(2) || n>size-at-8 { return Err(bad("invalid AVI segment length")); }
        file.list(&input, at+12, at+8+n, List::Root)?;
        at += 8+n;
    }
    if file.headers.is_empty() || file.count!=Some(file.headers.len() as u32) || file.movie.is_none() {
        return Err(bad("missing AVI movie list or inconsistent stream count"));
    }
    if !file.has_dimensions && file.headers.iter().any(|h| &h.stream.kind==b"vids") {
        return Err(bad("missing AVI video dimensions"));
    }
    let mut packets: Vec<Vec<Packet>> = file.headers.iter().map(|_| Vec::new()).collect();
    for p in file.packets { packets[p.place.stream].push(p); }
    let mut tracks = Vec::new();
    let (mut parts, mut length) = (vec![input.clone()], size);
    for (h,p) in file.headers.into_iter().zip(packets) {
        if &h.stream.kind==b"vids" && matches!(h.stream.format.get(16..20), Some(b"H264"|b"h264"|b"X264"|b"x264"|b"avc1"|b"AVC1")) && begins_with_code(&input,&p)? {
            let (mut track, content) = h264(&input,h,&p,&mut file.lost)?;
            follow(&mut track.samples, length);
            length += content.length();
            parts.push(content);
            tracks.push(track);
            continue;
        }
        if &h.stream.kind==b"vids" && matches!(h.stream.format.get(16..20), Some(b"FMP4"|b"DIVX"|b"XVID"|b"DX50"|b"mp4v"|b"MP4V"|b"MPG1"|b"mpg1"|b"PIM1"|b"MPG2"|b"mpg2"|b"MPEG")) {
            tracks.push(mpeg(&input,h,&p,&mut file.lost)?);
            continue;
        }
        let framed = match &h.stream.kind {
            b"auds" => match word(&h.stream.format,0) { 0x50|0x55 => Some("mp3"), 0x2000 => Some("ac3"), _ => None },
            _ => None,
        };
        if let Some(codec) = framed {
            let (mut track, content) = frames(&input,h,&p,codec,&mut file.lost)?;
            follow(&mut track.samples, length);
            length += content.length();
            parts.push(content);
            tracks.push(track);
        } else {
            tracks.push(track(&input,h,p,&mut file.lost)?);
        }
    }
    let (movie,_) = foreign::movie(Input::joined(parts),tracks,file.facts)?;
    Ok((movie,Foreign { format:"avi", size, unrecognized:0, left_out:file.lost.into_iter().collect() }))
}
