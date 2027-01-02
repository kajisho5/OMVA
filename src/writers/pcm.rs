//! PCM packet boundaries carry no timestamps. Preserve every audio frame
//! and repack only byte order and integer bias for the selected container.
use super::{bad,bytes,io,limit,offset,packets,scale};
use crate::movie::{Movie,Track};
use crate::pcm_files::{self,Audio,Container,Format,Kind};
use crate::R;
use std::io::{Seek,Write};

pub(crate) fn format(t:&Track) -> R<Format> {
    let name = t.codec.strip_prefix("pcm_").ok_or_else(|| limit("expected linear PCM"))?;
    let (kind,bits) = match name.as_bytes().first() {
        Some(b's')=>(Kind::Signed,&name[1..]),Some(b'u')=>(Kind::Unsigned,&name[1..]),
        Some(b'f')=>(Kind::Float,&name[1..]),_=>return Err(limit("unsupported PCM coding")),
    };
    let little = bits.ends_with("le");
    let width = bits.strip_suffix("le").or_else(|| bits.strip_suffix("be")).unwrap_or(bits);
    let bits = width.parse().map_err(|_| bad("missing PCM sample depth"))?;
    let rate = t.sample_rate.ok_or_else(|| bad("no PCM rate"))?;
    let channels = t.channels.and_then(|n| u16::try_from(n).ok()).ok_or_else(|| bad("invalid PCM channels"))?;
    let f = Format {kind,bits,little,rate,channels};
    f.align()?;
    Ok(f)
}

pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W,container:Container) -> R<()> {
    let [t] = &movie.tracks[..] else { return Err(limit("PCM file requires one audio track")); };
    let src = format(t)?;
    if offset(movie,0)?+t.samples.time(0)!=0 { return Err(limit("PCM file cannot store a nonzero start")); }
    let float = src.kind==Kind::Float;
    let wave = matches!(container,Container::Rf64|Container::Bw64);
    let little = wave || src.little && (container==Container::Caf || container==Container::Aifc && src.bits==16);
    let kind = if float { Kind::Float } else if wave && src.bits==8 { Kind::Unsigned } else { Kind::Signed };
    let dst = Format {little,kind,..src};
    let total = t.samples.bytes(0..t.samples.count());
    let (header,pad) = pcm_files::header(container,dst,total.try_into().map_err(|_| limit("PCM extent too long"))?)?;
    out.write_all(&header).map_err(io)?;
    let stride = src.align()?;
    for p in packets(movie)? {
        let data = bytes(movie,p.sample)?;
        let count = scale(i64::from(p.sample.duration),t.timescale,src.rate)?;
        if count<=0 || data.len() as i128!=i128::from(count)*stride as i128 || p.pts!=p.dts {
            return Err(bad("PCM sample duration disagrees with frame count"));
        }
        out.write_all(&Audio {format:src,data:&data}.convert(kind,little)?).map_err(io)?;
    }
    if pad { out.write_all(&[0]).map_err(io)?; }
    Ok(())
}
