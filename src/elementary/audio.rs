//! Audio packet boundaries and track descriptions. The input remains the backing
//! store. For example, an AAC sample points just beyond its ADTS header.
use super::*;
use crate::{ac3,mp3,mpeg_audio,mux::new_entries,sample_entry};

mod aac;
mod dolby;

pub(super) fn read(data:Input,format:Format) -> R<Stream> {
    if data.length()>i64::MAX as u64 { return Err(unsupported("audio stream exceeds movie size limits")); }
    match format {
        Format::Mp3 => layer_three(data),
        Format::Adts => aac::read(data),
        Format::Ac3|Format::Eac3 => dolby::read(data,format),
        _ => Err(unsupported("expected an audio elementary stream")),
    }
}

pub(super) fn write(movie:&Movie,track:&Track,format:Format,out:&mut dyn Write) -> R<()> {
    let wanted=if format==Format::Adts { "aac" } else { format.name() };
    if track.kind!="audio" || track.codec!=wanted {
        return Err(unsupported(&format!("{} output needs a {wanted} track, found {}",format.name(),track.codec)));
    }
    match format {
        Format::Mp3 => write_mp3(movie,track,out),
        Format::Adts => aac::write(movie,track,out),
        Format::Ac3|Format::Eac3 => dolby::write(movie,track,format,out),
        _ => Err(unsupported("expected an audio elementary stream")),
    }
}

fn at(pos:u64,mut err:PErr) -> PErr {
    err.message=format!("audio at byte {pos}: {}",err.message);
    err
}

fn add(samples:&mut Samples,offset:u64,size:usize,duration:u32) -> R<()> {
    if samples.count()>=u32::MAX as usize { return Err(unsupported("more than 2^32-1 audio samples")); }
    let size=u32::try_from(size).map_err(|_|unsupported("audio sample exceeds 32-bit movie size"))?;
    samples.push(1,&Sample { offset,size,time:0,duration,shift:0,sync:true,depends:0,entry:0 });
    Ok(())
}

fn stream(data:Input,entry:Vec<u8>,scale:u32,samples:Samples,left_out:Vec<String>) -> Stream {
    let played=vec![Played { start:0,media:0,length:samples.length() }];
    Stream { data,entry,size:None,scale,samples,played,left_out }
}

#[derive(Default)]
struct Window {
    offset:u64,
    bytes:Vec<u8>,
}

impl Window {
    fn get(&mut self,data:&Input,pos:u64,needed:usize) -> R<&[u8]> {
        if pos<self.offset || (pos+needed as u64).min(data.length())>self.offset+self.bytes.len() as u64 {
            self.bytes=data.bytes(pos,65536)?;
            self.offset=pos;
        }
        let start=(pos-self.offset) as usize;
        Ok(&self.bytes[start..self.bytes.len().min(start+needed)])
    }
}

// Bit fields in short codec headers, most significant bit first.
struct Bits<'a> {
    d:&'a [u8],
    bit:usize,
}

impl Bits<'_> {
    fn take(&mut self,n:usize) -> R<usize> {
        let mut value=0;
        for _ in 0..n {
            let byte=self.d.get(self.bit/8).ok_or_else(||invalid(&format!("missing audio field at bit {}",self.bit)))?;
            value=(value<<1)|usize::from((byte>>(7-self.bit%8))&1);
            self.bit+=1;
        }
        Ok(value)
    }

    fn flag(&mut self) -> R<bool> { Ok(self.take(1)?!=0) }

    fn optional(&mut self,n:usize) -> R<()> {
        if self.flag()? { self.bit+=n; }
        Ok(())
    }
}

// ISO/IEC 11172-3 §2.4.3.1. The first byte enters the top of the register.
fn checksum<'a>(bytes:impl Iterator<Item=&'a u8>) -> u16 {
    let mut value=0xffffu16;
    for &b in bytes {
        value^=u16::from(b)<<8;
        for _ in 0..8 {
            value=(value<<1)^if value&0x8000!=0 {0x8005} else {0};
        }
    }
    value
}

fn check_mp3(reservoir:&mut mp3::Reservoir,h:&mpeg_audio::Header,frame:&[u8]) -> R<()> {
    if h.layer!=3 { return Err(invalid("expected MPEG audio layer III")); }
    if h.length as usize!=frame.len() || frame.len()<4 { return Err(invalid("incomplete MP3 frame")); }
    if frame[3]&3==2 { return Err(invalid("reserved MP3 emphasis")); }
    if frame[1]&1==0 {
        // Table B.5 covers the final two header bytes and all side information.
        let (_,end)=mp3::reach(h.sample_rate,u32::from(h.channels));
        let side=frame.get(6..end as usize).ok_or_else(||invalid("truncated MP3 side information"))?;
        if checksum(frame[2..4].iter().chain(side))!=u16::from_be_bytes([frame[4],frame[5]]) {
            return Err(invalid("MP3 side information CRC mismatch"));
        }
    }
    reservoir.next(frame)?;
    Ok(())
}

fn layer_three(data:Input) -> R<Stream> {
    let mut samples=Samples::default();
    let mut reservoir=mp3::Reservoir::default();
    let audio=mpeg_audio::scan(&data,|pos,h,frame| {
        check_mp3(&mut reservoir,h,frame).map_err(|e|at(pos,e))?;
        add(&mut samples,pos,frame.len(),h.samples())
    })?.ok_or_else(||invalid("no complete indexed MP3 frame at the start of the stream"))?;
    if let Some((damage,pos,_))=audio.damage {
        return Err(at(pos,invalid(&format!("damaged MP3 stream ({damage:?})"))));
    }
    if audio.unrecognized!=0 || audio.missing_frames().unwrap_or(0)!=0 {
        return Err(invalid(&format!("MP3 has {} unrecognized bytes and {} missing frames",
            audio.unrecognized,audio.missing_frames().unwrap_or(0))));
    }
    let mut left_out=Vec::new();
    if audio.frame_bytes<data.length() {
        left_out.push(format!("{} bytes of MP3 tags, information frames or padding",data.length()-audio.frame_bytes));
    }
    let h=audio.header;
    let oti=if h.sample_rate<32000 {0x69} else {0x6b};
    let description=new_entries::esds(oti,true,&[])?;
    let entry=new_entries::sound(b"mp4a",&description,h.sample_rate,u16::from(h.channels),16)?;
    // Retain the coded preroll in the track. Only its edit list omits the
    // delay and padding that an information frame identifies.
    let mut result=stream(data,entry,h.sample_rate,samples,left_out);
    let mut start=0;
    result.played.clear();
    for part in audio.parts().into_iter().filter(|p|!p.is_empty()) {
        let length=(part.end-part.start) as i64;
        result.played.push(Played { start,media:part.start as i64,length });
        start+=length;
    }
    if start==0 { return Err(invalid("MP3 delay and padding leave no audio")); }
    Ok(result)
}

fn write_mp3(movie:&Movie,track:&Track,out:&mut dyn Write) -> R<()> {
    let mut reservoir=mp3::Reservoir::default();
    let mut first:Option<mpeg_audio::Header>=None;
    for sample in track.samples.iter() {
        let d=packet(movie,&sample)?;
        let mut rest=&d[..];
        while !rest.is_empty() {
            let pos=sample.offset+(d.len()-rest.len()) as u64;
            let h=mpeg_audio::Header::read(rest).ok_or_else(||at(pos,invalid("invalid MP3 header")))?;
            if first.is_some_and(|a|!a.matches(&h)) {
                return Err(at(pos,unsupported("MP3 stream changes format")));
            }
            let frame=rest.get(..h.length as usize).ok_or_else(||at(pos,invalid("MP3 frame spans movie samples")))?;
            check_mp3(&mut reservoir,&h,frame).map_err(|e|at(pos,e))?;
            first=Some(h);
            rest=&rest[frame.len()..];
        }
        out.write_all(&d).map_err(write_failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_three_sizes_and_checksums() {
        // 128 kbit/s, 48 kHz, CRC, stereo. All granules use zero bits.
        let mut frame=vec![0;384];
        frame[..4].copy_from_slice(&[0xff,0xfa,0x94,0]);
        let check=checksum(frame[2..4].iter().chain(&frame[6..38]));
        frame[4..6].copy_from_slice(&check.to_be_bytes());
        let stream=read(memory(frame.repeat(2)),Format::Mp3).unwrap();
        assert_eq!((stream.scale,stream.samples.count(),stream.samples.length()),(48000,2,2304));
        frame[37]^=1;
        assert!(read(memory(frame),Format::Mp3).is_err());
    }
}
