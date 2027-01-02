#![allow(dead_code,unused_imports)]
mod adpcm;
use adpcm::{Codec::*,Adpcm,AudioFile};
#[derive(Debug)]
pub struct PErr { message:String,code:String }
type R<T> = Result<T,PErr>;
fn corrupt(code:&str,s:&str)->PErr { PErr {message:s.to_owned(),code:code.to_owned()} }
fn unsupported(code:&str,s:&str)->PErr { corrupt(code,s) }
fn main() {
    // Stereo. Distinct histories, deltas and opposite signed errors.
    // Microsoft Multimedia Standards Update, pp. 22-25.
    let mut decoder=Adpcm::new(Microsoft,2).unwrap();
    for (pred,(a,b)) in [(256,0),(512,-256),(0,0),(192,64),(240,0),(460,-208),(392,-232)].into_iter().enumerate() {
        for byte in 0..=255u8 {
            let mut block=vec![pred as u8,pred as u8];
            for x in [4097i16,53,-317,1000,201,-500] {block.extend(x.to_le_bytes());}
            block.extend([byte,0x11]);
            let actual=decoder.decode(&block).unwrap();
            assert_eq!(&actual[..4],&[201,-500,-317,1000]);
            for (ch,(code,delta,last,prev)) in [(byte>>4,4097,-317,201),(byte&15,53,1000,-500)].into_iter().enumerate() {
                let error=if code>=8 {i32::from(code)-16} else {i32::from(code)};
                let next=((last*a+prev*b)/256+delta*error).clamp(-32768,32767);
                assert_eq!(i32::from(actual[4+ch]),next);
                let multiplier=[230,230,230,230,307,409,512,614,768][error.unsigned_abs() as usize];
                assert_eq!(i32::from(actual[6+ch]),((next*a+last*b)/256+delta*multiplier/256).clamp(-32768,32767));
            }
        }
    }
    let mut y=Adpcm::new(Yamaha,2).unwrap();
    assert_eq!(y.decode(&[0xf7]).unwrap(),[238,-238]);
    y.decode(&[0xf7;20]).unwrap();
    assert_eq!(y.decode(&[0x08]).unwrap(),[29695,-29696]);
    let wave=decoder.write_wave(&[0;16],8000,16).unwrap();
    assert_eq!(AudioFile::read(&wave).unwrap().decode(false).unwrap(),[0;16]);
    let i=wave.windows(4).position(|w|w==b"fact").unwrap()+8;
    for n in 9u32..2057 {
        let mut bad=wave.clone();
        bad[i..i+4].copy_from_slice(&n.to_le_bytes());
        assert!(AudioFile::read(&bad).is_err());
    }
    // 3 mono samples, initial two and a high nibble. Four bits of padding (p.24).
    let mut padded=Adpcm::new(Microsoft,1).unwrap().write_wave(&[0;3],8000,8).unwrap();
    assert_eq!(&padded[38..40],&4u16.to_le_bytes());
    padded[38..40].copy_from_slice(&3u16.to_le_bytes());
    padded[28..32].copy_from_slice(&21334u32.to_le_bytes());
    match AudioFile::read(&padded) {
        Ok(f)=>assert_eq!(f.decode(false).unwrap(),[0;3]),
        Err(e)=>println!("Padded mono block rejected: {}",e.message),
    }
}
