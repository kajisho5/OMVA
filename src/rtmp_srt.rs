//! RTMP and SRT packet codecs and loopback sessions.
use crate::{corrupt,unsupported,PErr,R};
use std::io::{Read,Write};
use std::net::UdpSocket;
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }
fn input(e:std::io::Error) -> PErr { PErr::new("io_error","io_error",e.to_string()) }
fn output(e:std::io::Error) -> PErr { PErr::new("io_error","write_failed",e.to_string()) }
fn word(b:&[u8]) -> u32 { u32::from_be_bytes([b[0],b[1],b[2],b[3]]) }

/// Use a caller-supplied millisecond clock and 1528 bytes distinct to each peer.
pub fn handshake(s:&mut (impl Read+Write),client:bool,nonce:&[u8;1528],mut clock:impl FnMut()->u32) -> R<()> {
    let mut local = [0;1537];
    local[0]=3;
    local[1..5].copy_from_slice(&clock().to_be_bytes());
    local[9..].copy_from_slice(nonce);
    if client { s.write_all(&local).map_err(output)?; s.flush().map_err(output)?; }
    let mut peer = [0;1537];
    s.read_exact(&mut peer).map_err(input)?;
    let now = clock();
    // A publisher can include a client version in C1. Our zero S1
    // selects the simple exchange. Still verify every echoed nonce byte.
    if peer[0]!=3 || (client && peer[5..9]!=[0;4]) { return Err(no("need simple RTMP version 3 handshake")); }
    if !client { s.write_all(&local).map_err(output)?; }
    peer[5..9].copy_from_slice(&now.to_be_bytes());
    s.write_all(&peer[1..]).map_err(output)?;
    s.flush().map_err(output)?;
    let mut echo = [0;1536];
    s.read_exact(&mut echo).map_err(input)?;
    if echo[..4]!=local[1..5] || echo[8..]!=local[9..] { return Err(bad("RTMP echo mismatch")); }
    Ok(())
}

#[derive(Debug,PartialEq)]
pub struct Message {
    pub channel:u8,pub timestamp:u32,pub kind:u8,pub stream:u32,pub payload:Vec<u8>,
}

impl Message {
    fn check(&self) -> R<()> {
        if !(3..=63).contains(&self.channel) || !matches!(self.kind,8|9) {
            return Err(no("RTMP media only on channels 3..63"));
        }
        Ok(())
    }
    pub fn send(&self,w:&mut impl Write) -> R<()> {
        self.check()?;
        if self.payload.is_empty() || self.payload.len()>1<<22 { return Err(no("need RTMP payload of 1 byte to 4 MiB")); }
        // RTMP 5.3.1.2.1 and 5.3.1.3. Type 3 continuations of this
        // message repeat the type 0 extended timestamp, including equality.
        let extended = self.timestamp>=0xffffff;
        let mut h = Vec::with_capacity(16);
        h.push(self.channel);
        h.extend(&self.timestamp.min(0xffffff).to_be_bytes()[1..]);
        h.extend(&(self.payload.len() as u32).to_be_bytes()[1..]);
        h.push(self.kind);
        h.extend(self.stream.to_le_bytes());
        if extended { h.extend(self.timestamp.to_be_bytes()); }
        w.write_all(&h).map_err(output)?;
        h.clear();
        h.push(192|self.channel);
        if extended { h.extend(self.timestamp.to_be_bytes()); }
        for (i,b) in self.payload.chunks(128).enumerate() {
            if i!=0 { w.write_all(&h).map_err(output)?; }
            w.write_all(b).map_err(output)?;
        }
        w.flush().map_err(output)
    }
    pub fn receive(r:&mut impl Read) -> R<Self> {
        let mut h = [0;12];
        r.read_exact(&mut h).map_err(input)?;
        let mut msg = Self{channel:h[0],timestamp:word(&h)&0xffffff,kind:h[7],
            stream:u32::from_le_bytes([h[8],h[9],h[10],h[11]]),payload:Vec::new()};
        msg.check()?;
        let n = (word(&h[4..])>>8) as usize;
        if n==0 || n>1<<22 { return Err(no("zero or oversized RTMP message")); }
        let extended = msg.timestamp==0xffffff;
        let mut buf = [0;128];
        if extended {
            r.read_exact(&mut buf[..4]).map_err(input)?;
            msg.timestamp = word(&buf);
        }
        while msg.payload.len()<n {
            if !msg.payload.is_empty() {
                r.read_exact(&mut buf[..1]).map_err(input)?;
                if buf[0]!=192|msg.channel { return Err(no("expected consecutive type 3 RTMP chunks")); }
                if extended {
                    r.read_exact(&mut buf[..4]).map_err(input)?;
                    if word(&buf)!=msg.timestamp { return Err(bad("inconsistent RTMP continuation timestamp")); }
                }
            }
            let size = (n-msg.payload.len()).min(128);
            r.read_exact(&mut buf[..size]).map_err(input)?;
            msg.payload.extend(&buf[..size]);
        }
        Ok(msg)
    }
}

#[derive(Debug,PartialEq)]
pub struct Data {
    pub sequence:u32,pub message:u32,pub timestamp:u32,pub destination:u32,
    pub retransmitted:bool,pub ordered:bool,pub payload:Vec<u8>,
}

#[derive(Debug,PartialEq)]
pub enum Packet { Single(Data),LightAck{next:u32,timestamp:u32,destination:u32} }
impl Packet {
    pub fn encode(&self) -> R<Vec<u8>> {
        let mut b = Vec::new();
        match self {
            Self::Single(d) => {
                if d.sequence>=1<<31 || d.message>=1<<26 || d.payload.is_empty() || d.payload.len()>1316 {
                    return Err(bad("invalid SRT sequence, message number or payload outside 1..1316"));
                }
                let flags = 0xc0000000|((d.ordered as u32)<<29)|((d.retransmitted as u32)<<26);
                for x in [d.sequence,flags|d.message,d.timestamp,d.destination] { b.extend(x.to_be_bytes()); }
                b.extend(&d.payload);
            }
            Self::LightAck{next,timestamp,destination} => {
                if *next>=1<<31 { return Err(bad("SRT ACK exceeds sequence space")); }
                for x in [0x80020000,0,*timestamp,*destination,*next] { b.extend(x.to_be_bytes()); }
            }
        }
        Ok(b)
    }
    pub fn decode(b:&[u8]) -> R<Self> {
        if !(17..=1332).contains(&b.len()) { return Err(bad("invalid SRT datagram size")); }
        let sequence = word(b);
        let f = word(&b[4..]);
        let timestamp = word(&b[8..]);
        let destination = word(&b[12..]);
        if sequence>=1<<31 {
            if sequence!=0x80020000 || f!=0 || b.len()!=20 { return Err(no("only light SRT ACK control packets")); }
            let next = word(&b[16..]);
            if next>=1<<31 { return Err(bad("invalid ACK sequence")); }
            return Ok(Self::LightAck{next,timestamp,destination});
        }
        if f>>30!=3 || f&0x18000000!=0 { return Err(no("fragmented or encrypted SRT message")); }
        Ok(Self::Single(Data{sequence,message:f&0x3ffffff,timestamp,destination,
            retransmitted:f&(1<<26)!=0,ordered:f&(1<<29)!=0,payload:b[16..].to_vec()}))
    }
    pub fn send(&self,s:&UdpSocket) -> R<()> {
        let b = self.encode()?;
        if s.send(&b).map_err(output)?!=b.len() { return Err(PErr::new("io_error","write_failed","short UDP send")); }
        Ok(())
    }
    pub fn receive(s:&UdpSocket,id:u32) -> R<Self> {
        let mut b = [0;1333];
        let n = s.recv(&mut b).map_err(input)?;
        let p = Self::decode(&b[..n])?;
        if word(&b[12..])!=id { return Err(bad("SRT destination mismatch")); }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_cross_the_24_bit_boundary() {
        for timestamp in [0xfffffe,0xffffff,0x1000000,u32::MAX] {
            let msg = Message{channel:63,kind:9,timestamp,stream:0x04030201,payload:vec![42;257]};
            let mut b = Vec::new();
            msg.send(&mut b).unwrap();
            assert_eq!(&b[4..12], &[0,1,1,9,1,2,3,4]);
            assert_eq!(b[0],63);
            let extended = timestamp>=0xffffff;
            assert_eq!(b.len(),271+12*usize::from(extended));
            if extended {
                assert_eq!(&b[1..4], &[255;3]);
                for i in [12,145,278] {
                    assert_eq!(&b[i..i+4], &timestamp.to_be_bytes());
                }
                for i in [144,146,277,281] {
                    let mut damaged = b.clone();
                    damaged[i]^=1;
                    assert!(Message::receive(&mut &damaged[..]).is_err());
                }
            }
            assert_eq!(Message::receive(&mut &b[..]).unwrap(),msg);
            for n in 0..b.len() { assert!(Message::receive(&mut &b[..n]).is_err()); }
        }
    }

    #[test]
    fn srt_single_and_light_ack() {
        let p = Packet::Single(Data{sequence:0x7fffffff,message:3,timestamp:4,destination:5,
            retransmitted:true,ordered:true,payload:vec![7;1316]});
        let mut b = p.encode().unwrap();
        assert_eq!(&b[4..8], &[228,0,0,3]);
        assert_eq!(Packet::decode(&b).unwrap(),p);
        for flag in [8,16,64,128] {
            b[4]^=flag;
            assert!(Packet::decode(&b).is_err());
            b[4]^=flag;
        }
        let ack = Packet::LightAck{next:1,timestamp:2,destination:3};
        assert_eq!(Packet::decode(&ack.encode().unwrap()).unwrap(),ack);
    }
}

mod amf;
mod rtmp;
pub use amf::{decode_amf,encode_amf,Value};
pub use rtmp::{Rtmp,Event,Phase,Chunks};
mod keys;
mod srt;
pub use srt::{Config,Srt,SrtStats};
