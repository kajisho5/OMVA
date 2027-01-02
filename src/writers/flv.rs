//! Adobe FLV 10.1 Annex E and Enhanced RTMP v2, single-track audio and
//! video headers. Decode times are milliseconds. Composition offsets have
//! a sign and are relative to the decode time of the same packet.
use super::{bad,config,io,limit,packets,scale};
use crate::flv::{Kind,Tag};
use crate::movie::{Movie,Track};
use crate::R;
use std::io::{Write,Seek,SeekFrom};

fn emit(out:&mut impl Write,kind:Kind,time:i32,body:&[u8]) -> R<()> {
    Tag {kind,timestamp:time,body}.pts()?;
    let size = body.len() as u32;
    let code = match kind {Kind::Video=>9,Kind::Audio=>8,Kind::Script=>18};
    let [a,b,c,d] = time.to_be_bytes();
    out.write_all(&[code]).map_err(io)?;
    out.write_all(&size.to_be_bytes()[1..]).map_err(io)?;
    out.write_all(&[b,c,d,a,0,0,0]).map_err(io)?;
    out.write_all(body).map_err(io)?;
    out.write_all(&(size+11).to_be_bytes()).map_err(io)
}

struct Format {
    kind:Kind,
    sequence:Vec<u8>,
    prefix:Vec<u8>,
    composition:bool,
}

fn video(movie:&Movie,i:usize) -> R<Format> {
    let t = &movie.tracks[i];
    let (mut sequence,prefix,composition) = match t.codec.as_str() {
        "h264"=>(vec![0x17,0,0,0,0],vec![7,1],true),
        "hevc"=>(b"\x90hvc1".to_vec(),b"\x81hvc1".to_vec(),true),
        "av1"=>(b"\x90av01".to_vec(),b"\x81av01".to_vec(),false),
        "vp9"=>(b"\x90vp09".to_vec(),b"\x81vp09".to_vec(),false),
        "flv1"| "flashsv"| "vp6f"| "vp6a"| "flashsv2"=>{
            let code = match t.codec.as_str() {
                "flv1"=>2,"flashsv"=>3,"vp6f"=>4,"vp6a"=>5,_=>6,
            };
            (Vec::new(),vec![code],false)
        }
        _=>return Err(limit(&format!("unsupported FLV video codec {}",t.codec))),
    };
    if !sequence.is_empty() {
        let data = config(movie,i)?;
        let start = if t.codec=="vp9" {4} else {0};
        let config = data.get(start..).filter(|v| !v.is_empty()).ok_or_else(|| bad("missing FLV video configuration"))?;
        match t.codec.as_str() {
            "h264" if config.len()<7 || config[0]!=1 || config[4]&3==2=>return Err(bad("invalid FLV AVC configuration")),
            "hevc" if config.len()<23 || config[0]!=1 || config[21]&3==2=>return Err(bad("invalid FLV HEVC configuration")),
            _=>()
        }
        sequence.extend(config);
    }
    Ok(Format {kind:Kind::Video,sequence,prefix,composition})
}

fn legacy_audio(t:&Track) -> R<u8> {
    let mp3 = t.codec=="mp3";
    let rate = match t.sample_rate {
        Some(5512) if !mp3=>0,
        Some(11025)=>1,
        Some(22050)=>2,
        Some(44100)=>3,
        // MP3 has an explicit sample rate in each frame.
        Some(8000|12000|16000|24000|32000|48000) if mp3=>3,
        _ if mp3=>return Err(limit("invalid FLV MP3 sample rate")),
        _=>return Err(limit("FLV PCM needs 5512, 11025, 22050 or 44100 Hz")),
    };
    let channel = match t.channels {
        Some(1)=>0,Some(2)=>1,_=>return Err(limit("legacy FLV needs mono or stereo sound")),
    };
    let code = if mp3 {2} else {3};
    let bits = if t.codec=="pcm_u8" {0} else {2};
    Ok(code<<4 | rate<<2 | bits | channel)
}

fn audio(movie:&Movie,i:usize) -> R<Format> {
    let t = &movie.tracks[i];
    let (sequence,prefix) = match t.codec.as_str() {
        "aac"=>{
            let mut sequence = vec![0xaf,0];
            let asc = config(movie,i)?;
            crate::sample_entry::aac_frames(&asc).ok_or_else(|| bad("invalid FLV AudioSpecificConfig"))?;
            sequence.extend(asc);
            (sequence,vec![0xaf,1])
        }
        "mp3"|"pcm_s16le"|"pcm_u8"=>(Vec::new(),vec![legacy_audio(t)?]),
        "ac3"=>(Vec::new(),b"\x91ac-3".to_vec()),
        "eac3"=>(Vec::new(),b"\x91ec-3".to_vec()),
        "flac"=>{
            let data = config(movie,i)?;
            let streaminfo = data.get(4..42).filter(|d| d[0]&127==0 && d[1..4]==[0,0,34])
                .ok_or_else(|| bad("FLV needs FLAC STREAMINFO"))?;
            let mut sequence = b"\x90fLaCfLaC".to_vec();
            sequence.push(128);
            sequence.extend(&streaminfo[1..]);
            (sequence,b"\x91fLaC".to_vec())
        }
        "opus"=>{
            // RFC 7845 §5.1 uses little endian numbers, unlike dOps.
            let data = config(movie,i)?;
            let [0,ch,a,b,c,d,e,f,g,h,family,rest @ ..] = &data[..] else {
                return Err(bad("short or unknown Opus configuration"));
            };
            if *ch==0 || (*family==0 && *ch>2) || (*family!=0 && rest.len()!=usize::from(*ch)+2) {
                return Err(bad("invalid FLV Opus channel map"));
            }
            let mut sequence = b"\x90OpusOpusHead".to_vec();
            sequence.extend([1,*ch,*b,*a,*f,*e,*d,*c,*h,*g,*family]);
            if *family!=0 { sequence.extend(rest); }
            (sequence,b"\x91Opus".to_vec())
        }
        _=>return Err(limit(&format!("unsupported FLV audio codec {}",t.codec))),
    };
    Ok(Format {kind:Kind::Audio,sequence,prefix,composition:false})
}

fn metadata(movie:&Movie,duration:i64) -> Vec<u8> {
    let mut fields = vec![("duration",duration as f64/1000.0)];
    for t in &movie.tracks {
        if t.kind=="video" {
            if let Some(n) = t.width { fields.push(("width",f64::from(n))); }
            if let Some(n) = t.height { fields.push(("height",f64::from(n))); }
            if let Some(p) = t.samples.iter().next().filter(|p| p.duration>0) {
                fields.push(("framerate",f64::from(t.timescale)/f64::from(p.duration)));
            }
        } else if let Some(rate) = t.sample_rate { fields.push(("audiosamplerate",f64::from(rate))); }
    }
    let mut d = b"\x02\0\x0aonMetaData\x08".to_vec();
    d.extend((fields.len() as u32).to_be_bytes());
    for (name,value) in fields {
        d.extend((name.len() as u16).to_be_bytes());
        d.extend(name.as_bytes());
        d.push(0);
        d.extend(value.to_be_bytes());
    }
    d.extend([0,0,9]);
    d
}

/// Write the header, sequence tags and interleaved packets without
/// retaining preceding media. Translate negative decode preroll together.
pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W) -> R<()> {
    if out.seek(SeekFrom::End(0)).map_err(io)?!=0 { return Err(bad("FLV output must be empty")); }
    let mut flags = 0;
    let mut formats = Vec::new();
    for (i,t) in movie.tracks.iter().enumerate() {
        let format = match t.kind {
            "video" if flags&1==0=>{ flags |= 1; video(movie,i)? }
            "audio" if flags&4==0=>{ flags |= 4; audio(movie,i)? }
            _=>return Err(limit("FLV supports one video track and one audio track")),
        };
        formats.push(format);
    }
    let mut zero = 0;
    let mut end = 0;
    let mut count = 1 + formats.iter().filter(|f| !f.sequence.is_empty()).count();
    for p in packets(movie)? {
        count += 1;
        if count>1_000_000 { return Err(limit("over one million FLV tags")); }
        let clock = movie.tracks[p.track].timescale;
        let format = &formats[p.track];
        let header = format.prefix.len()+if format.composition {3} else {0};
        if p.sample.size==0 || p.sample.size as usize>0xffffff-header { return Err(limit("FLV packet size outside tag range")); }
        zero = zero.min(scale(p.dts,clock,1000)?);
        let until = p.pts.checked_add(p.sample.duration.into()).ok_or_else(|| limit("FLV end time overflow"))?;
        end = end.max(scale(until,clock,1000)?);
    }
    let duration = end.checked_sub(zero).ok_or_else(|| limit("FLV duration overflow"))?;
    out.write_all(&[b'F',b'L',b'V',1,flags,0,0,0,9,0,0,0,0]).map_err(io)?;
    emit(out,Kind::Script,0,&metadata(movie,duration))?;
    for f in &formats {
        if !f.sequence.is_empty() { emit(out,f.kind,0,&f.sequence)?; }
    }
    let mut body = Vec::new();
    for p in packets(movie)? {
        let f = &formats[p.track];
        let clock = movie.tracks[p.track].timescale;
        let dts = scale(p.dts,clock,1000)?;
        let pts = scale(p.pts,clock,1000)?;
        let timestamp = dts.checked_sub(zero).and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| limit("FLV timestamp exceeds signed milliseconds"))?;
        body.clear();
        body.extend(&f.prefix);
        if f.kind==Kind::Video { body[0] |= if p.sample.sync {0x10} else {0x20}; }
        if f.composition {
            let offset = pts.checked_sub(dts).filter(|v| (-8388608..8388608).contains(v))
                .ok_or_else(|| limit("FLV composition offset exceeds 24 bits"))?;
            body.extend(&(offset as i32).to_be_bytes()[1..]);
        } else if pts!=dts { return Err(limit("this FLV codec cannot represent composition offsets")); }
        let start = body.len();
        body.resize(start+p.sample.size as usize,0);
        movie.read(p.sample.offset,&mut body[start..])?;
        emit(out,f.kind,timestamp,&body)?;
    }
    Ok(())
}
