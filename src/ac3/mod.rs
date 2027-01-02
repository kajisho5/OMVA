//! AC-3 and Enhanced AC-3 syncframes. ETSI TS 102 366 V1.4.1.
use crate::{corrupt,unsupported,PErr,R};
mod tables;
mod syntax;
mod decode;
mod extension;
mod encode;
pub use encode::Encoder;
pub use decode::{Audio, Decoder};
mod transform;
mod allocation;

fn invalid(s: &str) -> PErr { corrupt("invalid_bitstream",&format!("AC-3: {s}")) }
fn feature(s: &str) -> PErr { unsupported("unsupported_format",&format!("AC-3: {s}")) }

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn get(&mut self, mut n: usize) -> R<usize> {
        let mut v = 0;
        while n>0 {
            let b = *self.data.get(self.pos/8).ok_or_else(|| invalid(&format!("end of frame at bit {}",self.pos)))?;
            let left = 8-self.pos%8;
            let take = left.min(n);
            v = (v<<take) | (usize::from(b>>(left-take)) & ((1<<take)-1));
            self.pos+=take;
            n-=take;
        }
        Ok(v)
    }

    fn bit(&mut self) -> R<bool> { Ok(self.get(1)?!=0) }

    fn skip(&mut self, n: usize) -> R<()> {
        if self.pos+n>self.data.len()*8 {
            return Err(invalid(&format!("missing {n} bits at bit {}",self.pos)));
        }
        self.pos+=n;
        Ok(())
    }
}

const RATES: [usize;3] = [48000,44100,32000];
const KBPS: [usize;19] = [32,40,48,56,64,80,96,112,128,160,192,224,256,320,384,448,512,576,640];
const CHANNELS: [usize;8] = [2,1,2,3,3,4,4,5];

/// A frame of AC-3 has six blocks of 256 samples.
pub const SAMPLES: usize = 1536;

#[derive(Debug,Clone,Copy)]
pub struct Header {
    pub bytes: usize,
    pub rate: usize,
    pub blocks: usize,
    pub mode: usize,
    pub lfe: bool,
    pub bsid: usize,
    pub stream_type: usize,
    pub substream: usize,
}

impl Header {
    pub fn enhanced(&self) -> bool { self.bsid>10 }
    pub fn channels(&self) -> usize { CHANNELS[self.mode]+usize::from(self.lfe) }
}

fn frame_words(rate: usize, code: usize) -> R<usize> {
    let kbps = KBPS.get(code/2).ok_or_else(|| invalid(&format!("frame size code {code} at bit 34")))?;
    Ok(kbps*96000/rate + if rate==44100 { code&1 } else { 0 })
}

fn crc(data: &[u8]) -> u16 {
    let mut reg = 0;
    for &b in data {
        reg ^= u16::from(b)<<8;
        for _ in 0..8 {
            reg = (reg<<1) ^ if reg&0x8000!=0 { 0x8005 } else { 0 };
        }
    }
    reg
}

fn split(bytes: usize) -> usize { 2*(bytes/4+bytes/16) }

/// What the beginning of a syncframe states. Neither its end nor its checksums are looked at.
pub fn outline(data: &[u8]) -> R<Header> { Ok(read(data)?.0) }

/// The level of speech below full scale in dB that the syncframe states (dialnorm), for the
/// first programme of two.
pub fn dialogue_level(data: &[u8]) -> R<usize> {
    let (h,mut b) = header(data)?;
    Ok(syntax::information(&mut b,h)?[0])
}

fn read(data: &[u8]) -> R<(Header,Bits<'_>)> {
    if !data.starts_with(&[0x0b,0x77]) { return Err(invalid("missing sync word at bit 0")); }
    let bsid = usize::from(*data.get(5).ok_or_else(|| invalid("missing bsid at bit 40"))?>>3);
    if matches!(bsid,9|10|17..) { return Err(feature(&format!("bsid {bsid} at bit 40"))); }
    let mut b = Bits { data,pos:16 };
    let enhanced = bsid>10;
    let (stream_type,substream,size) = if enhanced {
        let t = b.get(2)?;
        if t==3 { return Err(invalid("reserved stream type at bit 16")); }
        (t,b.get(3)?,b.get(11)?+1)
    } else {
        b.skip(16)?;
        (0,0,0)
    };
    let rate = *RATES.get(b.get(2)?).ok_or_else(|| match enhanced {
        true => feature("half the usual sample rate at bit 32"),
        false => invalid("reserved sample rate at bit 32"),
    })?;
    let (words,blocks) = if enhanced {
        (size,[1,2,3,6][b.get(2)?])
    } else {
        let words = frame_words(rate,b.get(6)?)?;
        b.skip(8)?;
        (words,6)
    };
    let bytes = words*2;
    if bytes<10 { return Err(invalid("frame too short for bitstream information and CRC")); }
    let mode = b.get(3)?;
    if !enhanced {
        if mode>1 && mode&1!=0 { b.skip(2)?; }
        if mode&4!=0 { b.skip(2)?; }
        if mode==2 { b.skip(2)?; }
    }
    let lfe = b.bit()?;
    if enhanced { b.skip(5)?; }
    Ok((Header { bytes,rate,blocks,mode,lfe,bsid,stream_type,substream },b))
}

fn header(data: &[u8]) -> R<(Header,Bits<'_>)> {
    let (h,mut b) = read(data)?;
    let bytes = h.bytes;
    let frame = data.get(..bytes).ok_or_else(|| invalid(&format!("expected {bytes} bytes, got {}",data.len())))?;
    // §6.10.1 excludes the sync word from both remainders.
    let mut start = 2;
    if !h.enhanced() {
        start = split(bytes);
        if crc(&frame[2..start])!=0 { return Err(invalid("crc1 mismatch at byte 2")); }
    }
    if crc(&frame[start..])!=0 { return Err(invalid(&format!("crc2 mismatch at byte {}",bytes-2))); }
    b.data = &frame[..bytes-2];
    Ok((h,b))
}

/// Check one syncframe at the beginning of the supplied slice, including CRC.
pub fn inspect(data: &[u8]) -> R<Header> { header(data).map(|v| v.0) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(frame_words(48000,0).unwrap(),64);
        assert_eq!(frame_words(44100,0).unwrap(),69);
        assert_eq!(frame_words(44100,1).unwrap(),70);
        assert_eq!(frame_words(32000,37).unwrap(),1920);
        assert!(frame_words(48000,38).is_err());
        assert_eq!(split(140),86);
    }

    #[test]
    fn integrity() {
        assert_eq!(crc(&[0x80,0]),0x8009);
        assert_eq!(crc(&[0,1]),0x8005);
        let mut data = [0x0b,0x77,0,5,0x35,0x80,0,0,0,0,0,0];
        let check = crc(&data[2..10]);
        data[10..].copy_from_slice(&check.to_be_bytes());
        let h = inspect(&data).unwrap();
        assert!(h.enhanced());
        assert_eq!((h.bytes,h.blocks,h.mode,h.channels()),(12,6,2,3));
        for i in 0..data.len() { assert!(inspect(&data[..i]).is_err()); }
        data[9]^=1;
        assert!(inspect(&data).is_err());
    }
}
