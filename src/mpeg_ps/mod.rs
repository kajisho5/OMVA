use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (part,rest) = self.0.split_at_checked(n).ok_or_else(|| bad("truncated field or chunk payload"))?;
        self.0 = rest;
        Ok(part)
    }

    fn word<const N:usize>(&mut self) -> R<[u8;N]> {
        self.take(N)?.try_into().map_err(|_| bad("invalid field length"))
    }

    fn be16(&mut self) -> R<u16> { Ok(u16::from_be_bytes(self.word()?)) }
    fn be32(&mut self) -> R<u32> { Ok(u32::from_be_bytes(self.word()?)) }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Packet<'a> {
    pub id:u8,
    pub pts:Option<u64>,
    pub dts:Option<u64>,
    pub data:&'a [u8],
}

pub struct Program<'a> {
    pub packets:Vec<Packet<'a>>,
    pub clocks:Vec<u64>,
    pub ended:bool,
}

fn clock(r:&mut Reader<'_>,prefix:u8) -> R<u64> {
    let p = r.take(5)?;
    if p[0]>>4!=prefix || p[0]&p[2]&p[4]&1!=1 { return Err(bad("invalid PES timestamp marker")); }
    Ok((u64::from(p[0]&14)<<29)|(u64::from(p[1])<<22)|(u64::from(p[2]>>1)<<15)|
        (u64::from(p[3])<<7)|u64::from(p[4]>>1))
}

pub(crate) fn parse(id:u8,body:&[u8]) -> R<Packet<'_>> {
    if id==0xbf { return Ok(Packet { id,pts:None,dts:None,data:body }); }
    if !matches!(id,0xbd|0xc0..=0xef) { return Err(limit("unsupported program stream packet ID")); }
    let mut r = Reader(body);
    let control = r.take(3)?;
    if control[0]>>6!=2 { return Err(limit("expected MPEG-2 PES syntax")); }
    if control[0]&48!=0 { return Err(limit("scrambled PES packet")); }
    let mut h = Reader(r.take(usize::from(control[2]))?);
    let (pts,dts) = match control[1]>>6 {
        0=>(None,None),
        2=>(Some(clock(&mut h,2)?),None),
        3=>(Some(clock(&mut h,3)?),Some(clock(&mut h,1)?)),
        _=>return Err(bad("DTS without PTS")),
    };
    // H.222.0 Table 2-21. Optional fields cannot borrow payload bytes.
    let flags = control[1];
    if flags&32!=0 {
        let v = h.take(6)?;
        let ext = (u16::from(v[4]&3)<<7)|u16::from(v[5]>>1);
        if v[0]&v[2]&v[4]&4==0 || v[5]&1==0 || ext>=300 { return Err(bad("invalid ESCR")); }
    }
    if flags&16!=0 {
        let v = h.take(3)?;
        if v[0]&128==0 || v[2]&1==0 || v==[128,0,1] { return Err(bad("invalid ES rate")); }
    }
    if flags&8!=0 { h.take(1)?; }
    if flags&4!=0 && h.take(1)?[0]&128==0 { return Err(bad("invalid copy info marker")); }
    if flags&2!=0 { h.take(2)?; }
    if flags&1!=0 {
        let ext = h.take(1)?[0];
        if ext&128!=0 { h.take(16)?; }
        if ext&64!=0 { return Err(bad("embedded pack header in program stream")); }
        if ext&32!=0 {
            let v = h.take(2)?;
            if v[0]&v[1]&128==0 { return Err(bad("invalid sequence counter markers")); }
        }
        if ext&16!=0 && h.be16()?>>14!=1 { return Err(bad("invalid P-STD prefix")); }
        if ext&1!=0 {
            let n = h.take(1)?[0];
            if n<=128 { return Err(bad("invalid second PES extension length")); }
            h.take(usize::from(n&127))?;
        }
    }
    if h.0.len()>32 || h.0.iter().any(|&v| v!=255) { return Err(bad("invalid PES stuffing")); }
    Ok(Packet {id,pts,dts,data:r.0})
}

pub(crate) fn pack_header(body:&[u8]) -> R<(u64,usize)> {
    let mut r = Reader(body);
    let p = r.take(10)?;
    if p[0]>>6!=1 { return Err(limit("expected MPEG-2 pack syntax")); }
    if p[0]&p[2]&p[4]&4==0 || p[5]&1==0 || p[8]&3!=3 || (p[6]|p[7]|(p[8]>>2))==0 {
        return Err(bad("invalid pack markers or mux rate"));
    }
    let ext = (u64::from(p[4]&3)<<7)|u64::from(p[5]>>1);
    if ext>=300 { return Err(bad("invalid SCR extension")); }
    let mut base = u64::from((p[0]>>3)&7);
    for v in [0,2] {
        base = (base<<15)|(u64::from(p[v]&3)<<13)|(u64::from(p[v+1])<<5)|u64::from(p[v+2]>>3);
    }
    let scr = base*300+ext;
    if r.take(usize::from(p[9]&7))?.iter().any(|&v| v!=255) { return Err(bad("invalid pack stuffing")); }
    Ok((scr,body.len()-r.0.len()))
}

pub(crate) fn system_header(body:&[u8]) -> R<()> {
    let mut sys = Reader(body);
    let h = sys.take(6)?;
    if h[0]&128==0 || h[2]&1==0 || h[4]&32==0 { return Err(bad("invalid system header markers")); }
    while !sys.0.is_empty() {
        let id = sys.take(1)?[0];
        if id==0xb7 { return Err(limit("extended system stream ID")); }
        if id<128 || sys.be16()?>>14!=3 { return Err(bad("invalid system stream bound")); }
    }
    Ok(())
}

// ISO/IEC 11172-1 uses the five-byte timestamp form for SCR, followed by
// a marker, 22 bits of mux rate and another marker.
pub(crate) fn pack_header_1(body:&[u8]) -> R<u64> {
    let mut r = Reader(body);
    let scr = clock(&mut r,2)?;
    let [a,b,c] = r.word()?;
    if a&128==0 || c&1==0 || (a&127|b|c>>1)==0 { return Err(bad("invalid MPEG-1 pack rate")); }
    Ok(scr)
}

pub(crate) fn packet_1(id:u8,body:&[u8]) -> R<Packet<'_>> {
    let mut r = Reader(body);
    while r.0.first()==Some(&255) { r.take(1)?; }
    if r.0.first().is_some_and(|&v| v>>6==1) { r.take(2)?; }
    let (pts,dts) = match r.0.first() {
        Some(0x0f)=>{ r.take(1)?; (None,None) }
        Some(0x20..=0x2f)=>(Some(clock(&mut r,2)?),None),
        Some(0x30..=0x3f)=>(Some(clock(&mut r,3)?),Some(clock(&mut r,1)?)),
        _=>return Err(bad("invalid MPEG-1 packet timestamp prefix")),
    };
    Ok(Packet {id,pts,dts,data:r.0})
}

fn check_map(packet:&[u8]) -> R<()> {
    if packet.len()>1024 || crate::ts_writer::crc(packet)!=0 { return Err(bad("invalid program stream map length or CRC")); }
    let mut r = Reader(&packet[6..]);
    if r.take(2)?[1]&1==0 { return Err(bad("missing stream map marker")); }
    let n = usize::from(r.be16()?);
    r.take(n)?;
    let n = usize::from(r.be16()?);
    let mut entries = Reader(r.take(n)?);
    while !entries.0.is_empty() {
        entries.take(2)?;
        let len = usize::from(entries.be16()?);
        entries.take(len)?;
    }
    if r.0.len()!=4 { return Err(bad("incorrect program stream map size")); }
    Ok(())
}

pub fn read(bytes:&[u8]) -> R<Program<'_>> {
    let mut r = Reader(bytes);
    let mut result = Program {packets:vec![],clocks:vec![],ended:false};
    while !r.0.is_empty() {
        let code = r.be32()?;
        if code>>8!=1 { return Err(bad("missing program stream start code")); }
        let id = code as u8;
        if result.clocks.is_empty() && id!=0xba { return Err(bad("program stream must begin with a pack")); }
        if result.clocks.len()+result.packets.len()>=1_000_000 { return Err(limit("too many program stream packets")); }
        match id {
            0xba=>{
                let (scr,length) = pack_header(r.0)?;
                r.take(length)?;
                result.clocks.push(scr);
            }
            0xb9=>{
                if !r.0.is_empty() { return Err(limit("bytes after program end code")); }
                result.ended = true;
            }
            _=>{
                let n = usize::from(r.be16()?);
                let body = r.take(n)?;
                match id {
                    0xbb=>system_header(body)?,
                    0xbe if body.iter().all(|&v| v==255)=>(),
                    0xbe=>return Err(bad("invalid padding byte")),
                    0xbc=>check_map(&bytes[bytes.len()-r.0.len()-n-6..bytes.len()-r.0.len()])?,
                    0xff=>return Err(limit("program stream directory")),
                    _=>result.packets.push(parse(id,body)?),
                }
            }
        }
    }
    if result.packets.is_empty() { return Err(bad("program stream has no packets")); }
    Ok(result)
}

pub(crate) fn stamp(out:&mut Vec<u8>,prefix:u8,t:u64) -> R<()> {
    if t>=1<<33 { return Err(bad("timestamp exceeds 33 bits")); }
    out.push((prefix<<4)|((t>>29) as u8&14)|1);
    for shift in [15,0] { out.extend((((t>>shift) as u16)<<1|1).to_be_bytes()); }
    Ok(())
}

pub(crate) fn pack(out:&mut Vec<u8>,time:u64,rate:u32,stuff:usize) {
    let t = time/300;
    let ext = time%300;
    out.extend([0,0,1,0xba,0x44|((t>>27) as u8&56)|((t>>28) as u8&3),(t>>20) as u8,
        4|((t>>12) as u8&248)|((t>>13) as u8&3),(t>>5) as u8,
        4|((t<<3) as u8)|((ext>>7) as u8),((ext<<1) as u8)|1]);
    out.extend(&((rate<<2)|3).to_be_bytes()[1..]);
    out.push(248|stuff as u8);
    out.extend(std::iter::repeat_n(255,stuff));
}

/// MPEG-2 program stream with constant 2048-byte packs. Rate in 50-byte
/// units per second, PTS/DTS in 90 kHz ticks. Keep private subheaders
/// in caller-provided payloads and never split a private packet.
pub fn write(packets:&[Packet<'_>],rate:u32) -> R<Vec<u8>> {
    if packets.is_empty() || !(410..1<<22).contains(&rate) { return Err(bad("empty program or invalid mux rate")); }
    let mut ids = std::collections::BTreeSet::new();
    for p in packets {
        if !matches!(p.id,0xbd|0xbf|0xc0..=0xef) { return Err(limit("unsupported PES ID")); }
        if p.data.is_empty() || (p.dts.is_some() && p.pts.is_none()) || (p.id==0xbf && p.pts.is_some()) {
            return Err(bad("invalid PES payload or timestamps"));
        }
        ids.insert(p.id);
    }
    let mut sys = vec![0,0,1,0xbb];
    sys.extend((6+3*ids.len() as u16).to_be_bytes());
    sys.extend(&((rate<<1)|0x800001).to_be_bytes()[1..]);
    let audio = ids.range(0xc0..=0xdf).count() as u8;
    let video = ids.range(0xe0..=0xef).count() as u8;
    sys.extend([audio<<2,32|video,127]);
    for id in ids {
        let bound = if id>=0xe0 { 0xe000u16|512 } else { 0xc000|32 };
        sys.push(id);
        sys.extend(bound.to_be_bytes());
    }
    let mut out = vec![];
    for (index,p) in packets.iter().enumerate() {
        let mut data = p.data;
        let mut first = true;
        while !data.is_empty() {
            if out.len()>=512<<20 { return Err(limit("program output exceeds 512 MiB")); }
            let start = out.len();
            let mut header = Vec::new();
            if p.id!=0xbf {
                let flags:u8 = if !first || p.pts.is_none() { 0 } else if p.dts.is_some() { 3 } else { 2 };
                header.extend([0x80,flags<<6,5*flags.saturating_sub(1)]);
                if first {
                    if let Some(t) = p.pts { stamp(&mut header,flags,t)?; }
                    if let Some(t) = p.dts { stamp(&mut header,1,t)?; }
                }
            }
            let last = index+1==packets.len();
            let capacity = 2048-14-sys.len()-6-header.len()-if last { 4 } else { 0 };
            let n = data.len().min(capacity);
            if p.id<0xc0 && n!=data.len() { return Err(limit("private payload exceeds one pack")); }
            let end = last && n==data.len();
            let spare = capacity-n+if last && !end { 4 } else { 0 };
            let time = start as u64*540000/u64::from(rate);
            pack(&mut out,time,rate,if spare<6 { spare } else { 0 });
            out.append(&mut sys);
            out.extend([0,0,1,p.id]);
            out.extend(((header.len()+n) as u16).to_be_bytes());
            out.extend(header);
            out.extend(&data[..n]);
            if spare>=6 {
                out.extend([0,0,1,0xbe]);
                out.extend(((spare-6) as u16).to_be_bytes());
                out.extend(std::iter::repeat_n(255,spare-6));
            }
            if end { out.extend([0,0,1,0xb9]); }
            data = &data[n..];
            first = false;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sectors() {
        for n in [1,1990,1991,1992,1993,1994,1995,1996,1997,2048,8000,65540] {
            let data = vec![9;n];
            let p = Packet {id:0xe0,pts:Some((1<<33)-1),dts:Some(90000),data:&data};
            let bytes = write(&[p],25200).unwrap();
            assert_eq!(bytes.len()%2048,0);
            let a = read(&bytes).unwrap();
            assert!(a.ended);
            assert_eq!(a.packets[0].pts,p.pts);
            assert_eq!(a.packets[0].dts,p.dts);
            assert_eq!(a.packets.iter().flat_map(|p| p.data.iter().copied()).collect::<Vec<_>>(),data);
            for (i,&time) in a.clocks.iter().enumerate() { assert_eq!(time,i as u64*2048*27000000/1260000); }
        }
    }

    #[test]
    fn optional_fields_must_fit() {
        for flag in [32,16,8,4,2,1] {
            assert!(parse(0xe0,&[128,flag,0,42]).is_err());
        }
        for flag in [128,64,32,16,1] {
            assert!(parse(0xe0,&[128,1,1,flag|14,42]).is_err());
        }
        assert!(parse(0xe0,&[128,0,1,0,42]).is_err());
        assert_eq!(parse(0xe0,&[128,1,4,30,64,1,255,42]).unwrap().data,[42]);
        for count in [32,33] {
            let mut body = vec![128,0,count];
            body.extend(vec![255;count as usize]);
            assert_eq!(parse(0xe0,&body).is_ok(),count==32);
        }
    }

    #[test]
    fn reject_invalid_padding_and_system_markers() {
        let p = Packet {id:0xe0,pts:None,dts:None,data:&[1]};
        let mut bytes = write(&[p],25200).unwrap();
        for i in [20,22,24,27,2043] {
            let mask = match i { 20|27=>128,24=>32,_=>1 };
            bytes[i] ^= mask;
            assert!(read(&bytes).is_err());
            bytes[i] ^= mask;
        }
    }

    #[test]
    fn marker_bits() {
        let mut p = vec![];
        stamp(&mut p,2,0).unwrap();
        assert_eq!(p,[33,0,1,0,1]);
        assert!(stamp(&mut p,2,1<<33).is_err());
        let item = Packet {id:0xbd,pts:Some(90000),dts:None,data:&[0x80,1,0,1,0]};
        let mut bytes = write(&[item],25200).unwrap();
        assert_eq!(read(&bytes).unwrap().packets,[item]);
        for n in 0..48 { assert!(read(&bytes[..n]).is_err()); }
        bytes[4] ^= 4;
        assert!(read(&bytes).is_err());
    }
}
