//! Adobe Flash Video 10.1, Annex E. Read one tag at a time. The samples
//! reference their original payloads, excluding tag and packet headers.

use crate::flv::{Kind, Tag};
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::boxes::boxed;
use crate::mux::compose::full;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use crate::{corrupt, unsupported, PErr, R};

fn bad(msg: &str) -> PErr { corrupt("invalid_bitstream", msg) }
fn limit(msg: &str) -> PErr { unsupported("unsupported_format", msg) }

pub fn is_flv<S: Source + ?Sized>(source: &S) -> R<bool> {
    Ok(source.bytes(0,3)?==b"FLV")
}

#[derive(Default)]
struct Metadata {
    title: Option<String>,
    language: Option<String>,
    width: u16,
    height: u16,
    frame_ms: u32,
    duration_ms: i64,
}

// AMF values in onMetaData. Only the properties of the outer object are
// relevant. Walk the actual values rather than reserving space for the count.
struct Script<'a>(&'a [u8]);

impl<'a> Script<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (d, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(d)
    }

    fn number(&mut self, n: usize) -> Option<usize> {
        Some(self.take(n)?.iter().fold(0, |v,&b| (v<<8) | usize::from(b)))
    }

    fn string(&mut self, n: usize) -> Option<&'a str> {
        let length = self.number(n)?;
        std::str::from_utf8(self.take(length)?).ok()
    }

    fn value(&mut self, name: &str, depth: usize, m: &mut Metadata) -> Option<()> {
        if depth>24 { return None; }
        match self.number(1)? {
            0 => {
                let x = f64::from_be_bytes(self.take(8)?.try_into().ok()?);
                match name {
                    "width" if x>0.0 && x<=65535.0 => m.width = x as u16,
                    "height" if x>0.0 && x<=65535.0 => m.height = x as u16,
                    "framerate" if (0.001..=1000.0).contains(&x) => m.frame_ms = (1000.0/x).round() as u32,
                    "duration" if x>0.0 && x<=4294967.0 => m.duration_ms = (1000.0*x).round() as i64,
                    _ => {}
                }
            }
            1 => { self.take(1)?; }
            kind @ (2|12) => {
                let text = self.string(if kind==2 {2} else {4})?;
                match name {
                    "title" => m.title = Some(text.into()),
                    "language" => m.language = Some(text.into()),
                    _ => {}
                }
            }
            kind @ (3|8) => {
                if kind==8 { self.take(4)?; }
                loop {
                    let key = self.string(2)?;
                    if key.is_empty() && self.0.first()==Some(&9) {
                        self.take(1)?;
                        break;
                    }
                    self.value(if depth==0 { key } else { "" },depth+1,m)?;
                }
            }
            5|6 => {}
            7 => { self.take(2)?; }
            10 => {
                for _ in 0..self.number(4)? { self.value("",depth+1,m)?; }
            }
            11 => { self.take(10)?; }
            _ => return None,
        }
        Some(())
    }

    fn data(mut self) -> Option<Metadata> {
        if self.number(1)?!=2 || self.string(2)?!="onMetaData" { return None; }
        let mut m = Metadata::default();
        self.value("",0,&mut m)?;
        Some(m)
    }
}

struct Packet {
    at: u64,
    size: u32,
    dts: i64,
    pts: i64,
    sync: bool,
    frames: u32,
}

#[derive(Default)]
struct Stream {
    codec: Option<u8>,
    config: Vec<u8>,
    packets: Vec<Packet>,
}

impl Stream {
    fn announce(&mut self, codec: u8) -> R<()> {
        if self.codec.replace(codec).is_some_and(|old| old!=codec) {
            return Err(limit("FLV codec change within a track"));
        }
        Ok(())
    }

    fn config(&mut self, bytes: &[u8]) -> R<()> {
        if !self.config.is_empty() && self.config!=bytes {
            return Err(limit("FLV decoder configuration changes within a track"));
        }
        if self.config.is_empty() { self.config.extend_from_slice(bytes); }
        Ok(())
    }

    fn add(&mut self, p: Packet) -> R<()> {
        if self.packets.last().is_some_and(|q| q.dts>p.dts) {
            return Err(bad(&format!("FLV decode time goes backwards at byte {}",p.at)));
        }
        self.packets.push(p);
        Ok(())
    }
}

#[derive(Default)]
struct Sound {
    stream: Stream,
    rate: u32,
    entry: Vec<u8>,
    aac_length: u32,
}

impl Sound {
    fn tag(&mut self, at: u64, dts: i64, d: &[u8]) -> R<()> {
        let codec = d[0]>>4;
        self.stream.announce(codec)?;
        let skip = if codec==10 {2} else {1};
        let payload = &d[skip..];
        let mut channels = u16::from(d[0]&1)+1;
        let mut rate = [5512,11025,22050,44100][usize::from((d[0]>>2)&3)];
        let (entry,frames) = match codec {
            10 => {
                if d[1]==0 {
                    self.stream.config(payload)?;
                    let (clock,length) = crate::sample_entry::aac_frames(payload)
                        .ok_or_else(|| bad("invalid FLV AudioSpecificConfig"))?;
                    let config = new_entries::esds(0x40,true,payload)?;
                    let provisional = new_entries::sound(b"mp4a",&config,clock,0,16)?;
                    channels = crate::sample_entry::describe(&provisional,0,"audio").channels
                        .and_then(|n| u16::try_from(n).ok()).filter(|&n| n!=0)
                        .ok_or_else(|| bad("FLV AAC has no channel configuration"))?;
                    self.entry = new_entries::sound(b"mp4a",&config,clock,channels,16)?;
                    self.rate = clock;
                    self.aac_length = length;
                    return Ok(());
                }
                if self.aac_length==0 { return Err(bad("FLV AAC before sequence header")); }
                rate = self.rate;
                (None,self.aac_length)
            }
            0|3 => {
                let bits = if d[0]&2==0 {8} else {16};
                if bits==16 && codec==0 { return Err(limit("FLV PCM byte order is platform dependent")); }
                let entry = if bits==8 {
                    new_entries::sound(b"raw ",&[],rate,channels,bits)?
                } else {
                    new_entries::sound(b"ipcm",&full(b"pcmC",&[1,16])?,rate,channels,bits)?
                };
                (Some(entry),payload.len() as u32/u32::from(channels*bits/8))
            }
            2|14 => {
                let mut rest = payload;
                let mut frames = 0;
                while !rest.is_empty() {
                    let header = crate::mpeg_audio::Header::read(rest)
                        .filter(|h| h.layer==3).ok_or_else(|| bad("invalid FLV MP3 frame header"))?;
                    let ch = u16::from(header.channels);
                    if frames>0 && (rate,channels)!=(header.sample_rate,ch) {
                        return Err(limit("FLV MP3 format changes within a tag"));
                    }
                    rate = header.sample_rate;
                    channels = ch;
                    frames += header.samples();
                    rest = rest.get(header.length as usize..).ok_or_else(|| bad("short FLV MP3 frame"))?;
                }
                (Some(new_entries::sound(b".mp3",&[],rate,channels,16)?),frames)
            }
            _ => return Err(limit(&format!("unsupported FLV sound format {codec} at byte {at}"))),
        };
        if let Some(entry) = entry {
            if !self.entry.is_empty() && self.entry!=entry { return Err(limit("FLV sound format change")); }
            self.entry = entry;
        }
        self.rate = rate;
        self.stream.add(Packet { at:at+skip as u64,size:payload.len() as u32,dts,pts:dts,sync:true,frames })
    }

    fn track(self, zero: i64, language: [u8;3]) -> R<ForeignTrack> {
        let mut samples = Samples::default();
        let mut played: Vec<Played> = Vec::new();
        let compressed = matches!(self.stream.codec,Some(2|10|14));
        // AAC and MP3 tags state times in milliseconds. Use a clock that
        // also represents a final frame or a frame before a gap exactly.
        // PCM keeps its native clock, one tick per interleaved sample.
        let timescale = if compressed {
            let (mut a,mut b) = (self.rate,1000);
            while b!=0 { (a,b) = (b,a%b); }
            (self.rate/a).checked_mul(1000).ok_or_else(|| limit("FLV audio timescale exceeds 32 bits"))?
        } else { self.rate };
        let per_ms = i64::from(timescale.div_ceil(1000));
        let tolerance = if compressed {0} else {per_ms};
        let packets = &self.stream.packets;
        for (i,p) in packets.iter().enumerate() {
            let start = if compressed { (p.dts-zero)*per_ms }
                else { ((p.dts-zero)*i64::from(self.rate)+500)/1000 };
            let end = played.last().map(|x| x.start+x.length);
            if end.is_some_and(|at| start+tolerance<at) {
                return Err(limit("overlapping FLV sound packets"));
            }
            if end.is_none_or(|at| start>at+tolerance) {
                played.push(Played { start,media:samples.length(),length:0 });
            }
            let native = p.frames.checked_mul(timescale/self.rate).ok_or_else(foreign::too_long)?;
            let mut duration = native;
            if let Some(next) = packets.get(i+1).filter(|_| compressed) {
                let stated = (next.dts-p.dts)*per_ms;
                // Rounding the two timestamps can change the difference by
                // less than one millisecond. A larger separation is a gap.
                if stated==0 || stated+per_ms<=i64::from(native) {
                    return Err(bad(&format!("overlapping FLV audio at byte {}",next.at)));
                }
                if stated<i64::from(native)+per_ms {
                    duration = u32::try_from(stated).map_err(|_| foreign::too_long())?;
                }
            }
            if let Some(span) = played.last_mut() { span.length += i64::from(duration); }
            samples.push(1,&Sample { offset:p.at,size:p.size,time:samples.length(),duration,
                shift:0,sync:true,depends:0,entry:0 });
        }
        Ok(ForeignTrack {
            handler:*b"soun",entry:self.entry,timescale,samples,played,size:(0.,0.),
            matrix:[1.,0.,0.,1.,0.,0.],language,language_tag:None,name:String::new(),is_enabled:true,groups:Vec::new(),
        })
    }
}

// AVCDecoderConfigurationRecord, docs/frame-extract-spec.md §3.3.
fn avc(config: &[u8]) -> R<(PictureFacts,u32)> {
    if config.len()<7 || config[0]!=1 || config[4]&3==2 { return Err(bad("invalid FLV AVC configuration")); }
    let mut d = &config[6..];
    let mut count = config[5]&31;
    let mut facts = PictureFacts::default();
    let mut duration = 0;
    for kind in [7,8] {
        if kind==8 {
            let (&n,rest) = d.split_first().ok_or_else(|| bad("missing FLV PPS count"))?;
            count = n;
            d = rest;
        }
        if count==0 { return Err(bad("missing FLV AVC parameter set")); }
        for _ in 0..count {
            let (&size,rest) = d.split_first_chunk().ok_or_else(|| bad("short FLV AVC parameter size"))?;
            let (set,rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(size)))
                .ok_or_else(|| bad("truncated FLV AVC parameter set"))?;
            d = rest;
            if set.is_empty() || set[0]&31!=kind { return Err(bad("invalid FLV AVC parameter set")); }
            if kind==7 {
                let s = crate::h264::parse_sps(&crate::h264::rbsp(&set[1..]))?;
                let (w,h) = s.display_size();
                if w==0 || h==0 { return Err(bad("empty FLV AVC picture")); }
                if facts.width!=0 && (u32::from(facts.width),u32::from(facts.height))!=(w,h) {
                    return Err(limit("FLV AVC dimensions change"));
                }
                facts.width = u16::try_from(w).map_err(|_| limit("FLV AVC width"))?;
                facts.height = u16::try_from(h).map_err(|_| limit("FLV AVC height"))?;
                facts.pixel = s.sample_aspect.filter(|&(x,y)| x!=0 && y!=0).map(|(x,y)| (x.into(),y.into()));
                if let Some((units,rate)) = s.tick.filter(|&(_,r)| r>0) {
                    duration = ((2000.0*f64::from(units))/f64::from(rate)).round() as u32;
                }
            }
        }
    }
    Ok((facts,duration))
}

impl Stream {
    fn video(&mut self, at: u64, dts: i64, pts: i64, d: &[u8]) -> R<()> {
        let codec = d[0]&15;
        self.announce(codec)?;
        let mut skip = 1;
        if codec==7 {
            match d[1] {
                0 => return self.config(&d[5..]),
                2 => return Ok(()),
                _ => {}
            }
            if self.config.len()<7 { return Err(bad("FLV AVC before configuration")); }
            skip = 5;
            let prefix = usize::from(self.config[4]&3)+1;
            let mut rest = &d[skip..];
            while !rest.is_empty() {
                let (length,body) = rest.split_at_checked(prefix).ok_or_else(|| bad("short FLV NAL size"))?;
                let size = length.iter().fold(0usize,|n,&b| (n<<8)|usize::from(b));
                if size==0 { return Err(bad("empty FLV NAL unit")); }
                rest = body.get(size..).ok_or_else(|| bad("truncated FLV NAL unit"))?;
            }
        }
        self.add(Packet { at:at+skip as u64, size:(d.len()-skip) as u32, dts,pts,sync:d[0]>>4==1,frames:0 })
    }

    fn track(self, zero: i64, m: &Metadata, language: [u8;3]) -> R<ForeignTrack> {
        let (facts,config,typ,tick) = if self.codec==Some(7) {
            let (facts,tick) = avc(&self.config)?;
            (facts,boxed(b"avcC",&self.config)?,b"avc1",tick)
        } else {
            let name: &[u8] = match self.codec {
                Some(2) => b"flv1", Some(3) => b"flashsv", Some(4) => b"vp6f",
                Some(5) => b"vp6a", Some(6) => b"flashsv2", _ => return Err(limit("FLV video format")),
            };
            let facts = PictureFacts { width:m.width,height:m.height,..Default::default() };
            (facts,boxed(b"mkvc",name)?,b"mkv ",0)
        };
        let entry = new_entries::pictures(typ,&config,&facts)?;
        let packets = &self.packets;
        let first = packets.first().ok_or_else(|| bad("FLV video without frames"))?;
        let start = packets.iter().map(|p| p.pts).min().unwrap_or(first.pts);
        let end = packets.iter().map(|p| p.pts).max().unwrap_or(first.pts);
        let bias = (first.dts-start).max(0);
        let mut samples = Samples::default();
        let mut previous = 0;
        for (i,p) in packets.iter().enumerate() {
            let duration = if let Some(next) = packets.get(i+1) {
                u32::try_from(next.dts-p.dts).map_err(|_| foreign::too_long())?
            } else if m.frame_ms>0 { m.frame_ms }
            else if tick>0 { tick }
            else if previous>0 { previous }
            else if m.duration_ms>end { u32::try_from(m.duration_ms-end).map_err(|_| foreign::too_long())? }
            else { return Err(limit("FLV has one picture and no frame duration")); };
            if duration==0 { return Err(bad("duplicate FLV video decode time")); }
            previous = duration;
            let shift = i32::try_from(p.pts-p.dts+bias).map_err(|_| foreign::too_long())?;
            samples.push(1,&Sample { offset:p.at,size:p.size,time:samples.length(),duration,shift,
                sync:p.sync,depends:0,entry:0 });
        }
        let length = end-start+i64::from(previous);
        let span = Played { start:start-zero,media:start-first.dts+bias,length };
        let (across,down) = facts.pixel.unwrap_or((1,1));
        let width = f64::from(facts.width)*f64::from(across)/f64::from(down);
        Ok(ForeignTrack {
            handler:*b"vide",entry,timescale:1000,samples,played:vec![span],size:(width,facts.height.into()),
            matrix:[1.,0.,0.,1.,0.,0.],language,language_tag:None,name:String::new(),is_enabled:true,groups:Vec::new(),
        })
    }
}

pub fn read(input: Input) -> R<(Input, Foreign)> {
    let size = input.length();
    let h = input.bytes(0,9)?;
    if h.len()<9 || &h[..3]!=b"FLV" { return Err(bad("missing FLV header")); }
    if h[3]!=1 { return Err(limit("unsupported FLV version")); }
    let flags = h[4];
    let mut pos = u64::from(u32::from_be_bytes([h[5],h[6],h[7],h[8]]));
    if pos<9 || input.bytes(pos,4)?!=[0;4] { return Err(bad("invalid FLV header length or initial tag size")); }
    let mut left_out = Vec::new();
    if pos>9 { left_out.push("FLV header extension".into()); }
    pos += 4;
    let mut audio = Sound::default();
    let mut video = Stream::default();
    let mut metadata = None;
    let mut seen = 0;
    let mut scripts = 0;
    let mut commands = 0;
    let mut count = 0;
    let mut first_video = None;
    while pos<size {
        if size-pos<15 { return Err(bad("truncated FLV tag")); }
        count += 1;
        if count>1_000_000 { return Err(limit("over one million FLV tags")); }
        let mut h = [0;11];
        input.read_at(pos,&mut h)?;
        if h[8..]!=[0;3] { return Err(bad("nonzero FLV stream ID")); }
        let kind = match h[0] {
            8 => Kind::Audio, 9 => Kind::Video, 18 => Kind::Script,
            _ => return Err(limit(&format!("encrypted or unknown FLV tag at byte {pos}"))),
        };
        let length = u32::from_be_bytes([0,h[1],h[2],h[3]]);
        if u64::from(length)>size-pos-15 { return Err(bad(&format!("short FLV payload at byte {pos}"))); }
        let at = pos+11;
        let end = at+u64::from(length);
        if input.bytes(end,4)?!=(length+11).to_be_bytes() {
            return Err(bad(&format!("wrong previous tag size at byte {end}")));
        }
        let timestamp = i32::from_be_bytes([h[7],h[4],h[5],h[6]]);
        let dts = i64::from(timestamp);
        let d = input.bytes(at,length as usize)?;
        let pts = Tag { kind,timestamp,body:&d }.pts()?;
        match kind {
            Kind::Audio => {
                first_video.get_or_insert(false);
                seen |= 4;
                audio.tag(at,dts,&d)?;
            }
            Kind::Video => {
                first_video.get_or_insert(true);
                seen |= 1;
                if d[0]>>4==5 { commands += 1; }
                else { video.video(at,dts,pts,&d)?; }
            }
            Kind::Script => {
                scripts += 1;
                if metadata.is_none() { metadata = Script(&d).data(); }
            }
        }
        pos = end+4;
    }
    if flags!=seen || seen==0 { return Err(bad("FLV header flags disagree with media tags")); }
    if scripts>0 { left_out.push(format!("FLV script data beyond recognized metadata ({scripts} tags)")); }
    if commands>0 { left_out.push(format!("FLV video commands ({commands})")); }
    let m = metadata.unwrap_or_default();
    let language = crate::matroska::language_code(m.language.as_deref().unwrap_or("und"));
    let zero = video.packets.iter().chain(&audio.stream.packets).map(|p| p.pts).min().unwrap_or(0).min(0);
    let mut tracks = Vec::new();
    if flags&1!=0 { tracks.push(video.track(zero,&m,language)?); }
    if flags&4!=0 {
        if audio.stream.packets.is_empty() { return Err(bad("FLV audio without packets")); }
        tracks.push(audio.track(zero,language)?);
    }
    if first_video==Some(false) { tracks.reverse(); }
    let (movie,_) = foreign::movie(input,tracks,Facts { title:m.title,..Default::default() })?;
    Ok((movie,Foreign { format:"flv",size,unrecognized:0,left_out }))
}
