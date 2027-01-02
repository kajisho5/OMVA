use std::io::Write;
use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }
fn stamp(out:&mut Vec<u8>,prefix:u8,t:u64) -> R<()> {
    if t>=1<<33 { return Err(bad("timestamp exceeds 33 bits")); }
    out.push((prefix<<4)|((t>>29) as u8&14)|1);
    for shift in [15,0] { out.extend((((t>>shift) as u16)<<1|1).to_be_bytes()); }
    Ok(())
}

const SIZE:usize = 188;
const PMT:u16 = 0x100;
const BASE:u16 = 0x101;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Codec { H264, Hevc, Aac, Ac3, Mpeg1, Mpeg2, Audio1, Audio2, Aes3 }

impl Codec {
    pub(crate) fn stream_type(self) -> u8 {
        match self { Self::H264=>0x1b,Self::Hevc=>0x24,Self::Aac=>15,Self::Ac3|Self::Aes3=>6,
            Self::Mpeg1=>1,Self::Mpeg2=>2,Self::Audio1=>3,Self::Audio2=>4 }
    }

    pub(crate) fn video(self) -> bool {
        matches!(self,Self::H264|Self::Hevc|Self::Mpeg1|Self::Mpeg2)
    }

    pub(crate) fn id(self,i:usize) -> u8 {
        match self {
            Self::H264|Self::Hevc|Self::Mpeg1|Self::Mpeg2=>0xe0+i as u8,
            Self::Aac|Self::Audio1|Self::Audio2=>0xc0+i as u8,
            Self::Ac3|Self::Aes3=>0xbd,
        }
    }
}

/// Times in 90 kHz ticks relative to the start of the transport stream.
/// Supply Annex B video, ADTS AAC or framed AC-3 in decoding order.
pub struct Unit<'a> {
    pub track:usize,
    pub send_at:u64,
    pub pts:u64,
    pub dts:Option<u64>,
    pub data:&'a [u8],
}

pub(crate) fn crc(bytes:&[u8]) -> u32 {
    let mut sum = u32::MAX;
    for &b in bytes {
        sum ^= u32::from(b)<<24;
        for _ in 0..8 { sum = (sum<<1)^if sum>>31==1 { 0x04c11db7 } else { 0 }; }
    }
    sum
}

fn section(id:u8,body:&[u8]) -> Vec<u8> {
    let mut s = vec![0,id];
    s.extend((0xb000|(body.len() as u16+9)).to_be_bytes());
    s.extend([0,1,0xc1,0,0]);
    s.extend(body);
    s.extend(crc(&s[1..]).to_be_bytes());
    s
}

fn tables(codecs:&[Codec]) -> R<[Vec<u8>;2]> {
    if !(1..=16).contains(&codecs.len()) { return Err(limit("expected one through sixteen transport tracks")); }
    let mut body = vec![0xe1,1,0xf0,0];
    for (i,&codec) in codecs.iter().enumerate() {
        body.push(codec.stream_type());
        body.extend((0xe000|(BASE+i as u16)).to_be_bytes());
        if codec==Codec::Ac3 { body.extend([0xf0,3,0x6a,1,0x0f]); }
        else if codec==Codec::Aes3 { body.extend([0xf0,6,5,4,b'B',b'S',b'S',b'D']); }
        else { body.extend([0xf0,0]); }
    }
    if body.len()+13>184 { return Err(limit("PMT exceeds the single-packet profile")); }
    Ok([section(0,&[0,1,0xe1,0]),section(2,&body)])
}

pub(crate) struct Mux<W> {
    bits:u64,
    cc:[u8;18],
    sink:W,
    sent:u64,
    /// Ticks in which nothing was sent.
    idle:u64,
    origin:u64,
    /// Whether it is a small stream with a constant rate, which packets without content fill.
    bounded:bool,
    next_pcr:u64,
    next_psi:u64,
    psi:[Vec<u8>;2],
}

const TURN:u64 = 1<<33;

impl<W:Write> Mux<W> {
    pub(crate) fn new(sink:W,codecs:&[Codec],bitrate:u32,origin:u64) -> R<Self> {
        if bitrate<500000 { return Err(limit("transport rate below 500 kbit/s")); }
        Ok(Self {bits:bitrate.into(),cc:[0;18],sink,sent:0,idle:0,origin:origin%TURN,bounded:false,
            next_pcr:0,next_psi:0,psi:tables(codecs)?})
    }

    // PCR corresponds to arrival of the byte containing the final base bit.
    fn ticks(&self,offset:usize) -> u64 {
        ((u128::from(self.sent)+offset as u128)*8*27000000/u128::from(self.bits)) as u64+self.idle
    }

    fn push(&mut self,packet:[u8;SIZE]) -> R<()> {
        if self.bounded && self.sent+SIZE as u64>256<<20 { return Err(limit("transport output exceeds 256 MiB")); }
        self.sink.write_all(&packet).map_err(|e| PErr::new("io_error","write_failed",e.to_string()))?;
        self.sent += SIZE as u64;
        Ok(())
    }

    fn payload(&mut self,index:usize,first:bool,data:&[u8]) -> R<()> {
        let pid = if index==0 {0} else {PMT+index as u16-1};
        let mut p = [255;SIZE];
        let short = data.len()<184 && index>=2;
        let counter = &mut self.cc[index];
        p[0] = 0x47;
        p[1] = (pid>>8) as u8 | if first {64} else {0};
        p[2] = pid as u8;
        p[3] = *counter|if short {0x30} else {0x10};
        *counter = (*counter+1)&15;
        let start = if short {
            p[4] = (183-data.len()) as u8;
            if p[4]>0 { p[5] = 0; }
            SIZE-data.len()
        } else { 4 };
        p[start..start+data.len()].copy_from_slice(data);
        self.push(p)
    }

    fn schedule(&mut self) -> R<()> {
        if self.ticks(0)>=self.next_psi {
            self.next_psi = self.ticks(0)+2_430_000;
            for i in 0..2 { self.payload(i,true,&self.psi[i].clone())?; }
        }
        if self.ticks(0)>=self.next_pcr {
            let t = self.ticks(10);
            // At most 100 ms may lie between two (H.222.0 §2.7.2).
            self.next_pcr = self.ticks(0)+if self.bounded { 810_000 } else { 2_160_000 };
            let mut p = [255;SIZE];
            p[..6].copy_from_slice(&[0x47,1,1,0x20|self.cc[2].wrapping_sub(1)&15,183,0x10]);
            let clock = (((self.origin+t/300)%TURN)<<15)|0x7e00|(t%300);
            p[6..12].copy_from_slice(&clock.to_be_bytes()[2..]);
            self.push(p)?;
        }
        Ok(())
    }

    pub(crate) fn wait(&mut self,time:u64) -> R<()> {
        if time>u64::MAX/600 || self.bounded && (time>TURN || u128::from(time)*u128::from(self.bits)>((256u128<<20)*8*90000)) {
            return Err(limit("requested CBR duration exceeds output limit"));
        }
        while self.ticks(0)<time*300 {
            self.schedule()?;
            if self.ticks(0)>=time*300 { break; }
            if !self.bounded {
                // A file needs no constant rate. The clock goes on without any bytes.
                self.idle += self.next_pcr.min(self.next_psi).min(time*300).saturating_sub(self.ticks(0));
                continue;
            }
            let mut packet = [255;SIZE];
            packet[..4].copy_from_slice(&[0x47,0x1f,0xff,0x10]);
            self.push(packet)?;
        }
        Ok(())
    }

    pub(crate) fn send(&mut self,codec:Codec,unit:&Unit<'_>) -> R<()> {
        if unit.track>=16 || unit.data.is_empty() { return Err(bad("invalid transport access unit")); }
        if self.bounded && (unit.pts>=TURN || unit.dts.is_some_and(|t| t>=TURN)) {
            return Err(bad("timestamp exceeds 33 bits"));
        }
        self.wait(unit.send_at)?;
        let mut pes = vec![0,0,1,codec.id(unit.track)];
        let count = if unit.dts.is_some() { 10 } else { 5 };
        let length = unit.data.len().checked_add(3+count).ok_or_else(|| limit("PES length overflow"))?;
        if (self.bounded && length>16<<20) || (length>65535 && !codec.video()) {
            return Err(limit("access unit exceeds PES size limit"));
        }
        pes.extend(u16::try_from(length).unwrap_or(0).to_be_bytes());
        let flags = if unit.dts.is_some() {3} else {2};
        pes.extend([0x80,flags<<6,count as u8]);
        let clock = |time:u64| (self.origin+time%TURN)%TURN;
        stamp(&mut pes,flags,clock(unit.pts))?;
        if let Some(t) = unit.dts { stamp(&mut pes,1,clock(t))?; }
        let n = (184-pes.len()).min(unit.data.len());
        pes.extend_from_slice(&unit.data[..n]);
        self.schedule()?;
        self.payload(unit.track+2,true,&pes)?;
        for p in unit.data[n..].chunks(184) {
            self.schedule()?;
            self.payload(unit.track+2,false,p)?;
        }
        if self.ticks(0)>unit.dts.unwrap_or(unit.pts).saturating_mul(300) { return Err(bad("unit misses decoding deadline at selected bitrate")); }
        Ok(())
    }
}

pub fn write(codecs:&[Codec],units:&[Unit<'_>],bitrate:u32,end:u64) -> R<Vec<u8>> {
    if bitrate<500000 || units.is_empty() { return Err(limit("need payloads and a rate of at least 500 kbit/s")); }
    let mut m = Mux::new(Vec::new(),codecs,bitrate,0)?;
    m.bounded = true;
    let mut previous = 0;
    for unit in units {
        let codec = *codecs.get(unit.track).ok_or_else(|| bad("unknown TS track"))?;
        if unit.send_at<previous || unit.send_at>=end || unit.data.is_empty() { return Err(bad("empty or unordered TS unit")); }
        previous = unit.send_at;
        m.send(codec,unit)?;
    }
    if m.ticks(0)>end.saturating_mul(300) { return Err(bad("payload exceeds requested CBR duration")); }
    m.wait(end)?;
    Ok(m.sink)
}

/// Check the emitted single-program profile and reassemble elementary bytes.
/// This accepts the fixed PIDs and PES syntax produced by write.
pub fn extract(bytes:&[u8],codecs:&[Codec]) -> R<Vec<Vec<u8>>> {
    let psi = tables(codecs)?;
    let mut cc = [0u8;18];
    let mut out = vec![vec![];codecs.len()];
    let mut seen = [false;2];
    let mut clock = None;
    let mut remaining = [Some(0usize);16];
    if !bytes.len().is_multiple_of(SIZE) { return Err(bad("partial TS packet")); }
    for p in bytes.chunks_exact(SIZE) {
        if p[0]!=0x47 || p[1]&128!=0 || p[3]&0xc0!=0 { return Err(bad("invalid TS sync or flags")); }
        let pid = u16::from_be_bytes([p[1]&31,p[2]]);
        if pid==8191 {
            if p[1]!=31 || p[3]!=16 || p[4..].iter().any(|&v| v!=255) {
                return Err(bad("unexpected null packet in writer profile"));
            }
            continue;
        }
        let i = match pid {
            0=>0,PMT=>1,
            n if n>=BASE && n<BASE+codecs.len() as u16=>usize::from(n-BASE)+2,
            _=>return Err(limit("unexpected transport PID")),
        };
        if p[3]&0x30==0x20 {
            if i!=2 || p[4]!=183 || p[5]!=16 || p[3]&15!=cc[i].wrapping_sub(1)&15 { return Err(bad("bad PCR packet")); }
            let raw = p[6..12].iter().fold(0u64,|n,&v| (n<<8)|u64::from(v));
            if p[1]&64!=0 || raw&0x7e00!=0x7e00 || p[12..].iter().any(|&v| v!=255) {
                return Err(bad("invalid PCR reserved bits or stuffing"));
            }
            let time = (raw>>15)*300+(raw&511);
            if raw&511>=300 || clock.is_some_and(|last| { let gap = (time+TURN*300-last)%(TURN*300); gap==0 || gap>2_700_000 }) {
                return Err(bad("invalid PCR interval"));
            }
            clock = Some(time);
            continue;
        }
        if p[3]&16==0 || p[3]&15!=cc[i] { return Err(bad("TS continuity error")); }
        cc[i] = (cc[i]+1)&15;
        let at = if p[3]&32!=0 { 5+usize::from(p[4]) } else { 4 };
        if at>=SIZE { return Err(bad("invalid TS adaptation length")); }
        if at>5 && (p[5]!=0 || p[6..at].iter().any(|&v| v!=255)) {
            return Err(bad("unexpected adaptation flags or stuffing"));
        }
        let mut data = &p[at..];
        if i<2 {
            if p[1]&64==0 || at!=4 || !data.starts_with(&psi[i]) || data[psi[i].len()..].iter().any(|&v| v!=255) { return Err(bad("PAT or PMT mismatch")); }
            seen[i] = true;
            continue;
        }
        let t = i-2;
        if p[1]&64!=0 {
            if remaining[t].is_some_and(|v| v!=0) || data.len()<9 || data[..4]!=[0,0,1,codecs[t].id(t)] {
                return Err(bad("invalid PES header or unfinished payload"));
            }
            let len = usize::from(u16::from_be_bytes([data[4],data[5]]));
            let extra = 3+usize::from(data[8]);
            if data[6]!=128 || !matches!((data[7],data[8]),(128,5)|(192,10)) ||
                (len==0 && !codecs[t].video()) {
                return Err(bad("unexpected PES flags or length"));
            }
            let stamps = data.get(9..6+extra).ok_or_else(|| bad("truncated timestamps"))?;
            for (j,v) in stamps.chunks_exact(5).enumerate() {
                let prefix = if j==0 { data[7]>>6 } else { 1 };
                if v[0]>>4!=prefix || v[0]&v[2]&v[4]&1!=1 {
                    return Err(bad("invalid PES timestamp prefix or marker"));
                }
            }
            remaining[t] = if len==0 { None } else { Some(len.checked_sub(extra).ok_or_else(|| bad("short PES"))?) };
            data = data.get(6+extra..).ok_or_else(|| bad("truncated PES header"))?;
        }
        if let Some(n) = &mut remaining[t] { *n = n.checked_sub(data.len()).ok_or_else(|| bad("excess PES bytes"))?; }
        out[t].extend(data);
    }
    if seen!=[true,true] || clock.is_none() || remaining.iter().flatten().any(|&n| n!=0) || out.iter().all(Vec::is_empty) {
        return Err(bad("incomplete transport stream"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rate_and_pcr() {
        let unit = Unit {track:0,send_at:0,pts:9000,dts:None,data:&[5;4000]};
        let bytes = write(&[Codec::H264],&[unit],1504000,9000).unwrap();
        assert_eq!(bytes.len(),100*188);
        let mut count = 0;
        for (i,p) in bytes.chunks_exact(188).enumerate() {
            if p[3]&0x30==0x20 {
                let raw = p[6..12].iter().fold(0u64,|v,&x| (v<<8)|u64::from(x));
                assert_eq!((raw>>15)*300+(raw&511),(i as u64*188+10)*27000000/188000);
                count += 1;
            }
        }
        assert_eq!(count,4);
        assert_eq!(extract(&bytes,&[Codec::H264]).unwrap()[0],vec![5;4000]);
        assert_eq!(crc(b"123456789"),0x0376e6e7);
    }
    #[test]
    fn reject_profile_damage() {
        let codecs = [Codec::Aac];
        let u = Unit {track:0,send_at:0,pts:18000,dts:Some(9000),data:&[3;40]};
        let mut bytes = write(&codecs,&[u],1504000,9000).unwrap();
        let pes = 4*SIZE-40-19;
        for (i,mask) in [(1,64),(SIZE-1,1),(2*SIZE+10,2),(2*SIZE+12,1),
            (3*SIZE+5,1),(3*SIZE+6,1),(pes+6,128),(pes+7,64),(pes+8,1),
            (pes+9,1),(pes+11,1),(pes+13,1),(pes+14,1),(pes+18,1),(4*SIZE+3,16)] {
            bytes[i] ^= mask;
            assert!(extract(&bytes,&codecs).is_err(),"accepted damaged byte {i}");
            bytes[i] ^= mask;
        }
        bytes[pes+4..pes+6].fill(0);
        assert!(extract(&bytes,&codecs).is_err());
    }

    #[test]
    fn tracks() {
        let codecs = [Codec::H264,Codec::Hevc,Codec::Aac,Codec::Ac3];
        let units:Vec<_> = (0..4).map(|i| Unit {track:i,send_at:0,pts:18000,dts:Some(9000),data:&[8;164]}).collect();
        let mut bytes = write(&codecs,&units,1504000,9000).unwrap();
        assert_eq!(extract(&bytes,&codecs).unwrap(),vec![vec![8;164];4]);
        bytes[188+12] ^= 1;
        assert!(extract(&bytes,&codecs).is_err());
        assert!(write(&codecs,&units,1504000,u64::MAX).is_err());
    }
}
