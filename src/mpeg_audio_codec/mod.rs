//! Frame-oriented MPEG audio Layers I and II. Input and output PCM are
//! interleaved in stream order. Keep the same codec for consecutive frames.
use crate::{math,mpeg_audio::Header,unsupported,PErr,R};

mod bank;
mod encode;
pub use encode::{Encoder,StereoMode};

fn invalid(message:&str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",format!("MPEG audio: {message}"))
}

// ISO/IEC 11172-3 B.2a–d. A row lists levels, including zero for
// unallocated bands. Its length also fixes the allocation field width.
type Row=&'static [u32];
const HIGH:Row=&[0,3,7,15,31,63,127,255,511,1023,2047,4095,8191,16383,32767,65535];
const MID:Row=&[0,3,5,7,9,15,31,63,127,255,511,1023,2047,4095,8191,65535];
const LOW:Row=&[0,3,5,7,9,15,31,65535];
const TAIL:Row=&[0,3,5,65535];
const SHORT:Row=&[0,3,5,9,15,31,63,127,255,511,1023,2047,4095,8191,16383,32767];
const SEVEN:Row=&[0,3,5,9,15,31,63,127];
const LONG_BANDS:[Row;30]=[
    HIGH,HIGH,HIGH,MID,MID,MID,MID,MID,MID,MID,MID,
    LOW,LOW,LOW,LOW,LOW,LOW,LOW,LOW,LOW,LOW,LOW,LOW,
    TAIL,TAIL,TAIL,TAIL,TAIL,TAIL,TAIL,
];
const SHORT_BANDS:[Row;12]=[
    SHORT,SHORT,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,
];

// EN 300 401 V1.4.1, §§7.1.6–7, Table 15.
const WIDE:Row=&[0,3,5,7,9,15,31,63,127,255,511,1023,2047,4095,8191,16383];
const THREE:Row=&[0,3,5,9];
const LSF:[Row;30]=[
    WIDE,WIDE,WIDE,WIDE,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,SEVEN,
    THREE,THREE,THREE,THREE,THREE,THREE,THREE,THREE,THREE,THREE,
    THREE,THREE,THREE,THREE,THREE,THREE,THREE,THREE,THREE,
];

fn layout(rate:u32,channels:u8,kbps:u32) -> R<&'static [Row]> {
    let bad=||unsupported("unsupported_format",
        &format!("Layer II: {rate} Hz with {channels} channels at {kbps} kbit/s"));
    if !(1..=2).contains(&channels) { return Err(bad()); }
    match rate {
        16000|22050|24000 if matches!(kbps,8|16|24|32|40|48|56|64|80|96|112|128|144|160) => Ok(&LSF),
        32000|44100|48000 => {
            match kbps {
                32|48|56|80 if channels==1 => (),
                64|96|112|128|160|192 => (),
                224|256|320|384 if channels==2 => (),
                _ => return Err(bad()),
            }
            let per_channel=kbps/u32::from(channels);
            if per_channel<=48 {
                Ok(&SHORT_BANDS[..if rate==32000 {12} else {8}])
            } else {
                Ok(&LONG_BANDS[..if rate==48000 || per_channel<=80 {27} else {30}])
            }
        }
        _ => Err(bad()),
    }
}

fn scale(index:usize) -> f64 {
    // Table B.1 descends one octave every three indices.
    math::exp2(1.0-index as f64/3.0)
}

// §2.4.3.1 and B.5. Exclude sync, ID, layer, protection and the
// check word itself. The protected fields can end inside a byte.
fn checksum(header:&[u8],bits:&[u8],n:usize) -> u16 {
    let mut crc=0xffffu16;
    for (i,&byte) in header[2..4].iter().chain(bits).enumerate() {
        let count=(16+n).saturating_sub(i*8).min(8);
        if count==0 { break; }
        for bit in (0..count).map(|j| byte>>(7-j)&1) {
            let feedback=(crc>>15)^u16::from(bit);
            crc<<=1;
            if feedback!=0 { crc^=0x8005; }
        }
    }
    crc
}

struct Reader<'a> {
    data:&'a [u8],
    at:usize,
}

impl Reader<'_> {
    fn get(&mut self,n:u32) -> R<u32> {
        let mut value=0;
        for _ in 0..n {
            let byte=self.data.get(self.at/8)
                .ok_or_else(||invalid(&format!("audio data ends at bit {}",self.at)))?;
            value=(value<<1)|u32::from(byte>>(7-self.at%8)&1);
            self.at+=1;
        }
        Ok(value)
    }

    fn factor(&mut self) -> R<f64> {
        let index=self.get(6)?;
        if index==63 { return Err(invalid(&format!("no scale factor 63 at audio bit {}",self.at-6))); }
        Ok(scale(index as usize))
    }

    fn factors(&mut self,selection:u32) -> R<[f64;3]> {
        let a=self.factor()?;
        Ok(match selection {
            0 => [a,self.factor()?,self.factor()?],
            1 => [a,a,self.factor()?],
            2 => [a,a,a],
            _ => { let b=self.factor()?; [a,b,b] }
        })
    }

    // §§2.4.3.2–3. Inverting the sign bit, adding D and multiplying
    // by C reduces to a centered integer lattice with spacing 2/levels.
    fn samples(&mut self,levels:u32,layer_one:bool) -> R<[f64;3]> {
        let mut out=[0.0;3];
        if levels==0 { return Ok(out); }
        let grouped=!layer_one && matches!(levels,3|5|9);
        let at=self.at;
        let mut packed=if grouped {self.get((levels*levels*levels).ilog2()+1)?} else {0};
        for value in &mut out[..if layer_one {1} else {3}] {
            let code=if grouped {
                let digit=packed%levels;
                packed/=levels;
                digit
            } else {
                self.get(levels.ilog2()+1)?
            };
            if code>=levels {
                return Err(invalid(&format!("sample {code} outside {levels} levels at audio bit {at}")));
            }
            *value=(f64::from(2*code+1)-f64::from(levels))/f64::from(levels);
        }
        if packed!=0 { return Err(invalid(&format!("invalid grouped sample at audio bit {at}"))); }
        Ok(out)
    }
}

#[derive(Clone,Copy,Default)]
struct Band {
    levels:u32,
    selection:u32,
    factors:[f64;3],
}

type Slot=[[f64;32];2];

fn unpack(frame:&[u8],h:Header) -> R<Vec<Slot>> {
    let layer_one=h.layer==1;
    let rows=if layer_one { &[][..] } else if h.sample_rate<32000 {
        &LSF[..]
    } else if h.bit_rate==0 {
        &LONG_BANDS[..if h.sample_rate==48000 {27} else {30}]
    } else {
        layout(h.sample_rate,h.channels,h.bit_rate/1000)
            .map_err(|_|invalid("forbidden Layer II bitrate and mode at byte 2"))?
    };
    let count=if layer_one {32} else {rows.len()};
    let channels=usize::from(h.channels);
    let bound=if frame[3]>>6==1 {4*(1+usize::from(frame[3]>>4&3))} else {32};
    let protected=frame[1]&1==0;
    let start=if protected {6} else {4};
    let mut bits=Reader { data:frame.get(start..).ok_or_else(|| invalid("missing CRC at byte 4"))?, at:0 };
    let mut bands=[[Band::default();2];32];
    for (sb,pair) in bands[..count].iter_mut().enumerate() {
        for band in &mut pair[..if sb<bound {channels} else {1}] {
            band.levels=if layer_one {
                match bits.get(4)? {
                    0 => 0,
                    15 => return Err(invalid(&format!("Layer I allocation 15 in band {sb} at audio bit {}",bits.at-4))),
                    n => (1<<(n+1))-1,
                }
            } else {
                let row=rows[sb];
                row[bits.get(row.len().ilog2())? as usize]
            };
        }
        if sb>=bound { pair[1].levels=pair[0].levels; }
    }
    for band in bands[..count].iter_mut().flat_map(|pair|&mut pair[..channels]) {
        if band.levels!=0 { band.selection=if layer_one {2} else {bits.get(2)?}; }
    }
    if protected && u16::from_be_bytes([frame[4],frame[5]])!=checksum(frame,bits.data,bits.at) {
        return Err(invalid("CRC mismatch at byte 4"));
    }
    for band in bands[..count].iter_mut().flat_map(|pair|&mut pair[..channels]) {
        if band.levels!=0 { band.factors=bits.factors(band.selection)?; }
    }

    // An intensity pair shares a sample, but retains both scale factors.
    let stride=if layer_one {1} else {3};
    let mut slots=vec![[[0.0;32];2];12*stride];
    for (g,group) in slots.chunks_exact_mut(stride).enumerate() {
        for (sb,pair) in bands[..count].iter().enumerate() {
            let mut values=[0.0;3];
            for (ch,band) in pair[..channels].iter().enumerate() {
                if ch==0 || sb<bound { values=bits.samples(band.levels,layer_one)?; }
                for (slot,value) in group.iter_mut().zip(values) {
                    slot[ch][sb]=value*band.factors[g/4];
                }
            }
        }
    }
    Ok(slots)
}

/// Read the header and determine the exact number of bytes to supply.
/// Free-format frames require an explicit unpadded size in bytes.
pub fn frame_header(frame:&[u8],free_bytes:Option<usize>) -> R<Header> {
    if frame.len()<4 || frame[0]!=255 || frame[1]>>5!=7 {
        return Err(invalid("missing frame sync at byte 0"));
    }
    if frame[1]&24==0 { return Err(unsupported("unsupported_profile","MPEG-2.5 audio at byte 1")); }
    let free=frame[2]>>4==0;
    let mut head=[frame[0],frame[1],frame[2],frame[3]];
    // The shared probe needs a bitrate index to find the next frame.
    // Here the caller already supplied its extent. Read only the other
    // fields and replace the length and bitrate before using them.
    if free { head[2]|=0x10; }
    let mut h=Header::read(&head).ok_or_else(||invalid("invalid frame header at byte 0"))?;
    if h.layer==3 { return Err(unsupported("unsupported_codec","Layer III at byte 1 needs the MP3 decoder")); }
    if free {
        // 11172-3 §§2.1.67 and 2.4.3.1, J.52 Annex A Table A.1 and §A.3.
        let (slot,limit)=match (h.layer,h.sample_rate<32000) {
            (1,false) => (4,12*448000),
            (1,true) => (4,12*256000),
            (_,false) => (1,144*384000),
            (_,true) => (1,144*160000),
        };
        let bytes=free_bytes.ok_or_else(||
            unsupported("unsupported_format","free format at byte 2 needs the unpadded frame size"))?;
        if bytes<4 || bytes%slot!=0 || bytes/slot>(limit/h.sample_rate) as usize {
            return Err(invalid(&format!("invalid unpadded free format size {bytes} at byte 2")));
        }
        h.length=(bytes+slot*usize::from(frame[2]>>1&1)) as u32;
        h.bit_rate=0;
    } else if free_bytes.is_some() {
        return Err(invalid("expected a free format header at byte 2"));
    }
    Ok(h)
}

/// A decoding error leaves the synthesis history unchanged.
#[derive(Default)]
pub struct Decoder {
    last:Option<Header>,
    free_bytes:Option<usize>,
    banks:[bank::Synthesis;2],
}

fn rounded(s:f64) -> i16 { (s*32768.0).round() as i16 }

impl Decoder {
    /// Decode one complete frame, including its four-byte header.
    /// For free format the caller supplies the exact frame boundary.
    pub fn decode(&mut self,frame:&[u8]) -> R<Vec<i16>> {
        let (h,slots)=self.slots(frame)?;
        let mut pcm=Vec::with_capacity(h.samples() as usize*usize::from(h.channels));
        for slot in slots {
            let a=self.banks[0].push(&slot[0]);
            if h.channels==1 { pcm.extend(a.map(rounded)); } else {
                let b=self.banks[1].push(&slot[1]);
                for (l,r) in a.into_iter().zip(b) { pcm.extend([rounded(l),rounded(r)]); }
            }
        }
        Ok(pcm)
    }

    /// The same without rounding. Each channel is appended to its own vector, and full scale
    /// is 1.
    pub fn decode_planar(&mut self,frame:&[u8],out:&mut [Vec<f32>]) -> R<()> {
        let (_,slots)=self.slots(frame)?;
        for slot in slots {
            for ((bank,sub),out) in self.banks.iter_mut().zip(&slot).zip(out.iter_mut()) {
                out.extend(bank.push(sub).map(|s| s as f32));
            }
        }
        Ok(())
    }

    fn slots(&mut self,frame:&[u8]) -> R<(Header,Vec<Slot>)> {
        let unpadded=if frame.len()>=4 && frame[2]>>4==0 {
            let slot=if frame[1]>>1&3==3 {4} else {1};
            Some(frame.len()-slot*usize::from(frame[2]>>1&1))
        } else {None};
        let h=frame_header(frame,unpadded)?;
        if self.last.is_some() && self.free_bytes!=unpadded {
            return Err(invalid("free format slot count or bitrate mode changed at byte 2"));
        }
        if h.length as usize!=frame.len() {
            return Err(invalid(&format!("header requires {} bytes, got {}",h.length,frame.len())));
        }
        match frame[3]&3 {
            2 => return Err(invalid("reserved emphasis at byte 3")),
            1|3 => return Err(unsupported("unsupported_format","MPEG audio de-emphasis requested at byte 3")),
            _ => (),
        }
        if self.last.is_some_and(|prev| !prev.matches(&h)) {
            return Err(unsupported("unsupported_format","MPEG audio layer, sample rate or channels changed at byte 0"));
        }
        let slots=unpack(frame,h)?;
        self.last=Some(h);
        self.free_bytes=unpadded;
        Ok((h,slots))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_limits_and_widths() {
        for (rate,ch,kbps,len,width) in [
            (48000,1,48,8,26),(32000,2,96,12,38),(44100,1,56,27,88),
            (48000,2,384,27,88),(44100,2,192,30,94),(24000,2,64,30,75),
        ] {
            let rows=layout(rate,ch,kbps).unwrap();
            assert_eq!(len,rows.len());
            assert_eq!(width,rows.iter().map(|r| r.len().ilog2()).sum::<u32>());
        }
        for (rate,ch,kbps) in [(32000,2,80),(48000,1,224),(48000,0,192),(1,1,48)] {
            assert!(layout(rate,ch,kbps).is_err());
        }
    }

    #[test]
    fn quantizers_and_unused_words() {
        // The first sample is the least significant base-three digit.
        let mut r=Reader {data:&[5<<3],at:0};
        assert_eq!(r.samples(3,false).unwrap(),[2.0/3.0,0.0,-2.0/3.0]);
        let mut r=Reader {data:&[0b00011000],at:0};
        for expected in [-2.0/3.0,0.0,2.0/3.0] {
            assert_eq!(r.samples(3,true).unwrap()[0],expected);
        }
        assert_eq!(r.at,6);
        for (n,layer_one) in [(3,false),(5,false),(9,false),(3,true),(65535,false)] {
            assert!(Reader {data:&[255;8],at:0}.samples(n,layer_one).is_err());
        }
        assert!(Reader {data:&[252],at:0}.factor().is_err());
        assert!(Reader {data:&[0],at:0}.samples(9,false).is_err());
    }

    #[test]
    fn scale_selection() {
        // Indices 0,3,6 represent 2,1,1/2.
        for (i,want,n) in [(0,[2.,1.,0.5],18),(1,[2.,2.,1.],12),(2,[2.,2.,2.],6),(3,[2.,1.,1.],12)] {
            let mut r=Reader {data:&[0,0x31,0x80],at:0};
            assert_eq!(r.factors(i).unwrap(),want);
            assert_eq!(r.at,n);
        }
    }

    #[test]
    fn free_format_obeys_slot_size_and_padding() {
        for (id,slot,n) in [(0xff,4,400),(0xfd,1,713),(0xf7,4,400),(0xf5,1,713)] {
            let mut decoder=Decoder::default();
            let mut frame=vec![255,id,4,0];
            frame.resize(n,0);
            let pcm=decoder.decode(&frame).unwrap();
            assert_eq!(pcm,vec![0;if slot==4 {768} else {2304}]);
            frame[2]|=2;
            assert!(decoder.decode(&frame).is_err());
            frame.resize(n+slot,0);
            assert_eq!(pcm,decoder.decode(&frame).unwrap());
            frame.resize(2000,0);
            assert!(Decoder::default().decode(&frame).is_err());
        }
    }

    #[test]
    fn header_limits() {
        assert!(frame_header(&[255,253,0,0],Some(usize::MAX)).is_err());
        assert!(frame_header(&[255,255,0,0],Some(101)).is_err());
        assert!(frame_header(&[255,245,0,0],None).is_err());
        assert!(frame_header(&[255,253,96,0],Some(512)).is_err());
        assert_eq!(frame_header(&[255,247,10,0],Some(768)).unwrap().length,772);
    }

    #[test]
    fn no_history_change_after_damage() {
        let mut enc=Encoder::new(48000,1,192).unwrap().with_crc(true);
        let mut pcm=[0;1152];
        pcm[1090]=28000;
        let first=enc.encode(&pcm).unwrap();
        let second=enc.encode(&[0;1152]).unwrap();
        let (mut clean,mut retry)=(Decoder::default(),Decoder::default());
        assert_eq!(clean.decode(&first).unwrap(),retry.decode(&first).unwrap());
        let mut bad=second.clone();
        bad[4]^=1;
        assert!(retry.decode(&bad).is_err());
        let expected=clean.decode(&second).unwrap();
        assert!(expected.iter().any(|&x| x!=0));
        assert_eq!(expected,retry.decode(&second).unwrap());
    }
}

#[cfg(test)]
mod damage {
    use super::*;

    #[test]
    fn corrupt_allocation_and_group_words() {
        // 48 kHz, 128 kbit/s, mono. The 88 allocation bits end at
        // byte 15. With one allocated band and SCFSI=2 the first
        // five-bit grouped sample starts at byte 16.
        let mut frame=vec![255,253,132,192];
        frame.resize(384,0);
        frame[4]=16;
        frame[15]=128;
        for word in 0..32 {
            frame[16]=word<<3;
            assert_eq!(Decoder::default().decode(&frame).is_ok(),word<27);
        }
        frame[1]=255;
        frame[4]=240;
        let h=frame_header(&frame,None).unwrap();
        frame.resize(h.length as usize,0);
        assert!(Decoder::default().decode(&frame).unwrap_err().message.contains("allocation 15"));
    }

    #[test]
    fn complete_headers_do_not_guarantee_enough_sample_bits() {
        // Try all sixteen bit-rate indices, modes and rate indices,
        // including reserved combinations and the shortest slot counts.
        let mut rejected=0;
        for version_layer in [0xf5,0xf7,0xfd,0xff] {
            for index in 0..=255 {
                for mode in [0,64,128,192] {
                    let head=[255,version_layer,index,mode];
                    let mut frame=head.to_vec();
                    if let Ok(h)=frame_header(&head,None) {
                        frame.resize(h.length as usize,255);
                    }
                    if Decoder::default().decode(&frame).is_err() { rejected+=1; }
                }
            }
        }
        assert_eq!(rejected,4096);
    }
}
