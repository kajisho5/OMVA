//! ISO/IEC 13818-1 access units and a constant-rate, single-program transport stream.
use super::{adts,annex_b,bad,bytes,limit,packets,scale,Packet};
use crate::movie::{Movie,Track};
use crate::ts_writer::{Codec,Mux,Unit};
use crate::R;
use std::io::{Seek,Write};

pub(super) const CLOCK:u32 = 90000;
pub(super) const TURN:u64 = 1<<33;
pub(super) const LEAD:u64 = 45000;

pub(super) fn codecs(movie:&Movie,program:bool) -> R<Vec<Codec>> {
    if !(1..=16).contains(&movie.tracks.len()) { return Err(limit("use one to sixteen MPEG tracks")); }
    movie.tracks.iter().map(|t| Ok(match t.codec.as_str() {
        "h264"=>Codec::H264,
        "hevc"=>Codec::Hevc,
        "mpeg1video"=>Codec::Mpeg1,
        "mpeg2video"=>Codec::Mpeg2,
        "mp1"|"mp2"|"mp3" if t.sample_rate.is_some_and(|r| r<32000)=>Codec::Audio2,
        "mp1"|"mp2"|"mp3"=>Codec::Audio1,
        "aac"=>Codec::Aac,
        "ac3"=>Codec::Ac3,
        "pcm_s16le"|"pcm_s16be" if program && matches!(t.sample_rate,Some(48000|96000))
            && matches!(t.channels,Some(1..=8)) => Codec::Aes3,
        "pcm_s16le"|"pcm_s16be"|"pcm_s24le"|"pcm_s24be" if !program && t.sample_rate==Some(48000)
            && matches!(t.channels,Some(2|4|6|8)) => Codec::Aes3,
        other=>return Err(limit(&format!("cannot packetize {other} at {:?} Hz with {:?} channels in this MPEG profile",
            t.sample_rate,t.channels))),
    })).collect()
}

// H.222.0 §§2.14 and 2.17 require a delimiter before the parameter sets.
// The broadest picture type allows I, P and B slices.
pub(super) fn video(movie:&Movie,p:Packet,hevc:bool) -> R<Vec<u8>> {
    let data = annex_b(movie,p)?;
    let mut out = Vec::with_capacity(data.len()+7);
    if hevc { out.extend([0,0,0,1,70,1,0x50]); }
    else { out.extend([0,0,0,1,9,0xf0]); }
    let mut rest = &data[..];
    while !rest.is_empty() {
        let unit = rest.strip_prefix(&[0,0,0,1]).ok_or_else(|| bad("missing Annex B start code"))?;
        let end = unit.windows(4).position(|w| w==[0,0,0,1]).unwrap_or(unit.len());
        if end<=usize::from(hevc) { return Err(bad("short NAL header")); }
        let delimiter = if hevc { unit[0]>>1&63==35 } else { unit[0]&31==9 };
        if !delimiter { out.extend_from_slice(&rest[..end+4]); }
        rest = &unit[end..];
    }
    Ok(out)
}

pub(super) fn payload(movie:&Movie,p:Packet,codec:Codec) -> R<Vec<u8>> {
    let data = match codec {
        Codec::H264|Codec::Hevc=>video(movie,p,codec==Codec::Hevc)?,
        Codec::Aac=>adts(movie,p)?,
        _=>bytes(movie,p.sample)?,
    };
    if data.is_empty() { return Err(bad("empty MPEG access unit")); }
    Ok(data)
}

// SMPTE 302M-2007 §§5–7. A pair of AES3 subframes occupies five or seven
// bytes. The first bit on the wire is the low bit of the first data word.
fn aes3(t:&Track,pcm:&[u8],phase:&mut usize) -> R<Vec<u8>> {
    let ch = t.channels.unwrap_or(0) as usize;
    let width = if t.codec.starts_with("pcm_s16") { 2 } else { 3 };
    let pairs = pcm.chunks_exact(2*width);
    if ch==0 || !pcm.len().is_multiple_of(width*ch) { return Err(bad("partial AES3 frame")); }
    let size = u16::try_from(pairs.len()*(2*width+1)).map_err(|_| limit("AES3 access unit exceeds 65535 bytes"))?;
    let mut out = Vec::with_capacity(4+usize::from(size));
    out.extend(size.to_be_bytes());
    out.extend([((ch/2-1)<<6) as u8,if width==2 {0} else {32}]);
    let word = |data:&[u8]| {
        let append = |n:u64,b:&u8| (n<<8)|u64::from(*b);
        if t.codec.ends_with("le") { data.iter().rev().fold(0,append) }
        else { data.iter().fold(0,append) }
    };
    let bits = width*8+4;
    for frame in pcm.chunks_exact(ch*width) {
        for pair in frame.chunks_exact(2*width) {
            let flag = u64::from(*phase==0)<<(bits-1);
            let group = word(&pair[..width])|flag|(word(&pair[width..])<<bits);
            out.extend_from_slice(&group.reverse_bits().to_be_bytes()[..2*width+1]);
        }
        *phase = (*phase+1)%192;
    }
    Ok(out)
}

pub(super) struct Plan {
    pub origin:u64,
    pub bitrate:u32,
    pub end:u64,
    start:i64,
}

impl Plan {
    pub fn times(&self,movie:&Movie,p:Packet) -> R<(u64,u64)> {
        let rate = movie.tracks[p.track].timescale;
        let relative = |t| {
            let ticks = i128::from(scale(t,rate,CLOCK)?)-i128::from(self.start)+i128::from(LEAD);
            u64::try_from(ticks).map_err(|_| limit("MPEG clock overflow"))
        };
        let (pts,dts) = (relative(p.pts)?,relative(p.dts)?);
        if pts<dts || dts<LEAD || pts-dts>=TURN/2 { return Err(limit("invalid MPEG composition offset")); }
        Ok((pts,dts))
    }
}

// Count access units in quarter-second windows. Two windows fit within
// the decoder lead. Allow additional packets for PCR and repeated tables.
// Rewind only the movie iterators, never the writer.
pub(super) fn plan(movie:&Movie,codecs:&[Codec],program:bool) -> R<Plan> {
    let mut iter = packets(movie)?;
    let first = iter.next().ok_or_else(|| bad("no MPEG samples"))?;
    let start = scale(first.dts,movie.tracks[first.track].timescale,CLOCK)?;
    // A clock that begins shortly before 0 would turn round right behind the start, which
    // players take for a break.
    let origin = (start.max(LEAD as i64) as u64-LEAD)%TURN;
    let mut result = Plan {origin,start,bitrate:0,end:0};
    let mut total = 0u128;
    let (mut window,mut used,mut peak) = (0,0u64,0u64);
    for p in std::iter::once(first).chain(iter) {
        let (_,dts) = result.times(movie,p)?;
        let at = dts-LEAD;
        let track = &movie.tracks[p.track];
        let duration = scale(i64::from(p.sample.duration),track.timescale,CLOCK)? as u64;
        result.end = result.end.max(at.saturating_add(duration));
        let index = at/(u64::from(CLOCK)/4);
        if index!=window { window = index; used = 0; }
        let codec = codecs[p.track];
        let mut n = match codec {
            Codec::H264|Codec::Hevc=>payload(movie,p,codec)?.len() as u64,
            Codec::Aac=>u64::from(p.sample.size)+7,
            Codec::Aes3 if !program=>u64::from(p.sample.size)*5/4+4,
            _=>u64::from(p.sample.size),
        };
        if program {
            n += n.div_ceil(if codec==Codec::Aes3 { 1024 } else { 1700 })*80;
        } else { n = (n+19).div_ceil(184)*188; }
        total += u128::from(n);
        used = used.checked_add(n).ok_or_else(|| limit("MPEG bandwidth overflow"))?;
        peak = peak.max(used);
    }
    result.bitrate = u32::try_from(peak.saturating_mul(40).max(500000)).map_err(|_| limit("MPEG peak bit rate too high"))?;
    if result.end>u64::MAX/600 { return Err(limit("MPEG clock overflow")); }
    // A forged duration must not turn a small elementary stream into
    // hours of null packets. Permit sparse starts and highly variable
    // payloads, with a finite stuffing budget tied to framed media size.
    // A pack in each 0.6 s, or the clock and the tables of a transport stream.
    let padding = if program { u128::from(result.end)*14/54000 }
        else { u128::from(result.end)*36*188/90000 };
    if padding>(8<<20)+64*total {
        return Err(limit("excessive MPEG padding for sample data size, check timestamps and durations"));
    }
    Ok(result)
}

// 16 packets, and much less than the lead of the decoder.
const GROUP:usize = 16*184-14;
const GROUP_TIME:u64 = 9000;

/// Frames of sound that wait for others.
#[derive(Default)]
struct Group {
    data:Vec<u8>,
    start:u64,
    next:u64,
}

impl Group {
    fn send<W:Write>(&mut self,mux:&mut Mux<W>,codec:Codec,track:usize) -> R<()> {
        if self.data.is_empty() { return Ok(()); }
        mux.send(codec,&Unit {track,send_at:self.start-LEAD,pts:self.start,dts:None,data:&self.data})?;
        self.data.clear();
        Ok(())
    }
}

pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W) -> R<()> {
    let codecs = codecs(movie,false)?;
    let plan = plan(movie,&codecs,false)?;
    let mut mux = Mux::new(out,&codecs,plan.bitrate,plan.origin)?;
    let mut phases = [0;16];
    let mut groups:[Group;16] = Default::default();
    for p in packets(movie)? {
        let track = p.track;
        let codec = codecs[track];
        let (pts,dts) = plan.times(movie,p)?;
        let mut data = payload(movie,p,codec)?;
        // The clock does not run backwards: what waits must not fall behind it, for example
        // because this was the last frame of its track.
        for (i,group) in groups.iter_mut().enumerate() {
            if group.start+GROUP_TIME<dts { if let Some(&codec) = codecs.get(i) { group.send(&mut mux,codec,i)?; } }
        }
        if codec==Codec::Aes3 { data = aes3(&movie.tracks[track],&data,&mut phases[track])?; }
        if !matches!(codec,Codec::Aac|Codec::Ac3|Codec::Audio1|Codec::Audio2) {
            mux.send(codec,&Unit {track,send_at:dts-LEAD,pts,dts:(dts!=pts).then_some(dts),data:&data})?;
            continue;
        }
        // Several frames of sound share a packet, which states the time of the first one.
        let length = scale(i64::from(p.sample.duration),movie.tracks[track].timescale,CLOCK)? as u64;
        let group = &mut groups[track];
        let fits = group.data.len()+data.len()<=GROUP && pts.saturating_sub(group.start)<=GROUP_TIME && pts.abs_diff(group.next)<=1;
        if !fits { group.send(&mut mux,codec,track)?; }
        if group.data.is_empty() { group.start = pts; }
        group.data.append(&mut data);
        group.next = pts+length;
    }
    for (track,group) in groups.iter_mut().enumerate() {
        if let Some(&codec) = codecs.get(track) { group.send(&mut mux,codec,track)?; }
    }
    mux.wait(plan.end)
}
