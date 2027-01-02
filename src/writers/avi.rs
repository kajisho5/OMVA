//! AVI stores fixed stream clocks and physical decode order. A video
//! packet's separate presentation time has no field in this container.
use super::{bad,config,io,limit,packets,scale,ts,Packet};
use crate::avi::{self,Payload,Stream,Version};
use crate::movie::{Movie,Track};
use crate::R;
use std::io::{Write,Seek};

struct Chunk<'a> {
    source:&'a Movie,
    stream:usize,
    packet:Packet,
    /// H.264 has start codes in this format, and is longer then.
    size:usize,
    coded:bool,
    /// Bytes of a PCM value whose order is turned round: this format has the lowest one first.
    turned:usize,
}

impl Payload for Chunk<'_> {
    fn info(&self) -> (usize,bool,usize) {
        (self.stream,self.packet.sample.sync,self.size)
    }

    fn send<T:Write>(&self,out:&mut T) -> R<()> {
        if self.coded { return out.write_all(&ts::video(self.source,self.packet,false)?).map_err(io); }
        let mut at = self.packet.sample.offset;
        let mut left = self.size;
        // As many bytes as hold whole values of 2, 3, 4 and 8 bytes.
        let mut buf = [0;16368];
        while left>0 {
            let n = left.min(buf.len());
            self.source.read(at,&mut buf[..n])?;
            if self.turned>1 { buf[..n].chunks_exact_mut(self.turned).for_each(<[u8]>::reverse); }
            out.write_all(&buf[..n]).map_err(io)?;
            at = at.checked_add(n as u64).ok_or_else(|| bad("AVI sample position overflow"))?;
            left -= n;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Info {
    first:Option<i64>,
    shown:i64,
    duration:u32,
    largest:u32,
    bytes:u64,
    count:u32,
}

fn dimensions(t:&Track) -> R<(u16,u16)> {
    let dimension = |size:Option<u32>| size.filter(|&n| (1..=32767).contains(&n))
        .map(|n| n as u16).ok_or_else(|| limit("AVI needs picture dimensions in 1..32767"));
    Ok((dimension(t.width)?,dimension(t.height)?))
}

fn video(movie:&Movie,index:usize,info:&Info) -> R<Stream> {
    let t = &movie.tracks[index];
    let (w,h) = dimensions(t)?;
    let (handler,extra) = match t.codec.as_str() {
        "h264" => (b"H264",Vec::new()),
        "hevc" => (b"HEVC",config(movie,index)?),
        "av1" => (b"AV01",config(movie,index)?),
        "vp9" => (b"VP90",Vec::new()),
        "vp8" => (b"VP80",Vec::new()),
        "mjpeg" => (b"MJPG",Vec::new()),
        "png" => (b"PNG ",Vec::new()),
        "ffv1" => (b"FFV1",ffv1(movie,index)?),
        "hap"|"rawvideo"|"v210"|"v308"|"v408"|"v410"|"r210"|"r10k" => (named(movie,index)?,Vec::new()),
        "mpeg4"|"mpeg2video"|"mpeg1video" => {
            let handler = match t.codec.as_str() { "mpeg4"=>b"FMP4","mpeg2video"=>b"MPG2",_=>b"MPG1" };
            let d = movie.moov.get(t.entries[0].1.clone()).ok_or_else(|| bad("short AVI video sample entry"))?;
            (handler,crate::sample_entry::picture_esds(d).asc)
        }
        _=>return Err(limit(&format!("unsupported AVI video codec {}",t.codec))),
    };
    if extra.len()>65536-40 { return Err(limit("too much private data for AVI bitmap header")); }
    let mut format = Vec::new();
    let image = u32::from(w)*u32::from(h)*3;
    for x in [40+extra.len() as u32,w.into(),h.into(),1 | (24<<16),u32::from_le_bytes(*handler),image,0,0,0,0] {
        format.extend(x.to_le_bytes());
    }
    format.extend(extra);
    Ok(Stream { kind:*b"vids",handler:*handler,scale:info.duration,rate:t.timescale,sample_size:0,format })
}

fn entry(movie:&Movie,index:usize) -> R<&[u8]> {
    let place = movie.tracks[index].entries.first().ok_or_else(|| bad("an AVI track without a sample entry"))?;
    movie.moov.get(place.1.clone()).ok_or_else(|| bad("short AVI video sample entry"))
}

// The codes of QuickTime whose meaning does not depend on a field that AVI lacks.
fn named(movie:&Movie,index:usize) -> R<&'static [u8;4]> {
    let typ = movie.tracks[index].entries.first().map(|entry| entry.0).unwrap_or_default();
    let known = [b"Hap1",b"Hap5",b"HapY",b"v210",b"v308",b"v408",b"v410",b"r210",b"R10k"];
    if &typ==b"2vuy" { return Ok(b"UYVY"); }
    known.into_iter().find(|code| **code==typ).ok_or_else(|| {
        limit(&format!("pictures with the code '{}', which have no name in AVI; an MOV or MKV file can contain them",String::from_utf8_lossy(&typ)))
    })
}

fn ffv1(movie:&Movie,index:usize) -> R<Vec<u8>> {
    let t = &movie.tracks[index];
    let record = crate::sample_entry::entry_content(entry(movie,index)?,t.stsd_version,false,b"glbl");
    Ok(record.unwrap_or_default().to_vec())
}

// ADPCM has blocks of one size and duration, and its own description in the
// movie is that of this format.
fn blocks(movie:&Movie,t:&Track,info:&Info) -> R<Stream> {
    let entry = movie.moov.get(t.entries[0].1.clone()).unwrap_or_default();
    let typ = entry.get(4..8).and_then(|d| d.try_into().ok()).ok_or_else(|| bad("short AVI sound sample entry"))?;
    let format = crate::sample_entry::windows_sound(entry,t.stsd_version,typ).ok_or_else(|| limit("ADPCM without a description for AVI"))?;
    let align = format.get(12..14).map_or(0,|d| u16::from_le_bytes([d[0],d[1]]));
    let rate = t.sample_rate.filter(|&n| n>0).ok_or_else(|| bad("missing AVI sample rate"))?;
    // Yamaha's has no block size of its own: each packet says how long it is.
    let size = if t.codec=="adpcm_yamaha" { info.largest } else { align.into() };
    let first = t.samples.durations().runs().first().map_or(0,|run| run.1);
    let step = u32::try_from(scale(first.into(),t.timescale,rate)?).ok().filter(|&n| n!=0).ok_or_else(|| limit("invalid AVI audio duration"))?;
    let even = t.samples.sizes().runs().iter().all(|run| run.1==size) && size>0;
    if !even { return Err(limit("ADPCM whose blocks differ in size")); }
    Ok(Stream { kind:*b"auds",handler:[0;4],scale:step,rate,sample_size:size,format:format.to_vec() })
}

// AVI documentation §5.4. Complete compressed packets have constant
// duration even when their sizes differ. PCM counts sample frames instead.
fn audio(movie:&Movie,index:usize,info:&Info) -> R<Stream> {
    let t = &movie.tracks[index];
    let rate = t.sample_rate.filter(|&n| n>0).ok_or_else(|| bad("missing AVI sample rate"))?;
    let channels = t.channels.and_then(|c| u16::try_from(c).ok()).filter(|&c| c!=0)
        .ok_or_else(|| bad("invalid AVI channel count"))?;
    let (tag,bits):(u16,u16) = match t.codec.as_str() {
        "pcm_u8"=>(1,8), "pcm_s16le"|"pcm_s16be"=>(1,16), "pcm_s24le"|"pcm_s24be"=>(1,24), "pcm_s32le"|"pcm_s32be"=>(1,32),
        "pcm_f32le"|"pcm_f32be"=>(3,32), "pcm_f64le"|"pcm_f64be"=>(3,64), "alaw"=>(6,8), "mulaw"=>(7,8),
        "mp2"=>(0x50,0), "mp3"=>(0x55,0), "aac"=>(0xff,0),
        "ac3"=>(0x2000,0), "dts"=>(0x2001,0),
        "adpcm_ms"|"adpcm_ima_wav"|"adpcm_yamaha"=>return blocks(movie,t,info),
        _=>return Err(limit(&format!("unsupported AVI audio codec {}",t.codec))),
    };
    let mut extra = Vec::new();
    let (step,frame,align,average) = if bits>0 {
        let frame = channels.checked_mul(bits/8).ok_or_else(|| limit("AVI PCM frame too large"))?;
        let average = rate.checked_mul(u32::from(frame)).ok_or_else(|| limit("AVI PCM byte rate overflow"))?;
        (1,u32::from(frame),frame,average)
    } else {
        let mut align = u16::try_from(info.largest).map_err(|_| limit("AVI compressed sound packet exceeds 65535 bytes"))?;
        let step = match tag {
            0xff => {
                extra = config(movie,index)?;
                let (core,len) = crate::sample_entry::aac_frames(&extra).ok_or_else(|| bad("invalid AVI AAC configuration"))?;
                scale(len.into(),core,rate)?
            }
            0x55 => {
                align = align.max(1152);
                extra.extend(1u16.to_le_bytes());
                extra.extend(0u32.to_le_bytes());
                extra.extend(align.to_le_bytes());
                extra.extend(1u16.to_le_bytes());
                extra.extend(0u16.to_le_bytes());
                if rate<32000 { 576 } else { 1152 }
            }
            0x2000 => 1536,
            _ => scale(info.duration.into(),t.timescale,rate)?,
        };
        let step = u32::try_from(step).ok().filter(|&n| n!=0).ok_or_else(|| limit("invalid AVI audio duration"))?;
        let average = u128::from(info.bytes)*u128::from(rate)/(u128::from(info.count)*u128::from(step));
        (step,0,align,u32::try_from(average).map_err(|_| limit("AVI audio byte rate overflow"))?)
    };
    if extra.len()>65536-18 { return Err(limit("too much private data for AVI audio header")); }
    let mut format = Vec::new();
    format.extend(tag.to_le_bytes());
    format.extend(channels.to_le_bytes());
    format.extend(rate.to_le_bytes());
    format.extend(average.to_le_bytes());
    format.extend(align.to_le_bytes());
    format.extend(bits.to_le_bytes());
    format.extend((extra.len() as u16).to_le_bytes());
    format.extend(extra);
    Ok(Stream { kind:*b"auds",handler:[0;4],scale:step,rate,sample_size:frame,format })
}

/// Stream media from the movie and write both AVI and OpenDML indexes.
pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W) -> R<()> {
    let n = movie.tracks.len();
    if n==0 || n>100 { return Err(limit("AVI expects one to 100 streams")); }
    let mut order:Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| movie.tracks[i].kind!="video");
    let first = &movie.tracks[order[0]];
    let (width,height) = if first.kind=="video" { dimensions(first)? } else { (0,0) };
    let mut mapping = vec![0;n];
    for (stream,&i) in order.iter().enumerate() { mapping[i] = stream; }
    let mut info:Vec<_> = (0..n).map(|_| Info::default()).collect();
    let mut chunks = Vec::new();
    for p in packets(movie)? {
        if chunks.len()>=2_000_000 { return Err(limit("over two million AVI packets")); }
        let t = &movie.tracks[p.track];
        let q = &mut info[p.track];
        if q.first.is_none() {
            q.first = Some(p.dts);
            q.shown = p.pts;
            q.duration = p.sample.duration;
        }
        q.shown = q.shown.min(p.pts);
        if p.sample.size==0 || p.sample.duration==0 { return Err(bad("empty or untimed AVI packet")); }
        let coded = t.codec=="h264";
        let turned = if t.codec.starts_with("pcm_") && t.codec.ends_with("be") { usize::from(super::pcm::format(t)?.bits/8) } else { 0 };
        let size = if coded { ts::video(movie,p,false)?.len() } else { p.sample.size as usize };
        q.bytes += u64::from(p.sample.size);
        q.count += 1;
        q.largest = q.largest.max(p.sample.size);
        chunks.push(Chunk { source:movie,stream:mapping[p.track],packet:p,size,coded,turned });
    }
    // The first packet of a stream is for what is shown first, whatever the order in which
    // pictures are decoded: there is no other time in the file.
    let earlier = |a:&(i64,u32),b:&(i64,u32)| (i128::from(a.0)*i128::from(b.1)).cmp(&(i128::from(b.0)*i128::from(a.1)));
    let (zero,clock) = info.iter().zip(&movie.tracks).filter(|(q,_)| q.first.is_some()).map(|(q,t)| (q.shown.min(0),t.timescale))
        .min_by(earlier).ok_or_else(|| bad("no AVI samples"))?;
    let mut streams = Vec::new();
    let mut starts = Vec::new();
    for &i in &order {
        let q = &info[i];
        let t = &movie.tracks[i];
        let first = q.first.map(|_| q.shown).ok_or_else(|| bad("empty AVI stream"))?;
        let s = match t.kind {
            "video"=>video(movie,i,q)?,
            "audio"=>audio(movie,i,q)?,
            _=>return Err(limit("AVI requires video or audio tracks")),
        };
        let delta = i128::from(scale(first,t.timescale,s.rate)?)-i128::from(scale(zero,clock,s.rate)?);
        let start = (delta+i128::from(s.scale/2))/i128::from(s.scale);
        starts.push(u32::try_from(start).map_err(|_| limit("AVI start outside stream clock"))?);
        streams.push(s);
    }
    let mut ticks = vec![0i64;n];
    for c in &chunks {
        let s = &streams[c.stream];
        let t = &movie.tracks[order[c.stream]];
        let elapsed = c.packet.sample.time.checked_sub(t.samples.start).ok_or_else(|| bad("AVI elapsed time overflow"))?;
        let expected = scale(ticks[c.stream],s.rate,t.timescale)?;
        if elapsed.abs_diff(expected)>1 { return Err(limit("AVI needs a constant packet cadence")); }
        let units = if s.sample_size==0 { 1 } else { c.packet.sample.size/s.sample_size };
        let duration = i64::from(units).checked_mul(i64::from(s.scale)).ok_or_else(|| limit("AVI duration overflow"))?;
        ticks[c.stream] = ticks[c.stream].checked_add(duration).ok_or_else(|| limit("AVI clock overflow"))?;
    }
    avi::write_streams(out,Version::OpenDml,width,height,&streams,&starts,&chunks)
}
