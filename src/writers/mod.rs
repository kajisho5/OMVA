//! Write an existing Movie to a seekable destination, starting at byte zero.
//! The caller owns the new, empty file and commits it only after success.
use crate::movie::{Movie,Sample,Track};
use crate::sample_entry::{entry_content,read_esds};
use crate::{corrupt,unsupported,PErr,R};

fn bad(message:&str) -> PErr { corrupt("invalid_bitstream",message) }
fn limit(message:&str) -> PErr { unsupported("unsupported_format",message) }
fn io(e:std::io::Error) -> PErr { PErr::new("io_error","write_failed",e.to_string()) }

fn scale(t:i64,from:u32,to:u32) -> R<i64> {
    if from==0 || to==0 { return Err(bad("zero media clock")); }
    let n = i128::from(t)*i128::from(to);
    i64::try_from((n+i128::from(from/2)).div_euclid(i128::from(from))).map_err(|_| limit("media clock overflow"))
}

// These formats have no general MP4 edit programs. Preserve encoded
// preroll and translate a leading empty edit into an initial timestamp.
pub(crate) fn offset(movie:&Movie,i:usize) -> R<i64> {
    let t = movie.tracks.get(i).ok_or_else(|| bad("unknown track"))?;
    if t.timescale==0 || movie.timescale==0 || t.samples.count()==0 { return Err(bad("empty track or zero clock")); }
    if t.entries.len()!=1 || t.samples.chunks().iter().any(|c| c.entry!=0) {
        return Err(limit("expected one sample description per track"));
    }
    let mut start = 0i64;
    let mut media = None;
    for e in t.edits.iter().flatten() {
        if media.is_some() || e.media_rate!=65536 { return Err(limit("edit list needs playback before writing")); }
        if e.media_time<0 {
            start = start.checked_add(i64::try_from(e.segment_duration).map_err(|_| limit("edit too long"))?)
                .ok_or_else(|| limit("edit clock overflow"))?;
        } else { media = Some(e.media_time); }
    }
    if t.edits.is_some() && media.is_none() { return Err(limit("track has no played samples")); }
    let at = scale(start,movie.timescale,t.timescale)?-media.unwrap_or(0);
    let bound = i64::MAX/8;
    if at.unsigned_abs()>bound as u64 || t.samples.time(0).unsigned_abs()>bound as u64 || t.samples.length()>bound {
        return Err(limit("media clock exceeds timestamp range"));
    }
    Ok(at)
}

#[derive(Clone,Copy)]
struct Packet {
    track:usize,
    sample:Sample,
    dts:i64,
    pts:i64,
}

struct Lane<'a> {
    track:&'a Track,
    next:std::iter::Peekable<crate::movie::Iter<'a>>,
    offset:i64,
}

fn packets(movie:&Movie) -> R<impl Iterator<Item=Packet> + '_> {
    if movie.tracks.is_empty() { return Err(bad("movie without tracks")); }
    let mut lanes = vec![];
    for (i,t) in movie.tracks.iter().enumerate() {
        lanes.push(Lane {track:t,next:t.samples.iter().peekable(),offset:offset(movie,i)?});
    }
    Ok(std::iter::from_fn(move || {
        let mut earliest = None;
        for (i,lane) in lanes.iter_mut().enumerate() {
            let Some(s) = lane.next.peek() else { continue };
            let time = i128::from(s.time+lane.offset);
            let rate = i128::from(lane.track.timescale);
            if earliest.is_none_or(|(_,a,b)| time*b<a*rate) { earliest = Some((i,time,rate)); }
        }
        let (track,_,_) = earliest?;
        let lane = &mut lanes[track];
        let mut sample = lane.next.next()?;
        if (lane.track.codec.starts_with("pcm_") || matches!(lane.track.codec.as_str(),"alaw"|"mulaw")) && sample.duration==1 && sample.shift==0 {
            while sample.duration<1024 {
                let Some(s) = lane.next.peek() else { break };
                if s.duration!=1 || s.shift!=0 || sample.offset.checked_add(sample.size.into())!=Some(s.offset) { break; }
                let Some(n) = sample.size.checked_add(s.size) else { break };
                sample.duration+=1;
                sample.size = n;
                lane.next.next();
            }
        }
        let dts = sample.time+lane.offset;
        Some(Packet {track,sample,dts,pts:dts+i64::from(sample.shift)})
    }))
}

fn bytes(movie:&Movie,s:Sample) -> R<Vec<u8>> {
    if s.size>64<<20 { return Err(limit("coded packet exceeds 64 MiB")); }
    let mut v = vec![0;s.size as usize];
    movie.read(s.offset,&mut v)?;
    Ok(v)
}

fn config(movie:&Movie,i:usize) -> R<Vec<u8>> {
    let t = movie.tracks.get(i).ok_or_else(|| bad("missing track configuration"))?;
    let (_,r) = t.entries.first().ok_or_else(|| bad("missing sample entry"))?;
    let d = movie.moov.get(r.clone()).ok_or_else(|| bad("invalid sample entry bounds"))?;
    let name = match t.codec.as_str() {
        "h264"=>b"avcC","hevc"=>b"hvcC","av1"=>b"av1C","vp9"=>b"vpcC",
        "opus"=>b"dOps","flac"=>b"dfLa","ac3"=>b"dac3","eac3"=>b"dec3",
        "aac"|"vorbis"=>{
            let a = read_esds(d,t.stsd_version,0,d.len()).asc;
            if a.is_empty() { return Err(bad("missing decoder configuration in esds")); }
            return Ok(a);
        }
        _=>return Err(limit("no decoder configuration for this codec")),
    };
    entry_content(d,t.stsd_version,t.kind=="audio",name).map(<[u8]>::to_vec).ok_or_else(|| bad("missing codec configuration"))
}

fn number(d:&mut &[u8],width:usize) -> R<usize> {
    let (b,rest) = d.split_at_checked(width).ok_or_else(|| bad("short NAL length"))?;
    *d = rest;
    Ok(b.iter().fold(0,|n,&v| n*256+usize::from(v)))
}

fn nal(out:&mut Vec<u8>,d:&mut &[u8],width:usize,hevc:bool) -> R<()> {
    let n = number(d,width)?;
    let (unit,rest) = d.split_at_checked(n).ok_or_else(|| bad("NAL length exceeds packet"))?;
    if n==0 || unit[0]&128!=0 { return Err(bad("invalid NAL header")); }
    // H.265 §7.4.2.2. The second header byte carries
    // nuh_temporal_id_plus1, including on parameter sets.
    if hevc && (n<2 || unit[1]&7==0) { return Err(bad("invalid HEVC NAL temporal id")); }
    out.extend([0,0,0,1]);
    out.extend(unit);
    *d = rest;
    Ok(())
}

/// How many bytes state the length of a NAL unit, and the units of the configuration
/// record of H.264 or HEVC.
pub(crate) fn parameter_sets(movie:&Movie,i:usize) -> R<(usize,Vec<Vec<u8>>)> {
    let cfg = config(movie,i)?;
    let hevc = movie.tracks[i].codec=="hevc";
    let (width,data) = record(&cfg,hevc)?;
    // None of them contains a start code: the decoder would end it there.
    let mut units:Vec<Vec<u8>> = vec![];
    let mut rest = &data[..];
    while let Some(unit) = rest.strip_prefix(&[0,0,0,1]) {
        let end = unit.windows(4).position(|w| w==[0,0,0,1]).unwrap_or(unit.len());
        units.push(unit[..end].to_vec());
        rest = &unit[end..];
    }
    Ok((width,units))
}

// ISO/IEC 14496-15 records (docs/frame-extract-spec.md section 3.3). The
// width of NAL unit lengths, and the parameter sets behind start codes.
fn record(cfg:&[u8],hevc:bool) -> R<(usize,Vec<u8>)> {
    let pos = if hevc {21} else {4};
    if cfg.len()<pos+2 || cfg[0]!=1 || cfg[pos]&3==2 { return Err(bad("invalid NAL configuration record")); }
    let mut out = vec![];
    let mut rest = &cfg[pos+2..];
    if hevc {
        for _ in 0..cfg[22] {
            let kind = number(&mut rest,1)?&63;
            for _ in 0..number(&mut rest,2)? {
                let first = out.len();
                nal(&mut out,&mut rest,2,hevc)?;
                if usize::from(out[first+4]>>1&63)!=kind { return Err(bad("wrong HEVC array type")); }
            }
        }
    } else {
        for _ in 0..cfg[5]&31 { nal(&mut out,&mut rest,2,hevc)?; }
        for _ in 0..number(&mut rest,1)? { nal(&mut out,&mut rest,2,hevc)?; }
    }
    Ok((usize::from(cfg[pos]&3)+1,out))
}

/// A picture with start codes, and the parameter sets in front of a key picture. If there is
/// a `delimiter`, it stands in front of them and takes the place of those of the source.
fn annex_b(movie:&Movie,p:Packet,delimiter:&[u8]) -> R<Vec<u8>> {
    let cfg = config(movie,p.track)?;
    let hevc = movie.tracks[p.track].codec=="hevc";
    let (width,sets) = record(&cfg,hevc)?;
    let data = bytes(movie,p.sample)?;
    let mut out = Vec::with_capacity(delimiter.len()+sets.len()+data.len()+64);
    out.extend(delimiter);
    if p.sample.sync { out.extend(sets); }
    let mut rest = &data[..];
    if rest.is_empty() { return Err(bad("empty video packet")); }
    while !rest.is_empty() {
        let start = out.len();
        nal(&mut out,&mut rest,width,hevc)?;
        let first = out[start+4];
        let is_delimiter = if hevc { first>>1&63==35 } else { first&31==9 };
        if is_delimiter && !delimiter.is_empty() { out.truncate(start); }
    }
    Ok(out)
}

fn adts(movie:&Movie,p:Packet) -> R<Vec<u8>> {
    let asc = config(movie,p.track)?;
    if asc.len()<2 { return Err(bad("short AudioSpecificConfig")); }
    let profile = asc[0]>>3;
    let freq = (asc[0]&7)<<1 | asc[1]>>7;
    let channels = asc[1]>>3&15;
    if !(1..=4).contains(&profile) || freq>12 || !(1..=7).contains(&channels) || asc[1]&7!=0 {
        return Err(limit("AAC configuration cannot be represented by the ADTS header"));
    }
    if p.sample.size==0 || p.sample.size>8184 { return Err(bad("invalid ADTS packet length")); }
    let n = p.sample.size+7;
    let mut out = vec![0xff,0xf1,(profile-1)<<6|freq<<2|channels>>2,channels<<6|(n>>11) as u8,
        (n>>3) as u8,(n as u8)<<5|31,252];
    out.extend(bytes(movie,p.sample)?);
    Ok(out)
}
pub mod pcm;
pub mod ogg;
pub mod avi;
pub mod flv;
pub mod ts;
pub mod mpeg_ps;
mod vorbis;
pub mod mxf;

#[test]
fn check_both_bytes_of_hevc_nal_headers() {
    let mut out = Vec::new();
    for bytes in [&[1,2][..],&[2,2,0],&[2,2,248],&[2,130,1],&[0]] {
        assert!(nal(&mut out,&mut &bytes[..],1,true).is_err());
        assert!(out.is_empty());
    }
    nal(&mut out,&mut &[2,2,1][..],1,true).unwrap();
    nal(&mut out,&mut &[1,9][..],1,false).unwrap();
    assert_eq!(out,[0,0,0,1,2,1,0,0,0,1,9]);
}
