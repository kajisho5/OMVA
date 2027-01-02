//! RFC 3533 pages in decode order. Emit identification packets for all
//! serials before the other headers. A header ends its page, and packets share
//! one until it has 4 KiB or a second (RFC 7845 §6 advises not to take longer).
use super::{bad,bytes,config,io,limit,packets,pcm,scale};
use crate::movie::Movie;
use crate::pcm_files::Kind;
use crate::R;
use std::io::{Seek,Write};

struct Lane {
    serial:u32,
    sequence:u32,
    headers:Vec<Vec<u8>>,
    rate:u32,
    skip:i64,
    end:i64,
    modes:Vec<u32>,
    previous:u32,
    position:i64,
    /// The page that is being filled.
    lacing:Vec<u8>,
    body:Vec<u8>,
    /// Where the last packet on it ends, and where the page in front of it did.
    granule:u64,
    before:u64,
}

impl Lane {
    fn page(&mut self,out:&mut impl Write,flags:u8,end:u64,lacing:&[u8],body:&[u8]) -> R<()> {
        let mut page = Vec::with_capacity(body.len()+282);
        page.extend(b"OggS");
        page.extend([0,flags | (u8::from(self.sequence==0)<<1)]);
        page.extend(end.to_le_bytes());
        page.extend(self.serial.to_le_bytes());
        page.extend(self.sequence.to_le_bytes());
        page.extend([0;4]);
        page.push(lacing.len() as u8);
        page.extend(lacing);
        page.extend(body);
        let crc = crate::ogg::crc(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        out.write_all(&page).map_err(io)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }

    fn finish(&mut self,out:&mut impl Write,eos:bool) -> R<()> {
        if self.lacing.is_empty() { return Ok(()); }
        let (lacing,body) = (std::mem::take(&mut self.lacing),std::mem::take(&mut self.body));
        self.page(out,u8::from(eos)<<2,self.granule,&lacing,&body)?;
        self.before = self.granule;
        Ok(())
    }

    fn put(&mut self,out:&mut impl Write,data:&[u8],end:u64,eos:bool,alone:bool) -> R<()> {
        let segments = data.len()/255+1;
        if self.lacing.len()+segments>255 { self.finish(out,false)?; }
        if segments<=255 {
            self.lacing.extend(std::iter::repeat_n(255,segments-1));
            self.lacing.push((data.len()%255) as u8);
            self.body.extend(data);
            self.granule = end;
            if alone || eos || self.body.len()>=4096 || end.saturating_sub(self.before)>=u64::from(self.rate) { self.finish(out,eos)?; }
            return Ok(());
        }
        let mut at = 0;
        loop {
            let n = (data.len()-at).min(255*255);
            let last = n<255*255;
            let mut lacing = vec![255;n/255];
            if last { lacing.push((n%255) as u8); }
            self.page(out,u8::from(at!=0) | (u8::from(last && eos)<<2),if last {end} else {u64::MAX},&lacing,&data[at..at+n])?;
            if last {
                self.before = end;
                return Ok(());
            }
            at += n;
        }
    }

    fn new(movie:&Movie,i:usize) -> R<Self> {
        let t = &movie.tracks[i];
        let rate = t.sample_rate.filter(|&v| v>0).ok_or_else(|| bad("Ogg audio needs a sample rate"))?;
        let mut skip = 0;
        let mut modes = vec![];
        let comment = b"\x04\0\0\0OMVA\0\0\0\0";
        let headers = match t.codec.as_str() {
            "opus"=>{
                let d = config(movie,i)?;
                if d.len()<11 || d[0]!=0 || rate!=48000 { return Err(bad("invalid Opus configuration")); }
                skip = i64::from(u16::from_be_bytes([d[2],d[3]]));
                let mut first = b"OpusHead\x01".to_vec();
                first.extend([d[1],d[3],d[2],d[7],d[6],d[5],d[4],d[9],d[8],d[10]]);
                first.extend(&d[11..]);
                let tags = [&b"OpusTags"[..],comment].concat();
                crate::ogg::mapping(&first,&tags)?;
                vec![first,tags]
            }
            "flac"=>{
                let d = config(movie,i)?;
                flac_info(&d,rate)?;
                let first = [&b"\x7fFLAC\x01\0\0\x01fLaC\0\0\0\x22"[..],&d[8..42]].concat();
                vec![first,[&[0x84,0,0,12][..],comment].concat()]
            }
            "vorbis"=>{
                let d = config(movie,i)?;
                let mut rest = d.strip_prefix(&[2]).ok_or_else(|| bad("expected three Xiph headers"))?;
                let mut sizes = [0;2];
                for n in &mut sizes {
                    loop {
                        let (&v,r) = rest.split_first().ok_or_else(|| bad("short Xiph lacing"))?;
                        rest = r;
                        *n += v as usize;
                        if v<255 { break; }
                    }
                }
                let (a,rest) = rest.split_at_checked(sizes[0]).ok_or_else(|| bad("short Vorbis identification"))?;
                let (b,c) = rest.split_at_checked(sizes[1]).ok_or_else(|| bad("short Vorbis comments"))?;
                if a.len()!=30 || !a.starts_with(b"\x01vorbis") || !b.starts_with(b"\x03vorbis") || !c.starts_with(b"\x05vorbis") {
                    return Err(bad("invalid Vorbis headers"));
                }
                if a[11]==0 || a[29]&1==0 { return Err(bad("invalid Vorbis channel count or framing")); }
                modes = super::vorbis::modes(&c[7..],a[11].into(),a[28])?;
                vec![a.to_vec(),b.to_vec(),c.to_vec()]
            }
            name if name.starts_with("pcm_")=>{
                let f = pcm::format(t)?;
                let be = u32::from(!f.little);
                let id = match (f.kind,f.bits) {
                    (Kind::Signed,8)=>0,(Kind::Unsigned,8)=>1,
                    (Kind::Signed,16|24|32)=>u32::from(f.bits/4-2)+be,
                    (Kind::Float,32)=>32+be,(Kind::Float,64)=>34+be,
                    _=>return Err(limit("no OggPCM format ID")),
                };
                let channels = u8::try_from(f.channels).map_err(|_| limit("OggPCM channel count exceeds 255"))?;
                let mut first = b"PCM     \0\0\0\0".to_vec();
                first.extend(id.to_be_bytes());
                first.extend(rate.to_be_bytes());
                first.extend([f.bits as u8,channels,0,0,0,0,0,0]);
                vec![first,comment.to_vec()]
            }
            _=>return Err(limit("Ogg requires Opus, FLAC, Vorbis or PCM audio")),
        };
        let end = t.samples.time(t.samples.count());
        let serial = u32::try_from(i+1).map_err(|_| limit("too many Ogg streams"))?;
        Ok(Self {serial,sequence:0,headers,rate,skip,end,modes,previous:0,position:0,lacing:Vec::new(),body:Vec::new(),granule:0,before:0})
    }
}

pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W) -> R<()> {
    let mut streams = vec![];
    let input = packets(movie)?;
    for i in 0..movie.tracks.len() {
        let mut s = Lane::new(movie,i)?;
        let first = s.headers.remove(0);
        s.put(out,&first,0,false,true)?;
        streams.push(s);
    }
    for s in &mut streams {
        for h in std::mem::take(&mut s.headers) { s.put(out,&h,0,false,true)?; }
    }
    for p in input {
        let s = &mut streams[p.track];
        let t = &movie.tracks[p.track];
        let duration = i64::from(p.sample.duration);
        let eos = p.sample.time+duration==s.end;
        if p.pts!=p.dts || duration==0 { return Err(bad("invalid Ogg audio timeline")); }
        let mut end = scale(p.pts+duration,t.timescale,s.rate)?.checked_add(s.skip).ok_or_else(|| limit("Ogg clock overflow"))?;
        if eos && t.codec=="opus" {
            if let Some(edits) = &t.edits {
                let length = edits.iter().try_fold(0u64,|v,e| v.checked_add(e.segment_duration))
                    .and_then(|v| i64::try_from(v).ok()).ok_or_else(|| limit("Ogg edit overflow"))?;
                let trim = scale(length,movie.timescale,s.rate)?.checked_add(s.skip).ok_or_else(|| limit("Opus clock overflow"))?;
                if trim<end && trim>end-duration { end = trim; }
            }
        }
        let data = bytes(movie,p.sample)?;
        if data.is_empty() { return Err(bad("empty Ogg packet")); }
        if !s.modes.is_empty() {
            // The first Vorbis block primes the overlap. In a source with a
            // coarse clock, adding rounded packet durations would cause drift.
            // Matroska rounds them to milliseconds, and so do movies made from it.
            let coarse = movie.foreign.is_some() || !t.timescale.is_multiple_of(s.rate);
            let first = s.previous==0;
            let coded = super::vorbis::duration(data[0],&s.modes,&mut s.previous)?;
            if first { s.position = if coarse && end.abs_diff(0)<=u64::from(s.rate.div_ceil(500)) {0} else {end.max(0)}; }
            else { s.position = s.position.checked_add(coded.into()).ok_or_else(|| limit("Vorbis clock overflow"))?; }
            let tolerance = if coarse { i64::from(s.rate.div_ceil(500)) }
                else { i64::from(s.rate.div_ceil(t.timescale)) };
            if end.abs_diff(s.position)>tolerance as u64 && !(eos && end<s.position && s.position-end<i64::from(coded)) {
                return Err(limit("Ogg Vorbis cannot store discontinuous sample times"));
            }
            end = if eos { end.min(s.position) } else { s.position };
        }
        if t.codec.starts_with("pcm_") {
            let stride = pcm::format(t)?.align()?;
            if data.len()>65536*stride || !data.len().is_multiple_of(stride) { return Err(bad("invalid OggPCM packet")); }
        }
        s.put(out,&data,end.try_into().map_err(|_| bad("negative Ogg granule"))?,eos,false)?;
    }
    for s in &mut streams { s.finish(out,false)?; }
    Ok(())
}

fn flac_info(d:&[u8],rate:u32) -> R<()> {
    if d.len()<42 || d[4]&127!=0 || d[5..8]!=[0,0,34] { return Err(bad("missing FLAC STREAMINFO")); }
    // RFC 9639 §8.2. The granule clock must describe the
    // same audio as the STREAMINFO passed to the reader.
    let min = u16::from_be_bytes([d[8],d[9]]);
    let max = u16::from_be_bytes([d[10],d[11]]);
    let fields = u32::from_be_bytes([d[18],d[19],d[20],d[21]]);
    if min<16 || max<min || (fields>>4)&31<3 || rate==0 || fields>>12!=rate {
        return Err(bad("invalid FLAC block sizes, depth or sample clock"));
    }
    Ok(())
}

#[test]
fn flac_audio_streaminfo_bounds() {
    let mut d = [0;42];
    d[7] = 34;
    d[8..12].copy_from_slice(&[0,16,0,32]);
    d[18..22].copy_from_slice(&(48000u32<<12 | 3<<4).to_be_bytes());
    flac_info(&d,48000).unwrap();
    for (i,v) in [(9,15),(9,33),(11,15),(18,0),(21,32),(7,33)] {
        let mut changed = d;
        changed[i] = v;
        assert!(flac_info(&changed,48000).is_err(),"{i} {v}");
    }
    assert!(flac_info(&d,44100).is_err());
    d[18..21].fill(0);
    assert!(flac_info(&d,0).is_err());
}
