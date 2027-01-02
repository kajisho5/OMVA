//! MPEG-2 program streams, H.222.0 §§2.5–2.7. Each pack and its
//! padding occupy one sector, even when an access unit spans packs.
use super::{bad,io,limit,packets,ts};
use crate::movie::Movie;
use crate::mpeg_ps::{pack,stamp};
use crate::ts_writer::{crc,Codec};
use crate::R;
use std::io::{Seek,Write};

fn bound(id:u8) -> u16 {
    // Video and private substreams use the 1024-byte P-STD scale.
    if id>=0xe0 || id==0xbd { 0xffff } else { 0xdfff }
}

struct Stream {
    id:u8,
    sub:u8,
    frame:u8,
}

fn streams(codecs:&[Codec]) -> R<Vec<Stream>> {
    let (mut ac3,mut pcm,mut video,mut audio) = (0x80,0xa0,0xe0,0xc0);
    codecs.iter().map(|&c| {
        let next = match c {
            Codec::Ac3=>&mut ac3,
            Codec::Aes3=>&mut pcm,
            _ if c.video()=>&mut video,
            _=>&mut audio,
        };
        let n = *next;
        *next += 1;
        if n==0x88 || n==0xa8 { return Err(limit("at most eight DVD substreams of each audio type")); }
        Ok(Stream {id:if n<0xc0 {0xbd} else {n},sub:n,frame:0})
    }).collect()
}

// System header followed by a program stream map. The private substreams
// share one map entry and are distinguished by the first payload byte.
fn headers(codecs:&[Codec],streams:&[Stream],rate:u32) -> Vec<u8> {
    let mut ids = std::collections::BTreeMap::new();
    for (s,c) in streams.iter().zip(codecs) { ids.insert(s.id,c.stream_type()); }
    let mut sys = vec![0,0,1,0xbb];
    sys.extend((6+3*ids.len() as u16).to_be_bytes());
    sys.extend(&((rate<<1)|0x800001).to_be_bytes()[1..]);
    let video = codecs.iter().filter(|c| c.video()).count() as u8;
    sys.extend([(codecs.len() as u8-video)<<2,32|video,127]);
    let len = ids.len() as u16*4;
    let mut map = vec![0,0,1,0xbc];
    map.extend((len+10).to_be_bytes());
    map.extend([0xe0,0xff,0,0]);
    map.extend(len.to_be_bytes());
    for (id,kind) in ids {
        sys.push(id);
        sys.extend(bound(id).to_be_bytes());
        map.extend([kind,id,0,0]);
    }
    map.extend(crc(&map).to_be_bytes());
    sys.extend(map);
    sys
}

fn finish(buf:&mut Vec<u8>,end:bool) {
    let remaining = 2048-buf.len()-if end {4} else {0};
    if remaining>=6 {
        buf.extend([0,0,1,0xbe]);
        buf.extend(((remaining-6) as u16).to_be_bytes());
        buf.extend(std::iter::repeat_n(255,remaining-6));
    }
    if end { buf.extend([0,0,1,0xb9]); }
}

pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W) -> R<()> {
    let codecs = ts::codecs(movie,true)?;
    let mut streams = streams(&codecs)?;
    let plan = ts::plan(movie,&codecs,true)?;
    let rate = plan.bitrate.div_ceil(400);
    if rate>=1<<22 { return Err(limit("peak rate exceeds the program mux rate field")); }
    let mut sys = headers(&codecs,&streams,rate);
    let mut initialized = [false;256];
    let mut buf = Vec::with_capacity(2048);
    let mut elapsed = 0u64;
    let scr = |t| (plan.origin*300+t)%(ts::TURN*300);
    let clock = |t| (plan.origin+t%ts::TURN)%ts::TURN;
    let mut iter = packets(movie)?.peekable();
    while let Some(p) = iter.next() {
        let last = iter.peek().is_none();
        let track = &movie.tracks[p.track];
        let codec = codecs[p.track];
        let stream = &mut streams[p.track];
        let id = stream.id;
        let (pts,dts) = plan.times(movie,p)?;
        let data = ts::payload(movie,p,codec)?;
        let pcm = codec==Codec::Aes3;
        let channels = track.channels.unwrap_or(1) as usize;
        let align = if pcm { channels*2 } else { 1 };
        if data.len()%align!=0 { return Err(bad("partial LPCM sample")); }
        // SCR may advance between packs. Keep an SCR within each 700 ms
        // interval even across a gap with no elementary data.
        let at = (dts-ts::LEAD)*300;
        while elapsed+16_200_000<at {
            elapsed += 16_200_000;
            buf.clear();
            pack(&mut buf,scr(elapsed),rate,0);
            finish(&mut buf,false);
            out.write_all(&buf).map_err(io)?;
        }
        elapsed = elapsed.max(at);
        let mut pos = 0;
        while pos<data.len() {
            let initial = !initialized[id as usize];
            initialized[id as usize] = true;
            let flags:u8 = if pos>0 && !pcm {0} else if pts==dts {2} else {3};
            let mut pes = vec![0x80,(flags<<6)|u8::from(initial),0];
            let hz = track.sample_rate.unwrap_or(48000);
            if flags!=0 {
                let offset = if pcm { ((pos/align) as u64*90000+u64::from(hz)/2)/u64::from(hz) } else { 0 };
                stamp(&mut pes,flags,clock(pts+offset))?;
                if flags==3 { stamp(&mut pes,1,clock(dts+offset))?; }
            }
            if initial {
                pes.push(0x1e);
                pes.extend((bound(id)&0x7fff).to_be_bytes());
            }
            pes[2] = (pes.len()-3) as u8;
            let private = if pcm {7} else if codec==Codec::Ac3 {4} else {0};
            let available = 2048-14-sys.len()-6-pes.len()-private;
            let capacity = available-if last {4} else {0};
            let mut n = (data.len()-pos).min(capacity)/align*align;
            // DVD private_stream_1, https://dvd.sourceforge.net/dvdinfo/lpcm.html
            if pcm {
                let frame = hz as usize/600*align;
                if pos+n<data.len() && n>=frame { n = n/frame*frame; }
                let count = n.div_ceil(frame) as u8;
                let format = if hz==96000 {0x10} else {0};
                pes.extend([stream.sub,count,0,4,stream.frame,format|(channels as u8-1),0x80]);
                stream.frame = (stream.frame+count)%32;
            } else if codec==Codec::Ac3 {
                pes.extend([stream.sub,u8::from(pos==0)]);
                pes.extend((if pos==0 {1} else {n as u16+1}).to_be_bytes());
            }
            let end = last && pos+n==data.len();
            let spare = available-n-if end {4} else {0};
            buf.clear();
            pack(&mut buf,scr(elapsed),rate,if spare<6 {spare} else {0});
            buf.append(&mut sys);
            buf.extend([0,0,1,id]);
            buf.extend(((pes.len()+n) as u16).to_be_bytes());
            buf.extend(pes);
            if pcm && track.codec.ends_with("le") {
                for pair in data[pos..pos+n].chunks_exact(2) { buf.extend([pair[1],pair[0]]); }
            } else { buf.extend_from_slice(&data[pos..pos+n]); }
            finish(&mut buf,end);
            out.write_all(&buf).map_err(io)?;
            elapsed += (2048*540000u64).div_ceil(u64::from(rate));
            pos += n;
        }
    }
    Ok(())
}
