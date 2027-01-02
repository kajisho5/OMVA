//! AV1 low-overhead temporal units (§§5–7), VP8 (RFC 6386 §9), VP9
//! (§6.2 and Annex B) and https://wiki.multimedia.cx/index.php/Duck_IVF.
//! Sample bindings: https://aomediacodec.github.io/av1-isobmff/ and
//! https://www.webmproject.org/vp9/mp4/.
use super::*;
use crate::{av1,vp8,vp9,mux::new_entries::{pictures,PictureFacts}};

fn bad(at:u64,why:&str) -> PErr { invalid(&format!("video at byte {at}: {why}")) }
fn overflow() -> PErr { unsupported("video time or size exceeds movie limits") }

fn ivf_tag(format:Format) -> R<&'static [u8;4]> {
    match format {
        Format::IvfAv1 => Ok(b"AV01"),
        Format::IvfVp8 => Ok(b"VP80"),
        Format::IvfVp9 => Ok(b"VP90"),
        _ => Err(unsupported("expected an IVF codec")),
    }
}

fn gcd(mut a:u64,mut b:u64) -> u64 {
    while b!=0 { (a,b)=(b,a%b); }
    a
}

// Hold one sample until its end is known. IVF has presentation times
// but no end timestamp. Continue the last observed interval on the final
// picture, or use one time-base unit for a one-picture stream.
#[derive(Default)]
struct Timeline {
    samples:Samples,
    pending:Option<Sample>,
    start:i64,
}

impl Timeline {
    fn push(&mut self,offset:u64,size:u64,sync:bool,pts:i64,tick:u32) -> R<()> {
        let size=u32::try_from(size).map_err(|_|overflow())?;
        let mut duration=tick;
        if let Some(mut prev)=self.pending {
            if pts<=prev.time { return Err(bad(offset,"non-increasing display timestamp")); }
            duration=u32::try_from(pts-prev.time).map_err(|_|overflow())?;
            prev.duration=duration;
            self.samples.push(1,&prev);
        } else {
            if !sync { return Err(bad(offset,"stream does not start with a random access picture")); }
            self.start=pts;
        }
        self.pending=Some(Sample { offset,size,time:pts,duration,shift:0,sync,depends:0,entry:0 });
        Ok(())
    }

    fn finish(mut self,data:Input,scale:u32,entry:Vec<u8>,size:(u16,u16)) -> R<Stream> {
        let last=self.pending.ok_or_else(||invalid("no displayed picture"))?;
        last.time.checked_add(i64::from(last.duration)).ok_or_else(overflow)?;
        self.samples.push(1,&last);
        let played=vec![Played { start:self.start,media:0,length:self.samples.length() }];
        Ok(Stream { data,scale,entry,samples:self.samples,played,
            size:Some((size.0.into(),size.1.into())),left_out:Vec::new() })
    }
}

fn visual(name:&[u8;4],config:&[u8],size:(u16,u16)) -> R<Vec<u8>> {
    if size.0==0 || size.1==0 { return Err(invalid("video has a zero dimension")); }
    pictures(name,config,&PictureFacts { width:size.0,height:size.1,..Default::default() })
}

// Only small uncompressed header fields are needed. No tile or partition
// payload is copied when finding sample boundaries.
struct Fields<'a> { data:&'a [u8],at:u64,pos:usize }
impl Fields<'_> {
    fn get(&mut self,n:u32) -> R<u32> {
        let mut v=0;
        for _ in 0..n {
            let b=self.pos/8;
            let x=self.data.get(b).ok_or_else(||bad(self.at+b as u64,"truncated picture header"))?;
            v=v<<1|u32::from(x>>(7-self.pos%8)&1);
            self.pos+=1;
        }
        Ok(v)
    }
    fn flag(&mut self) -> R<bool> { Ok(self.get(1)?!=0) }
    fn interval(&mut self) -> R<u32> {
        let mut n=0;
        while !self.flag()? {
            n+=1;
            if n==32 { return Err(bad(self.at,"invalid AV1 display interval")); }
        }
        Ok((1<<n)|self.get(n)?)
    }
}

#[derive(Clone,Copy,Default,PartialEq,Eq)]
struct Clock {
    scale:u32,
    tick:u32,
    presentation:u32,
}

#[derive(Default)]
struct Sequence {
    record:Vec<u8>,
    size:(u16,u16),
    reduced:bool,
    still:bool,
    seen:bool,
    clock:Clock,
}

// The public sequence reader verifies the full header and supplies its
// dimensions and subsampling. Read the additional fields for av1C and
// temporal_point_info from the same bytes (§§5.5, 5.9).
fn sequence(obu:&[u8],head:&av1::Head,at:u64) -> R<Sequence> {
    let (info,chroma)=av1::stated(obu)?.ok_or_else(||bad(at,"missing AV1 sequence"))?;
    let mut s=Sequence { size:(u16::try_from(info.width).map_err(|_|overflow())?,
        u16::try_from(info.height).map_err(|_|overflow())?),..Sequence::default() };
    let mut b=Fields { data:&obu[head.payload..],at:at+head.payload as u64,pos:0 };
    let profile=b.get(3)?;
    s.still=b.flag()?;
    s.reduced=b.flag()?;
    let (mut level,mut tier)=(0,0);
    if s.reduced {
        level=b.get(5)?;
    } else {
        let mut delay=0;
        if b.flag()? {
            let units=b.get(32)?;
            let scale=b.get(32)?;
            let equal=b.flag()?;
            let ticks=if equal { b.interval()? } else {1};
            if b.flag()? {
                delay=b.get(5)?+1;
                b.get(32)?;
                b.get(5)?;
                let n=b.get(5)?+1;
                if !equal { s.clock.presentation=n; }
            }
            if equal || s.clock.presentation!=0 {
                let step=u64::from(units)*u64::from(ticks);
                let divisor=gcd(u64::from(scale),step);
                s.clock.scale=scale/divisor as u32;
                s.clock.tick=u32::try_from(step/divisor).map_err(|_|overflow())?;
            }
        }
        let initial=b.flag()?;
        for op in 0..=b.get(5)? {
            b.get(12)?;
            let l=b.get(5)?;
            let t=if l>7 { b.get(1)? } else {0};
            if op==0 { (level,tier)=(l,t); }
            if delay>0 && b.flag()? { b.get(delay)?; b.get(delay)?; b.flag()?; }
            if initial && b.flag()? { b.get(4)?; }
        }
    }
    let (w,h)=(b.get(4)?+1,b.get(4)?+1);
    b.get(w)?;
    b.get(h)?;
    if !s.reduced && b.flag()? { b.get(7)?; }
    b.get(3)?;
    if !s.reduced {
        b.get(4)?;
        let hints=b.flag()?;
        if hints { b.get(2)?; }
        let screen=b.flag()? || b.flag()?;
        if screen && !b.flag()? { b.flag()?; }
        if hints { b.get(3)?; }
    }
    b.get(3)?;
    let high=b.flag()?;
    let twelve=profile==2 && high && b.flag()?;
    let sub=match chroma { 0=>0x1c,1=>0xc,2=>8,_=>0 };
    let site=match info.color.chroma_location { Some(0)=>1,Some(2)=>2,_=>0 };
    let flags=(tier as u8)<<7 | (high as u8)<<6 | (twelve as u8)<<5 | sub | site;
    s.record=vec![0x81,((profile<<5)|level) as u8,flags,0];
    s.record.extend_from_slice(obu);
    Ok(s)
}

#[derive(Default)]
struct Display {
    sync:bool,
    point:u32,
    delayed:bool,
    shown:bool,
    delimiter:u64,
}

impl Sequence {
    // Read exactly one temporal unit. An IVF frame supplies the boundary.
    // In unframed input a delimiter normally does. Without delimiters a
    // displayed frame ends the unit after its tiles and higher spatial layers.
    fn unit<D:Source+?Sized>(&mut self,data:&D,start:u64,end:u64,raw:bool) -> R<(u64,Display)> {
        let mut at=start;
        let mut output=Display::default();
        let mut seq=false;
        let mut first=true;
        let mut shown=None;
        let mut delimiter=false;
        let mut tiles=None;
        let mut incomplete=false;
        while at<end {
            let left=usize::try_from(end-at).unwrap_or(usize::MAX);
            let head=data.bytes(at,left.min(16))?;
            let h=av1::Head::read(&head,left).map_err(|e|bad(at,&e.message))?;
            let ext=head[0]&4!=0;
            if !h.has_size || head[0]&1!=0 || (ext && (head[1]&7!=0 || matches!(h.kind,1|2|8))) {
                return Err(bad(at,"invalid low-overhead OBU flags"));
            }
            let layer=if ext { head[1] } else {0};
            let spatial=layer>>3&3;
            let len=h.payload+h.size;
            if raw && at>start && (h.kind==2 || (!delimiter && shown.is_some() &&
                (h.kind==1 || (matches!(h.kind,3|6) && Some(spatial)<=shown)))) {
                break;
            }
            let payload=&head[h.payload..head.len().min(len)];
            match h.kind {
                1 => {
                    if !first { return Err(bad(at,"late AV1 sequence header")); }
                    // The longest sequence syntax (32 operating points)
                    // fits well below this, even with decoder delays.
                    if len>65536 { return Err(unsupported("AV1 sequence padding exceeds 64 KiB")); }
                    let found=sequence(&data.bytes(at,len)?,&h,at)?;
                    if self.record.is_empty() { *self=found; }
                    else if self.record[..4]!=found.record[..4] || self.size!=found.size ||
                        self.clock!=found.clock || self.reduced!=found.reduced || self.still!=found.still {
                        return Err(unsupported("AV1 sequence change needs a new sample description"));
                    }
                    seq=true;
                }
                2 => {
                    if at!=start || h.size!=0 { return Err(bad(at,"misplaced or nonempty temporal delimiter")); }
                    delimiter=true;
                    output.delimiter=len as u64;
                }
                3|6 => {
                    if self.record.is_empty() || incomplete || payload.is_empty() || (h.kind==6 && h.size<2) {
                        return Err(bad(at,"missing sequence, frame header or tiles"));
                    }
                    if self.still && self.seen {
                        return Err(bad(at,"more than one frame in AV1 still picture"));
                    }
                    let mut b=Fields { data:payload,at:at+h.payload as u64,pos:0 };
                    let existing=!self.reduced && b.flag()?;
                    let mut key=self.reduced;
                    let show=if self.reduced { true } else if existing {
                        if h.kind==6 { return Err(bad(at,"show_existing_frame in AV1 frame OBU")); }
                        b.get(3)?;
                        true
                    } else {
                        key=b.get(2)?==0;
                        b.flag()?
                    };
                    if first { output.sync=seq && key && show; }
                    if show {
                        if shown.is_some_and(|s| s>=spatial) { return Err(bad(at,"extra display in temporal unit")); }
                        shown=Some(spatial);
                        output.point=b.get(self.clock.presentation)?;
                    } else if key { output.delayed=true; }
                    self.seen=true;
                    first=false;
                    incomplete=h.kind==3 && !existing;
                    tiles=incomplete.then_some(layer);
                }
                4|7 => {
                    if tiles!=Some(layer) || h.size==0 { return Err(bad(at,"orphan or empty AV1 tile or redundant header")); }
                    if h.kind==4 { incomplete=false; }
                }
                8 => return Err(unsupported("AV1 tile list cannot be stored in a movie sample")),
                _ => (),
            }
            at+=len as u64;
        }
        output.shown=shown.is_some();
        if incomplete || first || (raw && !output.shown) {
            return Err(bad(start,"AV1 temporal unit lacks a frame, tiles or display"));
        }
        Ok((at,output))
    }
}

fn raw(data:Input,rate:Option<(u32,u32)>) -> R<Stream> {
    let mut sequence=Sequence::default();
    let mut time=Timeline::default();
    let (mut at,mut base,mut last)=(0,0u64,0u64);
    let mut scale=0;
    while at<data.length() {
        let (end,display)=sequence.unit(&data,at,data.length(),true)?;
        let clock=if sequence.clock.scale!=0 {
            let stated=sequence.clock;
            if let Some((n,d))=rate {
                if stated.presentation!=0 || u64::from(n)*u64::from(stated.tick)!=u64::from(d)*u64::from(stated.scale) {
                    return Err(unsupported("explicit rate conflicts with the AV1 display clock"));
                }
            }
            stated
        } else if let Some((scale,tick))=rate {
            Clock { scale,tick,presentation:0 }
        } else {
            return Err(super::missing_rate(None));
        };
        scale=clock.scale;
        let position=if clock.presentation==0 {
            (time.samples.count()+usize::from(time.pending.is_some())) as u64
        } else {
            if display.delayed {
                return Err(unsupported("AV1 delayed recovery with variable timing needs an explicit rate"));
            }
            // Annex E: the presentation counter is modulo its field
            // width relative to the most recent key random access point.
            let m=1u64<<clock.presentation;
            let delta=(u64::from(display.point)+m-(last-base)%m)%m;
            if at!=0 { last=last.checked_add(if delta==0 {m} else {delta}).ok_or_else(overflow)?; }
            if display.sync { base=last; }
            last
        };
        let pts=position.checked_mul(u64::from(clock.tick)).and_then(|p|i64::try_from(p).ok())
            .ok_or_else(overflow)?;
        time.push(at,end-at,display.sync,pts,clock.tick)?;
        at=end;
    }
    let size=sequence.size;
    let entry=visual(b"av01",&boxed(b"av1C",&sequence.record)?,size)?;
    time.finish(data,scale,entry,size)
}

// Return sync, shown and the configuration if the picture is a key.
fn vp_header<D:Source+?Sized>(data:&D,at:u64,len:u32,is_vp9:bool,config:&mut Vec<u8>) -> R<(bool,bool)> {
    let head=data.bytes(at,len.min(16) as usize)?;
    if !is_vp9 {
        let tag=head.get(..3).ok_or_else(||bad(at,"short VP8 frame tag"))?;
        let n=u32::from_le_bytes([tag[0],tag[1],tag[2],0]);
        let key=n&1==0;
        if n&8!=0 || n>>5==0 || (n>>5)+(if key {10} else {3})>=len {
            return Err(bad(at,"invalid VP8 version or partition length"));
        }
        if key {
            if !matches!(vp8::key_size(&head),Some((1..,1..))) { return Err(bad(at,"bad VP8 key frame")); }
            *config=vec![1,0,0,0,0,0,0x82,2,2,6,0,0];
        }
        if n&16==0 {
            return Err(unsupported("VP8 altref requires a superframe which the VP8 movie binding cannot carry"));
        }
        return Ok((key,true));
    }
    let mut b=Fields { data:&head,pos:0,at };
    if b.get(2)?!=2 { return Err(bad(at,"VP9 frame marker")); }
    let profile=b.get(1)?|b.get(1)?<<1;
    if profile==3 && b.flag()? { return Err(bad(at,"VP9 reserved profile bit")); }
    if !config.is_empty() && config[4]!=profile as u8 {
        return Err(unsupported("VP9 profile change needs a new sample description"));
    }
    if b.flag()? {
        b.get(3)?;
        return Ok((false,true));
    }
    let key=!b.flag()?;
    let show=b.flag()?;
    b.flag()?;
    if key {
        if b.get(24)?!=0x498342 { return Err(bad(at,"VP9 sync code")); }
        let depth=if profile<2 {8} else if b.flag()? {12} else {10};
        let space=b.get(3)?;
        if space==6 { return Err(bad(at,"reserved VP9 color space")); }
        let full=space==7 || b.flag()?;
        let sampling=if space==7 {
            if profile&1==0 || b.flag()? { return Err(bad(at,"invalid VP9 RGB format")); }
            3
        } else if profile&1==0 {1} else {
            let sub=b.get(2)?;
            if b.flag()? { return Err(bad(at,"VP9 reserved color bit")); }
            match sub {
                0=>3, 2=>2,
                1=>return Err(unsupported("VP9 4:4:0 has no vpcC subsampling value")),
                _=>return Err(bad(at,"VP9 4:2:0 in an odd profile")),
            }
        };
        b.get(16)?;
        b.get(16)?;
        let matrix=vp9::color(space,full).matrix_coefficients.unwrap_or(2);
        let flags=depth<<4 | sampling<<1 | u8::from(full);
        let record=vec![1,0,0,0,profile as u8,0,flags,2,2,matrix,0,0];
        if !config.is_empty() && *config!=record {
            return Err(unsupported("VP9 color or depth change needs a new sample description"));
        }
        *config=record;
    } else if len<2 { return Err(bad(at,"short VP9 inter picture")); }
    Ok((key,show))
}

// VP9 Annex B. A detached hidden packet and the following display
// have to become one superframe. Reuse all payload bytes by reference.
fn split<D:Source+?Sized>(data:&D,at:u64,len:u32) -> R<Vec<(u64,u32)>> {
    let end=at+u64::from(len);
    let mut tag=[0];
    data.read_at(end-1,&mut tag)?;
    let m=tag[0];
    if m>>5!=6 { return Ok(vec![(at,len)]); }
    let n=(m&7)+1;
    let width=(m>>3&3)+1;
    let bytes=2+n*width;
    if u32::from(bytes)>=len { return Err(bad(at,"short VP9 superframe")); }
    let start=end-u64::from(bytes);
    let index=data.bytes(start,bytes as usize)?;
    if index[0]!=m { return Err(bad(start,"VP9 superframe markers differ")); }
    let mut parts=Vec::new();
    let mut p=at;
    for field in index[1..index.len()-1].chunks_exact(width as usize) {
        let mut word=[0;4];
        word[..field.len()].copy_from_slice(field);
        let size=u32::from_le_bytes(word);
        if size==0 || u64::from(size)>start-p { return Err(bad(start,"bad VP9 superframe length")); }
        parts.push((p,size));
        p+=u64::from(size);
        data.read_at(p-1,&mut tag)?;
        if tag[0]>>5==6 { return Err(bad(p-1,"VP9 picture ends in a superframe marker")); }
    }
    if p!=start { return Err(bad(p,"gap before VP9 superframe index")); }
    Ok(parts)
}

fn regroup(data:&Input,parts:&[(u64,u32)]) -> Input {
    let max=parts.iter().map(|p|p.1).max().unwrap_or(0);
    let width=(32-max.leading_zeros()).div_ceil(8) as u8;
    let tag=0xc0|((width-1)<<3)|(parts.len() as u8-1);
    let mut index=vec![tag];
    for &(_,len) in parts { index.extend_from_slice(&len.to_le_bytes()[..width as usize]); }
    index.push(tag);
    let payloads=parts.iter().map(|&(at,len)|data.part(at..at+u64::from(len)));
    Input::joined(payloads.chain(std::iter::once(memory(index))))
}

pub(super) fn read(data:Input,format:Format,rate:Option<(u32,u32)>) -> R<Stream> {
    if format==Format::Av1 { return raw(data,rate); }
    if rate.is_some() { return Err(unsupported("IVF supplies presentation timestamps, omit the frame rate")); }
    let mut header=[0u8;32];
    if data.length()<32 { return Err(bad(0,"truncated IVF header")); }
    data.read_at(0,&mut header)?;
    if &header[..6]!=b"DKIF\0\0" || &header[8..12]!=ivf_tag(format)? {
        return Err(bad(0,"wrong IVF signature, version or codec"));
    }
    let word=|i|u16::from_le_bytes([header[i],header[i+1]]);
    let dword=|i|u32::from(word(i))|u32::from(word(i+2))<<16;
    let mut at=u64::from(word(6));
    let size=(word(12),word(14));
    let (scale,tick)=(dword(16),dword(20));
    if at<32 || at>data.length() || size.0==0 || size.1==0 || scale==0 || tick==0 {
        return Err(bad(6,"invalid IVF header length, dimensions or time base"));
    }
    let mut timing=Timeline::default();
    let mut seq=Sequence::default();
    let mut config=Vec::new();
    let mut hidden=Vec::new();
    let mut av_prefix=Vec::new();
    let mut av_bytes=0u64;
    let mut sync=false;
    let mut extra=Vec::new();
    let mut length=data.length();
    // Count actual IVF records, including hidden ones. A writer that cannot go back to the
    // header leaves the count unset.
    let count=Some(dword(24)).filter(|&count| count!=0 && count!=u32::MAX);
    let mut records=0u64;
    while at<data.length() {
        records+=1;
        let mut head=[0;12];
        if data.length()-at<12 { return Err(bad(at,"truncated IVF picture header")); }
        data.read_at(at,&mut head)?;
        let len=u32::from_le_bytes([head[0],head[1],head[2],head[3]]);
        let mut stamp=[0;8];
        stamp.copy_from_slice(&head[4..]);
        let stamp=u64::from_le_bytes(stamp);
        at+=12;
        if len==0 || u64::from(len)>data.length()-at { return Err(bad(at,"bad IVF image size")); }
        let end=at+u64::from(len);
        let mut offset=at;
        let mut bytes=u64::from(len);
        if format==Format::IvfAv1 {
            let (_,display)=seq.unit(&data,at,end,false)?;
            sync=display.sync;
            // Some IVF records contain just a hidden frame. Only the
            // following display carries the presentation timestamp. Keep
            // its references ahead of it, with a single leading delimiter.
            if !display.shown || !av_prefix.is_empty() {
                let first=av_prefix.is_empty();
                let from=if first {at} else {at+display.delimiter};
                av_bytes+=end-from;
                if av_bytes>u64::from(u32::MAX) { return Err(overflow()); }
                av_prefix.push(data.part(from..end));
                if !display.shown { at=end; continue; }
                if sync { return Err(bad(at,"AV1 hidden frame before a new random access point")); }
                offset=length;
                bytes=av_bytes;
                length=length.checked_add(bytes).ok_or_else(overflow)?;
                extra.push(Input::joined(std::mem::take(&mut av_prefix)));
                av_bytes=0;
            }
        } else {
            let is_vp9=format==Format::IvfVp9;
            let parts=if is_vp9 { split(&data,at,len)? } else { vec![(at,len)] };
            let combine=!hidden.is_empty();
            let mut shown=false;
            for (p,n) in parts {
                if shown { return Err(bad(p,"VP9 frame follows a display in one IVF packet")); }
                let (key,show)=vp_header(&data,p,n,is_vp9,&mut config)?;
                if hidden.is_empty() { sync=key; }
                shown=show;
                hidden.push((p,n));
                if hidden.len()>8 { return Err(unsupported("more than eight frames in a VP9 superframe")); }
            }
            if !shown { at=end; continue; }
            if combine {
                let chunk=regroup(&data,&hidden);
                offset=length;
                bytes=chunk.length();
                length=length.checked_add(bytes).ok_or_else(overflow)?;
                extra.push(chunk);
            }
            hidden.clear();
        }
        let pts=stamp.checked_mul(u64::from(tick)).and_then(|v|i64::try_from(v).ok())
            .ok_or_else(overflow)?;
        timing.push(offset,bytes,sync,pts,tick)?;
        at=end;
    }
    if let Some(count)=count.filter(|&count| records!=u64::from(count)) {
        return Err(bad(24,&format!("IVF declares {count} frames, found {records} records")));
    }
    if !hidden.is_empty() { return Err(bad(at,"VP9 stream ends before display")); }
    if !av_prefix.is_empty() { return Err(bad(at,"AV1 stream ends before display")); }
    let entry=match format {
        Format::IvfAv1 => {
            // ISO binding §2.2.4 distinguishes the sequence maxima
            // in the sample entry from the track's render dimensions.
            let pixel=if size!=seq.size {
                let x=u32::from(size.0)*u32::from(seq.size.1);
                let y=u32::from(size.1)*u32::from(seq.size.0);
                let d=gcd(x.into(),y.into()) as u32;
                Some((x/d,y/d))
            } else {None};
            pictures(b"av01",&boxed(b"av1C",&seq.record)?,&PictureFacts {
                width:seq.size.0,height:seq.size.1,pixel,..Default::default()
            })?
        }
        Format::IvfVp8 => visual(b"vp08",&boxed(b"vpcC",&config)?,size)?,
        _ => visual(b"vp09",&boxed(b"vpcC",&config)?,size)?,
    };
    let input=Input::joined(std::iter::once(data).chain(extra));
    let mut stream=timing.finish(input,scale,entry,size)?;
    if count.is_none() {
        stream.left_out.push("a check of the number of pictures, which the header does not state".into());
    }
    Ok(stream)
}

// ISO binding §2.4 allows the final OBU to occupy the rest of a sample.
// In low-overhead streams it needs an explicit size like all the others.
fn low_overhead(sample:&[u8],config:&[u8]) -> R<Vec<u8>> {
    let mut bytes=Vec::with_capacity(sample.len()+10);
    bytes.extend_from_slice(&[0x12,0]);
    let mut at=0;
    let mut sequence=false;
    while at<sample.len() {
        let d=&sample[at..];
        let head=av1::Head::read(d,d.len())?;
        let len=head.payload+head.size;
        if head.kind==2 {
            if at!=0 || head.size!=0 || d[0]&5!=0 {
                return Err(invalid("misplaced or invalid temporal delimiter"));
            }
        } else {
            sequence|=head.kind==1;
            if head.has_size {
                bytes.extend_from_slice(&d[..len]);
            } else {
                bytes.push(d[0]|2);
                bytes.extend_from_slice(&d[1..head.payload]);
                let mut n=head.size;
                while n>=128 { bytes.push(n as u8|128); n>>=7; }
                bytes.push(n as u8);
                bytes.extend_from_slice(&d[head.payload..]);
            }
        }
        at+=len;
    }
    if !config.is_empty() {
        let mut prefix=Vec::new();
        let mut d=config;
        while !d.is_empty() {
            let h=av1::Head::read(d,d.len())?;
            if !h.has_size || !matches!(h.kind,1|5|15) {
                return Err(invalid("unexpected or unsized OBU in av1C"));
            }
            let (obu,next)=d.split_at(h.payload+h.size);
            if h.kind!=1 || !sequence { prefix.extend_from_slice(obu); }
            d=next;
        }
        if !prefix.is_empty() { bytes.splice(2..2,prefix); }
    }
    Ok(bytes)
}

// A leading gap and a uniform media origin are representable by one
// shift. Keep it exact in the media clock, rejecting inexact conversions.
fn origin(movie:&Movie,track:&Track) -> R<i64> {
    let edits=track.edits.as_deref().unwrap_or_default();
    if edits.is_empty() { return Ok(0); }
    let (gap,media)=match edits {
        [m] => (0,m),
        [g,m] if g.media_time<0 => (g.segment_duration,m),
        _ => return Err(unsupported("IVF cannot represent repeated or discontinuous edits")),
    };
    if media.media_time<0 || media.media_rate!=65536 || movie.timescale==0 {
        return Err(unsupported("IVF needs normal-speed media"));
    }
    let offset=u128::from(gap)*u128::from(track.timescale);
    let scale=u128::from(movie.timescale);
    if offset%scale!=0 { return Err(unsupported("IVF start falls between media ticks")); }
    Ok(i64::try_from(offset/scale).map_err(|_|overflow())?-media.media_time)
}

fn stamp(sample:&Sample,bias:i64) -> R<u64> {
    let pts=i128::from(sample.time)+i128::from(sample.shift)+i128::from(bias);
    u64::try_from(pts).map_err(|_|unsupported("IVF cannot carry negative presentation timestamps"))
}

fn ivf_header(movie:&Movie,track:&Track,desc:&[u8],format:Format,out:&mut dyn Write) -> R<(i64,u64)> {
    let dimensions=desc.get(32..36).ok_or_else(||invalid("missing video sample dimensions"))?;
    let bias=origin(movie,track)?;
    let mut tick=0;
    let mut previous=None;
    for s in track.samples.iter() {
        let pts=stamp(&s,bias)?;
        if previous.is_some_and(|p|p>=pts) { return Err(invalid("IVF requires increasing display timestamps")); }
        previous=Some(pts);
        tick=gcd(gcd(tick,pts),u64::from(s.duration));
    }
    if tick==0 || tick>u64::from(u32::MAX) { return Err(invalid("missing IVF display interval")); }
    let count=u32::try_from(track.samples.count()).map_err(|_|overflow())?;
    let mut h=[0;32];
    h[..8].copy_from_slice(b"DKIF\0\0\x20\0");
    h[8..12].copy_from_slice(ivf_tag(format)?);
    for (i,pair) in dimensions.chunks_exact(2).enumerate() {
        let n=u16::from_be_bytes([pair[0],pair[1]]);
        if n==0 { return Err(invalid("zero IVF dimension")); }
        h[12+2*i..14+2*i].copy_from_slice(&n.to_le_bytes());
    }
    h[16..20].copy_from_slice(&track.timescale.to_le_bytes());
    h[20..24].copy_from_slice(&(tick as u32).to_le_bytes());
    h[24..28].copy_from_slice(&count.to_le_bytes());
    out.write_all(&h).map_err(write_failed)?;
    Ok((bias,tick))
}

pub(super) fn write(movie:&Movie,track:&Track,format:Format,out:&mut dyn Write) -> R<()> {
    let desc=entry(movie,track)?;
    let mut config=match (format,&desc[4..8]) {
        (Format::IvfAv1|Format::Av1,b"av01") => {
            let crate::video::Config::Av1(bytes)=crate::picture::configuration(movie,track,0)? else {
                return Err(invalid("missing av1C record"));
            };
            bytes
        }
        (Format::IvfVp8,b"vp08")|(Format::IvfVp9,b"vp09") => Vec::new(),
        _=>return Err(unsupported("video track codec differs from requested elementary format")),
    };
    let av=matches!(format,Format::Av1|Format::IvfAv1);
    let ivf=format!=Format::Av1;
    let (bias,tick)=if ivf { ivf_header(movie,track,desc,format,out)? } else { (0,1) };
    let mut seq=Sequence::default();
    for (i,sample) in track.samples.iter().enumerate() {
        let bytes=packet(movie,&sample)?;
        let bytes=if av {
            let data=low_overhead(&bytes,if i==0 { &config } else { &[] })?;
            let (_,display)=seq.unit(&data[..],0,data.len() as u64,false)?;
            if !display.shown { return Err(invalid("no displayed picture in AV1 sample")); }
            if i==0 && !display.sync { return Err(invalid("AV1 sequence lacks a shown key frame")); }
            data
        } else {
            let is_vp9=format==Format::IvfVp9;
            let parts=if is_vp9 { split(&bytes[..],0,sample.size)? } else { vec![(0,sample.size)] };
            let mut shown=false;
            for (p,n) in parts {
                if shown { return Err(invalid("multiple pictures after VP9 display")); }
                let (_,show)=vp_header(&bytes[..],p,n,is_vp9,&mut config)?;
                if config.is_empty() { return Err(invalid("VP stream lacks initial key frame")); }
                shown=show;
            }
            if !shown { return Err(invalid("no displayed picture in VP sample")); }
            bytes
        };
        if ivf {
            let size=u32::try_from(bytes.len()).map_err(|_|overflow())?;
            out.write_all(&size.to_le_bytes()).map_err(write_failed)?;
            out.write_all(&(stamp(&sample,bias)?/tick).to_le_bytes()).map_err(write_failed)?;
        }
        out.write_all(&bytes).map_err(write_failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_operating_point() {
        // §5.5. 16x16 main profile, one level-0 operating point,
        // two display ticks (uvlc 010) of 1001/60000 per picture.
        let obu=[10,18,4,0,0,15,164,0,3,169,130,128,0,0,12,255,192,24,0,128];
        let head=av1::Head::read(&obu,obu.len()).unwrap();
        let seq=sequence(&obu,&head,0).unwrap();
        assert_eq!(seq.size,(16,16));
        assert_eq!((seq.clock.scale,seq.clock.tick),(30000,1001));
        assert_eq!(&seq.record[..4],&[0x81,0,12,0]);
        let mut invalid_clock=obu;
        invalid_clock[3..7].fill(0);
        assert!(sequence(&invalid_clock,&head,0).is_err());
    }

    #[test]
    fn trailing_obu_with_implicit_size() {
        let mut sample=vec![0x12,0,0x34,0x20];
        sample.extend([0x55;130]);
        let out=low_overhead(&sample,&[]).unwrap();
        assert_eq!(&out[..6],&[0x12,0,0x36,0x20,0x82,1]);
        assert_eq!(&out[6..],&sample[4..]);
        assert!(low_overhead(&[0x32,0x80],&[]).is_err());
        assert!(low_overhead(&[0x12,0,0x12,0],&[]).is_err());
    }

    #[test]
    fn hidden_picture_becomes_superframe() {
        let mut bytes=vec![0x84;256];
        bytes.extend([1,2,3,4,0x86,0,1]);
        let data=regroup(&memory(bytes),&[(0,256),(260,3)]);
        assert_eq!(split(&data,0,265).unwrap(),[(0,256),(256,3)]);
        assert_eq!(data.bytes(259,6).unwrap(),[0xc9,0,1,3,0,0xc9]);
        let mut corrupt=data.read_all().unwrap();
        corrupt[262]=2;
        assert!(split(&corrupt[..],0,265).is_err());
    }

    // Only the uncompressed VP8 tag and partition extent are inspected.
    fn vp8_headers(count:u32,pts:&[u64]) -> Input {
        let mut d=b"DKIF\0\0\x20\0VP80\x10\0\x10\0".to_vec();
        for n in [30000,1001,count,0] { d.extend(n.to_le_bytes()); }
        for stamp in pts {
            d.extend(12u32.to_le_bytes());
            d.extend(stamp.to_le_bytes());
            d.extend([0x30,0,0,0x9d,1,0x2a,16,0,16,0,0,0]);
        }
        memory(d)
    }

    #[test]
    fn ivf_stamps_and_count() {
        let format=Format::IvfVp8;
        let frames=read(vp8_headers(3,&[4,6,9]),format,None).unwrap();
        assert_eq!(frames.scale,30000);
        assert_eq!(frames.played[0].start,4004);
        let durations:Vec<_>=frames.samples.iter().map(|s|s.duration).collect();
        assert_eq!(durations,[2002,3003,3003]);
        for count in [1,3] {
            assert!(read(vp8_headers(count,&[0,1]),format,None).is_err());
        }
        // Written to a pipe. Nobody can tell whether pictures are missing at the end.
        for count in [0,u32::MAX] {
            let stream=read(vp8_headers(count,&[0,1]),format,None).unwrap();
            assert_eq!((stream.samples.count(),stream.left_out.len()),(2,1));
        }
        assert!(read(vp8_headers(2,&[0,1]),format,None).unwrap().left_out.is_empty());
        for last in [0,1,u64::MAX] {
            assert!(read(vp8_headers(2,&[1,last]),format,None).is_err());
        }
        let mut data=vp8_headers(1,&[0]).read_all().unwrap();
        data[16..20].fill(0);
        assert!(read(memory(data),format,None).is_err());
    }
}
