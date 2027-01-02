//! Files that are nothing but one stream of pictures or sound, without a container. They
//! are read as movies with one track, and written from one. Specification:
//! docs/containers-spec.md.
use crate::input::{Input,Source};
use crate::movie::{Movie,Track,Sample,Samples};
use crate::mux::foreign::{self,Foreign,ForeignTrack,Played};
use crate::output::write_failed;
use crate::{PErr,R};
use std::io::Write;

mod audio;
mod obu;
mod plain;
mod video;
mod vvc;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Format {
    Avc, Hevc, Vvc, Mpeg1, Mpeg2, Av1, IvfAv1, IvfVp8, IvfVp9, Ac3, Eac3, Adts, Mp3, Y4m, H261,
}

impl Format {
    pub const ALL:[Self;15]=[
        Self::Avc,Self::Hevc,Self::Vvc,Self::Mpeg1,Self::Mpeg2,Self::Av1,Self::IvfAv1,
        Self::IvfVp8,Self::IvfVp9,Self::Ac3,Self::Eac3,Self::Adts,Self::Mp3,
        Self::Y4m,Self::H261,
    ];

    pub fn name(self) -> &'static str {
        use Format::*;
        match self {
            Avc=>"h264", Hevc=>"hevc", Vvc=>"vvc", Mpeg1=>"mpeg1", Mpeg2=>"mpeg2",
            Av1=>"obu", IvfAv1=>"ivf-av1", IvfVp8=>"ivf-vp8", IvfVp9=>"ivf-vp9",
            Ac3=>"ac3", Eac3=>"eac3", Adts=>"adts", Mp3=>"mp3", Y4m=>"yuv4mpegpipe", H261=>"h261",
        }
    }
}

/// So many bytes in front decide what a file is.
const FRONT:usize=1<<16;

/// What kind of bare stream of pictures `source` is. Those of sound have readers of
/// their own, because a header of theirs can occur in any file.
pub fn pictures_of<S:Source+?Sized>(source:&S) -> R<Option<Format>> {
    let d=source.bytes(0,FRONT)?;
    if d.starts_with(b"DKIF") {
        return Ok(match d.get(8..12) {
            Some(b"AV01") => Some(Format::IvfAv1),
            Some(b"VP80") => Some(Format::IvfVp8),
            Some(b"VP90") => Some(Format::IvfVp9),
            _ => None,
        });
    }
    if d.starts_with(b"YUV4MPEG2 ") { return Ok(Some(Format::Y4m)); }
    if plain::is_h261(&d) { return Ok(Some(Format::H261)); }
    // A temporal delimiter without content, and the sequence header behind it (AV1 §7.5).
    if d.starts_with(&[0x12,0]) && d.get(2).is_some_and(|b| b&0xfa==0x0a) { return Ok(Some(Format::Av1)); }
    let zeros=d.iter().take_while(|&&b| b==0).count();
    if zeros<2 || d.get(zeros)!=Some(&1) { return Ok(None); }
    let mut units=d.windows(5).filter(|w| w[..3]==[0,0,1]).map(|w| (w[3],w[4]));
    if d.get(zeros+1)==Some(&0xb3) {
        // Only MPEG-2 has an extension behind the sequence header (H.262 §6.1.1.6).
        let next=units.find(|u| matches!(u.0,0|0xb5|0xb8));
        return Ok(Some(if next.is_some_and(|u| u.0==0xb5) {Format::Mpeg2} else {Format::Mpeg1}));
    }
    // The first parameter set. None of them is a valid one of the other standards.
    Ok(units.take_while(|u| u.0&0x80==0).find_map(|u| match u {
        (0x40|0x42|0x44,1) => Some(Format::Hevc),
        (0,b) if b&7==1 && matches!(b>>3,13..=16) => Some(Format::Vvc),
        (a,_) if a&31==7 && a&0x60!=0 => Some(Format::Avc),
        _ => None,
    }))
}

/// Read a file for which [`pictures_of`] knows a format, with the pictures per second
/// that it states.
pub fn read_pictures(data:Input) -> R<(Input,Foreign)> {
    let format=pictures_of(&data)?.ok_or_else(||unsupported("there is no bare stream of pictures"))?;
    read(data,format,None)
}

fn invalid(message:&str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",message)
}

fn unsupported(message:&str) -> PErr {
    crate::unsupported("unsupported_format",message)
}

fn missing_rate(likely:Option<(u32,u32)>) -> PErr {
    let Some((above,below))=likely else {
        return crate::unsupported("missing_frame_rate","the stream does not state how many pictures per second it has; `remux --input-rate 25` or `--input-rate 30000/1001` makes a movie of it");
    };
    let rate=if below==1 { above.to_string() } else { format!("{above}/{below}") };
    let message=format!("the stream does not state that its pictures follow each other evenly. Its clock suggests {rate} per second: `remux --input-rate {rate}` makes a movie of it");
    PErr { details:Some(format!("{{\"likely_rate\":\"{rate}\"}}")), ..crate::unsupported("missing_frame_rate",&message) }
}

fn boxed(name:&[u8;4],payload:&[u8]) -> R<Vec<u8>> {
    let length=u32::try_from(payload.len()).ok().and_then(|n| n.checked_add(8))
        .ok_or_else(||unsupported("decoder configuration exceeds a 32-bit box"))?;
    Ok([&length.to_be_bytes()[..],name,payload].concat())
}

fn memory(bytes:Vec<u8>) -> Input { bytes.into() }

struct Stream {
    data:Input,
    entry:Vec<u8>,
    size:Option<(f64,f64)>,
    scale:u32,
    samples:Samples,
    played:Vec<Played>,
    left_out:Vec<String>,
}

/// Rate, if supplied, is frames per second as a positive rational.
/// The returned Input is a movie view, just as for other foreign readers.
pub fn read(data:Input,format:Format,rate:Option<(u32,u32)>) -> R<(Input,Foreign)> {
    use Format::*;
    if matches!(rate,Some((0,_)|(_,0))) { return Err(invalid("zero in frame rate")); }
    let size=data.length();
    if size==0 { return Err(invalid("empty elementary stream at byte 0")); }
    let stream=match format {
        Avc|Hevc|Mpeg1|Mpeg2 => video::read(data,format,rate)?,
        Vvc => vvc::read(data,rate)?,
        Y4m => plain::y4m(data,rate)?,
        H261 => plain::h261(data,rate)?,
        Av1|IvfAv1|IvfVp8|IvfVp9 => obu::read(data,format,rate)?,
        Ac3|Eac3|Adts|Mp3 => {
            if rate.is_some() { return Err(unsupported("audio timing comes from the frame headers")); }
            audio::read(data,format)?
        }
    };
    if stream.scale==0 || stream.samples.count()==0 || stream.samples.length()<=0 {
        return Err(invalid("no timed samples in elementary stream"));
    }
    if stream.played.is_empty() {
        return Err(invalid("no playable media interval in elementary stream"));
    }
    for play in &stream.played {
        if play.length<=0 || play.start.checked_add(play.length).is_none() || play.media.checked_add(play.length).is_none() {
            return Err(invalid("invalid elementary playback interval"));
        }
    }
    if stream.samples.count()>u32::MAX as usize || stream.data.length()>i64::MAX as u64 {
        return Err(unsupported("elementary stream exceeds movie size limits"));
    }
    let groups=if format==Adts {foreign::roll(stream.samples.count() as u32,1)?} else {Vec::new()};
    let track=ForeignTrack {
        handler:if stream.size.is_some() {*b"vide"} else {*b"soun"},
        entry:stream.entry,timescale:stream.scale,samples:stream.samples,played:stream.played,
        size:stream.size.unwrap_or_default(),matrix:[1.,0.,0.,1.,0.,0.],language:*b"und",
        language_tag:None,name:String::new(),is_enabled:true,groups,
    };
    let (movie,_)=foreign::movie(stream.data,vec![track],foreign::Facts::default())?;
    Ok((movie,Foreign { format:format.name(),size,unrecognized:0,left_out:stream.left_out }))
}

fn entry<'a>(movie:&'a Movie,track:&Track) -> R<&'a [u8]> {
    let [(_,range)]=track.entries.as_slice() else {
        return Err(unsupported("elementary output needs one sample description"));
    };
    movie.moov.get(range.clone()).filter(|e| e.len()>=8)
        .ok_or_else(||invalid("missing sample description"))
}

fn packet(movie:&Movie,sample:&Sample) -> R<Vec<u8>> {
    let n=sample.size as usize;
    if n==0 || sample.offset>movie.len || u64::from(sample.size)>movie.len-sample.offset {
        return Err(invalid(&format!("invalid sample at byte {}",sample.offset)));
    }
    if n>64<<20 { return Err(unsupported("elementary packet exceeds 64 MiB")); }
    let mut data=vec![0;n];
    movie.read(sample.offset,&mut data)?;
    Ok(data)
}

/// Write all coded samples of one track, including decoder preroll.
/// Movie edits are not a way of cutting a coded elementary stream.
pub fn write(movie:&Movie,number:usize,format:Format,out:&mut dyn Write) -> R<()> {
    let track=movie.tracks.get(number).ok_or_else(||unsupported("no such track"))?;
    if track.samples.count()==0 || track.timescale==0 { return Err(invalid("empty or untimed track")); }
    entry(movie,track)?;
    use Format::*;
    match format {
        Avc|Hevc|Mpeg1|Mpeg2 => video::write(movie,track,format,out),
        Vvc => vvc::write(movie,track,out),
        Av1|IvfAv1|IvfVp8|IvfVp9 => obu::write(movie,track,format,out),
        Ac3|Eac3|Adts|Mp3 => audio::write(movie,track,format,out),
        Y4m|H261 => Err(unsupported(&format!("{} is read and not written",format.name()))),
    }
}
