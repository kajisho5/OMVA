use super::*;
use crate::byte_stream::{self,Codec,Marks,Units,Video};
use crate::h264::{rbsp,BitReader};
use crate::sample_entry::{entry_content,picture_esds};
use std::sync::Arc;

mod timing;
mod type1;
type Rate=(u32,u32);

// Scan a bounded prefix of each unit. Retain just the last two bytes
// across reads so a start code can straddle an input block.
fn scan(data:&Input,mut unit:impl FnMut(u64,&[u8])->R<()>) -> R<()> {
    let mut base=0;
    let mut start=None;
    let mut count=0;
    let mut prefix=Vec::new();
    while base<data.length() {
        let block=data.bytes(base,1<<18)?;
        let last=base+block.len() as u64==data.length();
        let n=if last {block.len()} else {block.len()-2};
        let mut i=0;
        while i<n {
            if block[i..].starts_with(&[0,0,1]) {
                if let Some(at)=start {
                    if prefix.is_empty() { return Err(invalid(&format!("empty start code at byte {at}"))); }
                    unit(at,&prefix)?;
                    prefix.clear();
                }
                start=Some(base+i as u64);
                count+=1;
                if count>4_000_000 { return Err(unsupported("more than four million video units")); }
                i+=3;
            } else {
                if start.is_none() && block[i]!=0 { return Err(invalid("non-zero data before first start code")); }
                if prefix.len()<65536 && start.is_some() { prefix.push(block[i]); }
                i+=1;
            }
        }
        base+=i as u64;
    }
    if prefix.is_empty() { return Err(invalid("stream ends without a complete unit")); }
    unit(start.ok_or_else(||invalid("missing start code"))?,&prefix)
}

fn same(a:Rate,b:Rate) -> bool {
    u64::from(a.0)*u64::from(b.1)==u64::from(a.1)*u64::from(b.0)
}

fn resolve(stated:Option<Rate>,given:Option<Rate>,likely:Option<Rate>) -> R<Rate> {
    match (stated,given) {
        (Some(a),Some(b)) if !same(a,b) => Err(invalid("requested rate conflicts with stream timing")),
        (Some(a),_)|(_,Some(a)) => Ok(a),
        _ => Err(super::missing_rate(likely)),
    }
}

// H.262 §§6.2.2, 6.3.3 and Table 6-4. The 90 kHz movie transport
// clock need not represent one frame exactly. Recover whole field counts
// from the parser's rounded times, then use the original rational clock.
#[derive(Default)]
struct Mpeg {
    base:Option<Rate>,
    rate:Option<Rate>,
    previous:Option<Rate>,
    extension:bool,
    started:bool,
    sliced:bool,
}

impl Mpeg {
    fn unit(&mut self,u:&[u8],format:Format) -> R<()> {
        match u[0] {
            0xb3 => {
                if u.len()<9 || u[7]&0x20==0 { return Err(invalid("short MPEG sequence or missing marker")); }
                let table=[(24000,1001),(24,1),(25,1),(30000,1001),(30,1),(50,1),(60000,1001),(60,1)];
                let code=usize::from(u[4]&15);
                self.base=table.get(code.wrapping_sub(1)).copied();
                if self.base.is_none() { return Err(invalid("reserved MPEG frame rate")); }
                self.rate=self.base;
                self.extension=false;
            }
            0xb5 if u.get(1).is_some_and(|v| v>>4==1) => {
                let (num,den)=self.base.ok_or_else(||invalid("sequence extension without base"))?;
                if u.len()<7 { return Err(invalid("short MPEG sequence extension")); }
                self.rate=Some((num*(1+u32::from(u[6]>>5&3)),den*(1+u32::from(u[6]&31))));
                self.extension=true;
            }
            0 => {
                if self.started && !self.sliced { return Err(invalid("MPEG picture without slices")); }
                if u.len()<5 || self.rate.is_none() { return Err(invalid("missing MPEG sequence or short picture header")); }
                if self.extension!=(format==Format::Mpeg2) { return Err(invalid("MPEG version disagrees with sequence extension")); }
                if self.previous.is_some() && self.previous!=self.rate { return Err(unsupported("MPEG frame rate changes")); }
                self.previous=self.rate;
                self.started=true;
                self.sliced=false;
            }
            1..=0xaf => {
                if !self.started || u.len()<2 { return Err(invalid("empty or misplaced MPEG slice")); }
                self.sliced=true;
            }
            _ => (),
        }
        Ok(())
    }
}

fn fields(t:i64,(num,den):Rate) -> R<i64> {
    let divisor=45000*i128::from(den);
    let n=(i128::from(t)*i128::from(num)+divisor/2).div_euclid(divisor);
    i64::try_from(n*i128::from(den)).map_err(|_|unsupported("MPEG duration overflow"))
}

fn timeline(mut v:Video,data:Input,scale:u32,times:Vec<i64>,last:i64) -> R<Stream> {
    if !v.left_out.is_empty() || v.hidden.is_some() {
        return Err(unsupported("stream needs preceding pictures or has additional views"));
    }
    if times.is_empty() || times.len()!=v.pictures.len() || last<=0 {
        return Err(invalid("incomplete picture timeline"));
    }
    let mut order:Vec<_>=(0..times.len()).collect();
    order.sort_unstable_by_key(|&i| times[i]);
    if times[order[0]]!=0 || order.windows(2).any(|w| times[w[0]]>=times[w[1]]) {
        return Err(invalid("ambiguous picture display order"));
    }
    if times[order[order.len()-1]]>i64::MAX/3 { return Err(unsupported("video timeline too long")); }
    let place=|i:usize| {
        let p=v.pictures[i];
        (p.offset,p.size,p.sync)
    };
    let (samples,delay)=foreign::in_order(place,&times,&order,last)?;
    let played=vec![Played {start:0,media:delay,length:samples.length()}];
    let data=match v.arranged.take() {
        Some(a)=>Input::made(Arc::new(a.of(Arc::new(data)))),
        None=>data,
    };
    Ok(Stream {data,entry:v.entry,size:Some(v.size),scale,samples,played,left_out:v.left_out})
}

pub(super) fn read(data:Input,format:Format,rate:Option<Rate>) -> R<Stream> {
    let mut marks=Marks::default();
    if matches!(format,Format::Mpeg1|Format::Mpeg2) {
        let mut m=Mpeg::default();
        scan(&data,|_,u| m.unit(u,format))?;
        if !m.sliced { return Err(invalid("no final MPEG slice")); }
        let clock=resolve(m.previous,rate,None)?;
        marks.add(0,Some(0));
        let v=byte_stream::pictures(&data,None,marks)?;
        let start=v.pictures.iter().map(|p| p.time).min().ok_or_else(||invalid("no MPEG picture"))?;
        let times=v.pictures.iter().map(|p| fields(p.time-start,clock)).collect::<R<_>>()?;
        let last=fields(v.last.ok_or_else(||invalid("missing final field count"))?,clock)?;
        return timeline(v,data,clock.0*2,times,last);
    }
    let avc=format==Format::Avc;
    let mut h=timing::Hevc::default();
    let mut cycles=type1::Type1::default();
    let mut avc_rate=None;
    let mut omitted=false;
    scan(&data,|at,u| {
        if u[0]&128!=0 { return Err(invalid(&format!("forbidden NAL bit at byte {at}"))); }
        // Give each possible access-unit boundary a distinct ordinal.
        // The AVC parser permutes these by picture order count, not by
        // the number of slices. No ordinal becomes a timestamp.
        marks.add(at,Some(at as i64));
        if avc {
            cycles.unit(u)?;
            match u[0]&31 {
                7 => {
                    let r=timing::avc(u,&mut cycles)?;
                    if avc_rate.is_some_and(|old| old!=r) { return Err(unsupported("AVC timing changes")); }
                    avc_rate=Some(r);
                }
                9|12 => omitted=true,
                1..=5 if u.len()<2 => return Err(invalid("empty AVC slice")),
                _ => (),
            }
        } else {
            omitted|=matches!(u[0]>>1&63,35|38);
            h.unit(u)?;
        }
        Ok(())
    })?;
    let type_one=cycles.active();
    let units=match (avc,type_one) {
        (true,true) => Units::new(Codec::H264),
        (true,false) => Units::new(Codec::H264).ordered(),
        _ => Units::new(Codec::Hevc),
    };
    let v=byte_stream::pictures(&data,Some(units),marks)?;
    let (scale,duration)=resolve(if avc {avc_rate.flatten()} else {h.rate.flatten()},rate,if avc {cycles.likely} else {h.likely})?;
    let n=v.pictures.len();
    let mut order:Vec<_>=(0..n).collect();
    if type_one {
        let keys=cycles.keys()?;
        if keys.len()!=n { return Err(invalid("AVC access units disagree with type 1 picture count")); }
        order.sort_unstable_by_key(|&i| keys[i]);
        if order.windows(2).any(|w| keys[w[0]]==keys[w[1]]) { return Err(invalid("duplicate AVC picture order count")); }
    } else if avc {
        order.sort_unstable_by_key(|&i| v.pictures[i].time);
    } else {
        if n!=h.keys.len() { return Err(invalid("HEVC access units disagree with picture count")); }
        order.sort_unstable_by_key(|&i| h.keys[i]);
    }
    let mut times=vec![0;n];
    let mut at=0i64;
    for (i,&pos) in order.iter().enumerate() {
        times[pos]=at;
        let mut ticks=1;
        if !avc && i+1<n {
            let (a,b)=(h.keys[pos],h.keys[order[i+1]]);
            if a==b { return Err(invalid("duplicate HEVC picture order count")); }
            if h.proportional && a.0==b.0 { ticks=b.1-a.1; }
        }
        at=ticks.checked_mul(i64::from(duration)).and_then(|d| at.checked_add(d))
            .ok_or_else(||unsupported("picture clock overflow"))?;
    }
    if !v.left_out.is_empty() { return Err(unsupported("missing leading pictures or additional layers")); }
    let mut stream=timeline(v,data,scale,times,i64::from(duration))?;
    if omitted { stream.left_out.push("access unit delimiters or filler NAL units".into()); }
    Ok(stream)
}

fn annex(out:&mut dyn Write,unit:&[u8],hevc:bool) -> R<()> {
    if unit.len()<if hevc {2} else {1} || unit[0]&128!=0 || (hevc && unit[1]&7==0) {
        return Err(invalid("invalid NAL unit in movie"));
    }
    out.write_all(&[0,0,0,1]).map_err(write_failed)?;
    out.write_all(unit).map_err(write_failed)
}

fn take<'a>(data:&mut &'a [u8],n:usize) -> R<&'a [u8]> {
    let (found,rest)=data.split_at_checked(n).ok_or_else(||invalid("truncated video configuration or sample"))?;
    *data=rest;
    Ok(found)
}

fn sets(out:&mut dyn Write,bytes:&mut &[u8],n:u16,hevc:bool) -> R<()> {
    for _ in 0..n {
        let len=take(bytes,2)?;
        let size=u16::from_be_bytes([len[0],len[1]]);
        annex(out,take(bytes,usize::from(size))?,hevc)?;
    }
    Ok(())
}

// Reverse the parameter-set arrangement produced by byte_stream::Units.
// Prefix each NAL with zero_byte and the three-byte Annex B start code.
fn configuration(mut bytes:&[u8],hevc:bool,out:&mut dyn Write) -> R<usize> {
    if bytes.first()!=Some(&1) { return Err(invalid("missing decoder configuration version 1")); }
    let width=if hevc {
        let base=take(&mut bytes,23)?;
        for _ in 0..base[22] {
            let array=take(&mut bytes,3)?;
            sets(out,&mut bytes,u16::from_be_bytes([array[1],array[2]]),true)?;
        }
        base[21]&3
    } else {
        let base=take(&mut bytes,6)?;
        sets(out,&mut bytes,u16::from(base[5]&31),false)?;
        let count=take(&mut bytes,1)?[0];
        sets(out,&mut bytes,u16::from(count),false)?;
        if !bytes.is_empty() {
            let high=take(&mut bytes,4)?;
            sets(out,&mut bytes,u16::from(high[3]),false)?;
        }
        base[4]&3
    };
    if !bytes.is_empty() || width==2 { return Err(invalid("invalid decoder configuration length")); }
    Ok(usize::from(width)+1)
}

pub(super) fn write(movie:&Movie,track:&Track,format:Format,out:&mut dyn Write) -> R<()> {
    let desc=entry(movie,track)?;
    let code=&desc[4..8];
    if matches!(format,Format::Mpeg1|Format::Mpeg2) {
        let info=picture_esds(desc);
        let ok=match format {
            Format::Mpeg1 => info.object_type_indication==Some(0x6a),
            _ => matches!(info.object_type_indication,Some(0x60..=0x65)),
        };
        if !ok || code!=b"mp4v" { return Err(unsupported("expected matching MPEG video track")); }
        for (i,sample) in track.samples.iter().enumerate() {
            let bytes=packet(movie,&sample)?;
            if i==0 && !bytes.starts_with(&[0,0,1,0xb3]) {
                if !info.asc.starts_with(&[0,0,1,0xb3]) { return Err(invalid("no MPEG sequence header")); }
                out.write_all(&info.asc).map_err(write_failed)?;
            }
            if !bytes.windows(4).any(|w| w==[0,0,1,0]) {
                return Err(invalid(&format!("missing MPEG picture in sample {i}")));
            }
            out.write_all(&bytes).map_err(write_failed)?;
        }
        return Ok(());
    }
    let hevc=format==Format::Hevc;
    let typ=match (hevc,code) {
        (true,b"hvc1"|b"hev1") => b"hvcC",
        (false,b"avc1"|b"avc3") => b"avcC",
        _ => return Err(unsupported("expected matching AVC or HEVC sample entry")),
    };
    let config=entry_content(desc,track.stsd_version,false,typ).ok_or_else(||invalid("missing video configuration"))?;
    let width=configuration(config,hevc,out)?;
    for sample in track.samples.iter() {
        let bytes=packet(movie,&sample)?;
        let mut rest=&bytes[..];
        while !rest.is_empty() {
            let size=take(&mut rest,width)?.iter().fold(0usize,|n,&v| (n<<8)|usize::from(v));
            annex(out,take(&mut rest,size)?,hevc)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_field_clock() {
        assert_eq!(fields(3754,(24000,1001)).unwrap(),2002);
        assert_eq!(fields(4505,(30000,1001)).unwrap(),3003);
        assert!(resolve(None,None,None).is_err());
        assert!(resolve(Some((25,1)),Some((24,1)),None).is_err());
        assert_eq!(resolve(Some((50,2)),Some((25,1)),None).unwrap(),(50,2));
    }

    #[test]
    fn split_across_every_boundary() {
        for before in (1<<18)-3..=(1<<18)+1 {
            let mut bytes=vec![0,0,1,7];
            bytes.resize(before,4);
            bytes.extend([0,0,1,8,128]);
            let mut seen=Vec::new();
            scan(&memory(bytes),|at,u| { seen.push((at,u[0]));Ok(()) }).unwrap();
            assert_eq!(seen,[(0,7),(before as u64,8)]);
        }
    }

    #[test]
    fn parameter_sets_and_truncation() {
        let bytes=[1,66,0,30,255,225,0,2,103,128,1,0,2,104,128];
        for n in 0..bytes.len() {
            assert!(configuration(&bytes[..n],false,&mut Vec::new()).is_err());
        }
        let mut output=Vec::new();
        assert_eq!(configuration(&bytes,false,&mut output).unwrap(),4);
        assert_eq!(output,[0,0,0,1,103,128,0,0,0,1,104,128]);
    }
}
