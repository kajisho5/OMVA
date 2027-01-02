//! DTS Coherent Acoustics core frames, ETSI TS 102 114 V1.6.1 section 5.
mod codes;
mod scale;
mod synthesis;

use crate::{corrupt, unsupported, PErr, R};
use synthesis::{Bank, Lfe};

#[derive(Debug)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: usize,
    /// Signed 24-bit samples in WAVE speaker order.
    pub samples: Vec<i32>,
}

fn bad(msg: &str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg: &str) -> PErr { unsupported("unsupported_profile",msg) }

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data,pos:0 } }

    fn read(&mut self, n: usize) -> R<usize> {
        if self.pos+n > self.data.len()*8 { return Err(bad("DTS truncated field in core frame")); }
        let byte = self.pos/8;
        let offset = self.pos&7;
        self.pos += n;
        if n == 1 { return Ok(usize::from((self.data[byte] >> (7-offset)) & 1)); }
        let end = self.pos.div_ceil(8);
        let mut value = 0u64;
        for &v in &self.data[byte..end] { value = value<<8 | u64::from(v); }
        Ok(((value >> (8*end-self.pos)) & ((1u64<<n)-1)) as usize)
    }

    fn flag(&mut self) -> R<bool> { Ok(self.read(1)? != 0) }
}

struct Header {
    blocks: usize,
    mode: usize,
    rate: u32,
    lossless: bool,
    crc: bool,
    sync: bool,
    lfe: usize,
    perfect: bool,
    front: bool,
    rear: bool,
    gain: f64,
    timestamp: bool,
}

impl Header {
    fn parse(b: &mut Bits) -> R<Self> {
        b.read(32)?;
        if !b.flag()? || b.read(5)? != 31 { return Err(limit("DTS termination frame")); }
        let crc = b.flag()?;
        let blocks = b.read(7)?+1;
        if !matches!(blocks,8|16|32|64|128) { return Err(bad("DTS invalid normal block count")); }
        b.read(14)?;
        let mode = b.read(6)?;
        if mode > 9 { return Err(limit("DTS core speaker arrangement above 5.1")); }
        let rate = [0,8000,16000,32000,0,0,11025,22050,44100,0,0,12000,24000,48000,0,0][b.read(4)?];
        if rate == 0 { return Err(bad("DTS reserved SFREQ")); }
        let transmission = b.read(5)?;
        // Table 5-7 lists 29 as open. The audio data syntax also
        // explicitly selects the lossless step table for 0x1f.
        if matches!(transmission,25..=28|30) { return Err(bad("DTS invalid RATE")); }
        let lossless = transmission == 31;
        if b.flag()? { return Err(bad("DTS nonzero fixed bit")); }
        if b.flag()? { return Err(limit("DTS dynamic range control")); }
        let timestamp = b.flag()?;
        if b.flag()? { return Err(limit("DTS auxiliary data")); }
        if b.flag()? { return Err(limit("DTS HDCD")); }
        b.read(3)?;
        if b.flag()? { return Err(limit("DTS extended audio")); }
        let sync = b.flag()?;
        let lfe = b.read(2)?;
        if lfe == 3 { return Err(bad("DTS reserved LFE mode")); }
        b.read(1)?;
        // Section 5.4 requires extracting legacy CRC fields without testing them.
        if crc { b.read(16)?; }
        let perfect = b.flag()?;
        let version = b.read(4)?;
        b.read(2)?;
        if matches!(b.read(3)?,4|7) { return Err(bad("DTS reserved source PCM precision")); }
        let front = b.flag()? || mode == 3;
        let rear = b.flag()?;
        if front && mode == 0 || rear && mode < 8 { return Err(bad("DTS missing sum/difference pair")); }
        let dial = b.read(4)? as f64;
        let gain = match version {
            6 => crate::math::from_decibels(-16.0-dial),
            7 => crate::math::from_decibels(-dial),
            _ => 1.0,
        };
        Ok(Self { blocks,mode,rate,lossless,crc,sync,lfe,perfect,front,rear,gain,timestamp })
    }

    fn speakers(&self) -> Vec<usize> {
        let mut order = match self.mode {
            0 => vec![0],
            1..=4 => vec![0,1],
            5 => vec![1,2,0],
            6 => vec![0,1,2],
            7 => vec![1,2,0,3],
            8 => vec![0,1,2,3],
            _ => vec![1,2,0,3,4],
        };
        if self.lfe != 0 {
            let front = match self.mode { 0=>1, 5|7|9=>3, _=>2 };
            order.insert(front,order.len());
        }
        order
    }
}

#[derive(Clone,Default)]
struct Channel {
    bands: usize,
    transient: usize,
    scale: usize,
    allocation: usize,
    select: [usize;27],
    adjust: [f64;27],
    bits: [usize;32],
    split: [usize;32],
    levels: [[f64;2];32],
}

fn channels(b: &mut Bits, h: &Header) -> R<Vec<Channel>> {
    let count = b.read(3)?+1;
    if count != h.speakers().len()-usize::from(h.lfe!=0) { return Err(bad("DTS PCHS disagrees with AMODE")); }
    let mut ch = vec![Channel::default();count];
    for c in &mut ch {
        c.bands = b.read(5)?+2;
        if c.bands > 32 { return Err(bad("DTS too many active subbands")); }
        c.adjust.fill(1.0);
    }
    for c in &ch {
        if b.read(5)?+1 < c.bands { return Err(limit("DTS high frequency VQ table omitted in Annex D.10.2")); }
    }
    for _ in &ch {
        if b.read(3)? != 0 { return Err(limit("DTS joint subband coding")); }
    }
    for c in &mut ch { c.transient = b.read(2)?; }
    for c in &mut ch {
        c.scale = b.read(3)?;
        if c.scale == 7 { return Err(bad("DTS invalid scale factor codebook")); }
    }
    for c in &mut ch {
        c.allocation = b.read(3)?;
        if c.allocation == 7 { return Err(bad("DTS invalid allocation codebook")); }
    }
    let widths = [1,2,2,2,2,3,3,3,3,3];
    for (i,&w) in widths.iter().enumerate() {
        for c in &mut ch { c.select[i+1] = b.read(w)?; }
    }
    for (i,&w) in widths.iter().enumerate() {
        for c in &mut ch {
            if c.select[i+1] < (1<<w)-1 {
                c.adjust[i+1] = [1.0,1.125,1.25,1.4375][b.read(2)?];
            }
        }
    }
    if h.crc { b.read(16)?; }
    Ok(ch)
}

fn side(b: &mut Bits, ch: &mut [Channel], h: &Header, groups: usize) -> R<()> {
    for c in ch.iter() {
        if b.read(c.bands)? != 0 { return Err(limit("DTS ADPCM coefficient table omitted in Annex D.10.1")); }
    }
    for c in ch.iter_mut() {
        for a in &mut c.bits[..c.bands] {
            *a = if c.allocation < 5 { codes::huff(b,12,c.allocation)? as usize }
                else { b.read(c.allocation-1)? };
            if *a > 26 { return Err(bad("DTS invalid subband bit allocation")); }
        }
    }
    for c in ch.iter_mut() {
        for i in 0..c.bands {
            c.split[i] = if groups > 1 && c.bits[i] != 0 { codes::huff(b,4,c.transient)? as usize } else { 0 };
            if c.split[i] >= groups { return Err(bad("DTS transient outside subframe")); }
        }
    }
    let steps = if h.lossless { scale::LOSSLESS } else { scale::LOSSY };
    for c in ch {
        let table: &[u32] = if c.scale == 6 { &scale::LONG } else { &scale::SHORT };
        let mut sum = 0i32;
        for i in 0..c.bands {
            let a = c.bits[i];
            if a == 0 { continue; }
            for k in 0..=usize::from(c.split[i] != 0) {
                sum = if c.scale < 5 { sum+codes::huff(b,129,c.scale)? } else { b.read(c.scale+1)? as i32 };
                let factor = table.get(sum as usize).ok_or_else(|| bad("DTS invalid subband scale"))?;
                c.levels[i][k] = f64::from(*factor)*f64::from(steps[a])*c.adjust[a]/4194304.0;
            }
        }
    }
    if h.crc { b.read(16)?; }
    Ok(())
}

#[derive(Default)]
struct State {
    banks: Vec<Bank>,
    lfe: Lfe,
}

fn pair(blocks: &mut [[[f64;32];8]], first: usize) {
    for i in 0..8 {
        for k in 0..32 {
            let a = blocks[first][i][k];
            let b = blocks[first+1][i][k];
            blocks[first][i][k] = a+b;
            blocks[first+1][i][k] = a-b;
        }
    }
}

impl State {
    fn subframe(&mut self,b: &mut Bits,h: &Header,ch: &mut [Channel],out: &mut Vec<i32>) -> R<usize> {
        let groups = b.read(2)?+1;
        if b.read(3)? != 0 { return Err(bad("DTS partial group in normal frame")); }
        side(b,ch,h,groups)?;
        let mut bass = Vec::new();
        if h.lfe != 0 {
            for _ in 0..2*h.lfe*groups { bass.push(b.read(8)? as i8); }
            let scale = scale::LONG.get(b.read(8)?).ok_or_else(|| bad("DTS invalid LFE scale"))?;
            let step = f64::from(*scale)*0.035;
            let mut samples = Vec::new();
            for x in bass { samples.extend(self.lfe.push(f64::from(x)*step,h.lfe)); }
            if samples.len() != groups*256 { return Err(bad("DTS LFE interpolation count")); }
            self.groups(b,h,ch,out,groups,&samples)?;
        } else {
            self.groups(b,h,ch,out,groups,&[])?;
        }
        Ok(groups*8)
    }

    fn groups(&mut self,b: &mut Bits,h: &Header,ch: &[Channel],out: &mut Vec<i32>,groups: usize,bass: &[f64]) -> R<()> {
        let order = h.speakers();
        let mut blocks = vec![[[0.0;32];8];ch.len()];
        let mut pcm = vec![[0.0;32];order.len()];
        for group in 0..groups {
            for (c,rows) in ch.iter().zip(&mut blocks) {
                rows.fill([0.0;32]);
                for band in 0..c.bands {
                    let a = c.bits[band];
                    if a == 0 { continue; }
                    let scale = c.levels[band][usize::from(c.split[band]!=0 && group>=c.split[band])];
                    let values = codes::audio(b,a,c.select[a])?;
                    for (row,v) in rows.iter_mut().zip(values) { row[band] = f64::from(v)*scale; }
                }
            }
            if (h.sync || group+1 == groups) && b.read(16)? != 65535 {
                return Err(bad("DTS missing DSYNC at end of group"));
            }
            if h.front { pair(&mut blocks,usize::from(matches!(h.mode,5|7|9))); }
            if h.rear { pair(&mut blocks,ch.len()-2); }
            for row in 0..8 {
                for (c,bank) in self.banks.iter_mut().enumerate() {
                    pcm[c] = bank.push(&blocks[c][row],h.perfect);
                }
                if !bass.is_empty() {
                    let start = group*256+row*32;
                    pcm[ch.len()].copy_from_slice(&bass[start..start+32]);
                }
                for i in 0..32 {
                    for &c in &order {
                        out.push((pcm[c][i]*h.gain).round().clamp(-8388608.0,8388607.0) as i32);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Decode consecutive big-endian core frames with continuous filter history.
pub fn decode(mut data: &[u8]) -> R<Audio> {
    let mut result = Audio { sample_rate:0,channels:0,samples:Vec::new() };
    let mut state = State::default();
    let mut layout = None;
    while !data.is_empty() {
        if data.len() < 10 { return Err(bad("DTS incomplete frame header")); }
        if data[..4] != [127,254,128,1] {
            return Err(match &data[..4] {
                [254,127,1,128] | [31,255,232,0] | [255,31,0,232] => limit("DTS packed or little-endian transport"),
                [100,88,32,37] => limit("DTS extension substream"),
                _ => bad("DTS core sync word not found"),
            });
        }
        let size = 1 + (((usize::from(data[5])&3)<<12) | (usize::from(data[6])<<4) | usize::from(data[7]>>4));
        if size < 96 || size > data.len() { return Err(bad("DTS invalid or truncated frame size")); }
        let mut b = Bits::new(&data[..size]);
        let h = Header::parse(&mut b)?;
        let config = (h.mode,h.lfe,h.rate);
        if layout.is_some_and(|v| v != config) { return Err(limit("DTS channel layout or rate changed")); }
        layout = Some(config);
        let count = b.read(4)?+1;
        let mut ch = channels(&mut b,&h)?;
        result.sample_rate = h.rate;
        result.channels = h.speakers().len();
        state.banks.resize_with(ch.len(),Bank::default);
        if result.samples.len()+h.blocks*32*result.channels > 1<<26 {
            return Err(limit("DTS output exceeds 64 Mi samples"));
        }
        let mut total = 0;
        for _ in 0..count {
            total += state.subframe(&mut b,&h,&mut ch,&mut result.samples)?;
            if total > h.blocks { return Err(bad("DTS excessive groups in core frame")); }
        }
        if total != h.blocks { return Err(bad("DTS subframe lengths disagree with NBLKS")); }
        if h.timestamp { b.read(32)?; }
        data = &data[size..];
    }
    if layout.is_none() { return Err(bad("DTS empty core stream")); }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_cross_bytes_and_stop_at_frame_end() {
        let mut b = Bits::new(&[0xbc,0x02,0xa3,0xff,0xff]);
        assert_eq!(b.read(5).unwrap(),23);
        assert_eq!(b.read(12).unwrap(),2053);
        assert_eq!(b.read(23).unwrap(),0x23ffff);
        assert!(b.flag().is_err());
    }

    #[test]
    fn transmission_rate_codes() {
        // Big-endian 512-sample stereo header at 48 kHz.
        for code in 0u8..32 {
            let bytes = [0x7f,0xfe,0x80,1,0xfc,0x3c,0x3f,0xf0,
                         0xb4 | (code>>3), code<<5, 1,0x38,0];
            let parsed = Header::parse(&mut Bits::new(&bytes));
            if matches!(code,25..=28|30) {
                assert!(parsed.is_err(),"RATE {code}");
            } else {
                let h = parsed.unwrap();
                assert_eq!((h.blocks,h.mode,h.rate,h.lossless),(16,2,48000,code==31));
            }
        }
    }

    #[test]
    fn sync_and_truncation() {
        for data in [&[][..],&[0;20],&[127,254,128,1,255,255,255,255,0,0]] {
            assert_eq!(decode(data).unwrap_err().code,"invalid_bitstream");
        }
        assert_eq!(decode(&[254,127,1,128,0,0,0,0,0,0]).unwrap_err().code,"unsupported_profile");
    }

    #[test]
    fn front_sum_and_difference() {
        let mut b = [[[4.0;32];8],[[9.0;32];8],[[5.0;32];8]];
        pair(&mut b,1);
        assert_eq!(b[0][0][0],4.0);
        assert_eq!(b[1][7][31],14.0);
        assert_eq!(b[2][7][31],4.0);
    }

    #[test]
    fn check_scale_and_step_tables() {
        assert_eq!(scale::SHORT[62],8317638);
        assert_eq!(scale::LONG[124],8317638);
        for i in 0..63 { assert_eq!(scale::SHORT[i],scale::LONG[2*i]); }
        assert_eq!(scale::LOSSLESS[26],1);
        assert_eq!(scale::LOSSY[26],21);
    }
}
