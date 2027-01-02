//! ADPCM blocks and audio files. PCM samples are channel-interleaved.
//! The OKI block API uses native signed 12-bit values. File APIs expose i16.
use crate::{corrupt,unsupported,PErr,R};
const STEP:[i32;89] = [7,8,9,10,11,12,13,14,16,17,19,21,23,25,28,31,34,37,41,45,50,55,60,66,73,80,88,97,107,118,130,143,157,173,190,209,230,253,279,307,337,371,408,449,494,544,598,658,724,796,876,963,1060,1166,1282,1411,1552,1707,1878,2066,2272,2499,2749,3024,3327,3660,4026,4428,4871,5358,5894,6484,7132,7845,8630,9493,10442,11487,12635,13899,15289,16818,18500,20350,22385,24623,27086,29794,32767];
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Codec { Ima,QuickTime,Oki,Microsoft,Xa,Yamaha }
use Codec::*;

#[derive(Clone,Copy)]
enum State {
    Index(i32,i32,bool),
    Linear(i64,i64,(i16,i16),i64),
    Width(i32,i32),
    Three(i32,i32),
}
fn signed(code:u8) -> i32 { ((code<<4) as i8>>4) as i32 }
impl State {
    fn apply(&mut self,c:u8) -> R<i16> {
        match self {
            State::Index(p,i,oki) => {
                // The 49 Dialogic steps coincide with IMA entries 8 through 56.
                let s = STEP[*i as usize+if *oki {8} else {0}];
                // Dialogic forms one differential and truncates it once.
                // DVI instead shifts each contribution separately.
                let d = if *oki { (2*i32::from(c&7)+1)*s/8 } else {
                    s/8+i32::from(c&1)*(s/4)+i32::from(c>>1&1)*(s/2)+i32::from(c>>2&1)*s
                };
                let range = if *oki {2048} else {32768};
                *p = (*p+if c<8 {d} else {-d}).clamp(-range,range-1);
                *i = (*i+[-1,-1,-1,-1,2,4,6,8][(c&7) as usize]).clamp(0,if *oki {48} else {88});
                Ok(*p as i16)
            }
            State::Width(sample,width) => {
                // Y8950 Table 1-2. Yamaha WAVE uses the fractional part of
                // a multiplier truncated to eight bits, before adaptation.
                let m = usize::from(c&7);
                let change = (2*m as i32+1)* *width/8;
                *sample = (*sample+if c<8 { change } else { -change }).clamp(-32768,32767);
                let factor = [9,9,9,9,12,16,20,24][m]*256/10;
                *width = (*width*factor/256).clamp(127,24576);
                Ok(*sample as i16)
            }
            State::Three(sample,index) => {
                let step = STEP[*index as usize];
                let diff = step/4+i32::from(c&1)*(step/2)+i32::from(c>>1&1)*step;
                *sample = (*sample+if c<4 { diff } else { -diff }).clamp(-32768,32767);
                *index = (*index+[-1,-1,1,2][usize::from(c&3)]).clamp(0,88);
                Ok(*sample as i16)
            }
            State::Linear(x,y,k,d) => {
                let (a,b) = (i64::from(k.0),i64::from(k.1));
                let z = ((*x*a+*y*b)/256+signed(c) as i64 * *d).clamp(-32768,32767);
                let scale = [230,230,230,230,307,409,512,614,768,614,512,409,307,230,230,230][c as usize];
                *d = (*d*scale/256).max(16);
                if *d>i32::MAX as i64 { return Err(no("MS adaptation exceeds 31 bits")); }
                *y = *x;
                *x = z;
                Ok(z as i16)
            }
        }
    }
    fn best(&mut self,x:i16) -> R<u8> {
        let mut best = None;
        for c in 0..if matches!(self,State::Three(..)) { 8 } else { 16 } {
            let mut next = *self;
            if let Ok(y) = next.apply(c) {
                // Keep generated MS blocks interoperable with readers that
                // store the adaptive delta in a signed 16-bit word. At least
                // code zero is always available. Do not narrow the decoder.
                if matches!(next,State::Linear(_,_,_,delta) if delta>32767) { continue; }
                // Among equal clipped reconstructions prefer the smaller
                // signed magnitude, as for positive codes.
                if let Some((_,old,State::Linear(prev,_,_,_))) = best {
                    if prev==i64::from(y) && signed(c).abs()<signed(old).abs() {
                        best = Some((x.abs_diff(y),c,next));
                        continue;
                    }
                }
                let cost = x.abs_diff(y);
                if best.is_none_or(|(err,_,_)| cost<err) { best = Some((cost,c,next)); }
            }
        }
        let (_,c,next) = best.ok_or_else(|| no("no representable code"))?;
        *self = next;
        Ok(c)
    }
}

impl Codec {
    fn header(self,b:&[u8]) -> R<(State,usize,Vec<i16>)> {
        let le = |i:usize| i16::from_le_bytes([b[i],b[i+1]]);
        match self {
            Ima if b.len()>=4 && b[2]<=88 && b[3]==0 =>
                Ok((State::Index(le(0) as i32,b[2] as i32,false),4,vec![le(0)])),
            QuickTime if b.len()==34 && b[1]&127<=88 =>
                Ok((State::Index((i16::from_be_bytes([b[0],b[1]]) & !127) as i32,(b[1]&127) as i32,false),2,vec![])),
            Oki => Ok((State::Index(0,0,true),0,vec![])),
            Microsoft if b.len()>=7 && b[0]<7 && le(1)>=16 =>
                Ok((State::Linear(le(3) as i64,le(5) as i64,MS_COEFFICIENTS[b[0] as usize],le(1) as i64),7,vec![le(5),le(3)])),
            Yamaha => Ok((State::Width(0,127),0,vec![])),
            _ => Err(bad("invalid mono ADPCM header, index, delta or block size")),
        }
    }

    /// One independent mono block. For consecutive packets use Adpcm.
    pub fn decode(self,b:&[u8]) -> R<Vec<i16>> {
        Adpcm::new(self,1)?.decode(b)
    }

    pub fn encode(self,pcm:&[i16]) -> R<Vec<u8>> {
        Adpcm::new(self,1)?.encode(pcm)
    }
}

/// The seven mandatory WAVE coefficient pairs in signed 8.8 format.
pub const MS_COEFFICIENTS:[(i16,i16);7] = [
    (256,0),(512,-256),(0,0),(192,64),(240,0),(460,-208),(392,-232),
];

mod blocks;
pub use blocks::Adpcm;
mod xa;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_keeps_adaptation_in_signed_word_range() {
        // Several codes clip to the same negative rail. Choosing -8
        // makes the next delta 60000 and breaks signed-word readers.
        let bytes = Microsoft.encode(&[-20000,0,-32768,-14800]).unwrap();
        let (mut state,_,_) = Microsoft.header(&bytes).unwrap();
        state.apply(bytes[7]>>4).unwrap();
        assert!(matches!(state,State::Linear(-32768,_,_,16..=32767)));
        assert_eq!(Microsoft.decode(&bytes).unwrap(),[-20000,0,-32768,-14800]);

        // Decoding existing wide-delta streams still follows the recurrence.
        assert_eq!(Microsoft.decode(&[0,32,78,0,0,0,0,0x81]).unwrap(),[0,0,-32768,27232]);
    }

    #[test]
    fn boundaries_and_nibble_order() {
        assert_eq!(Ima.encode(&[i16::MIN]).unwrap(),[0,128,0,0]);
        assert_eq!(Ima.decode(&[0,0,0,0,0xf7]).unwrap(),[0,11,-19]);
        assert!(Ima.decode(&[0,0,89,0]).is_err());
        assert!(Ima.decode(&[0,0,0,1]).is_err());
        assert!(Microsoft.decode(&[7,16,0,0,0,0,0]).is_err());
        assert!(Microsoft.decode(&[0,15,0,0,0,0,0]).is_err());
        assert_eq!(Oki.decode(&[0x18]).unwrap(),[6,4]);
        assert!(Oki.encode(&[2048,0]).is_err());
        assert!(QuickTime.decode(&[0;33]).is_err());
        assert_eq!(QuickTime.encode(&[i16::MAX;64]).unwrap()[..2],[127,128]);
        for codec in [Ima,QuickTime,Oki,Microsoft,Xa] {
            assert!(codec.decode(&[]).is_err());
            assert!(codec.encode(&[]).is_err());
        }
        let mut block = [0;128];
        block[16]=0x87;
        let p = Xa.decode(&block).unwrap();
        assert_eq!((p[0],p[28]),(28672,-32768));
        block[12]=1;
        assert!(Xa.decode(&block).is_err());
    }
}

mod files;
pub use files::{AudioFile,Packets};
pub use xa::{XaDisc,XaTrack};
#[cfg(test)]
mod file_tests;
