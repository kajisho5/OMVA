//! CD-ROM XA at the coded sample rate. No drive-specific interpolation.
use super::{R,bad,signed};

#[derive(Default,Clone,Copy)]
pub(super) struct History(i32,i32);
impl History {
    fn predict(self,filter:usize) -> i32 {
        let (a,b) = [(0,0),(60,0),(115,-52),(98,-55)][filter];
        (a*self.0+b*self.1+32)>>6
    }
    fn put(&mut self,v:i32) -> i16 {
        self.1 = self.0;
        self.0 = v.clamp(-32768,32767);
        self.0 as i16
    }
}

pub(super) fn decode(history:&mut [History;2],n:usize,bits:u8,b:&[u8],out:&mut [i16]) -> R<()> {
    if b[..4]!=b[4..8] || b[8..12]!=b[12..16] { return Err(bad("XA group header copies disagree")); }
    let units = 32/bits as usize;
    if b[4..4+units].iter().any(|&h| h>=64) { return Err(bad("reserved XA filter bits")); }
    for k in 0..units {
        let h = b[4+k];
        let filter = (h>>4) as usize;
        let shift = match h&15 { 13..=15=>9,s=>s };
        let state = &mut history[k%n];
        for j in 0..28 {
            let word = &b[16+4*j..];
            let v = if bits==4 { signed(word[k/2]>>(4*(k%2)))<<12 } else { i32::from(word[k] as i8)<<8 };
            let p = state.predict(filter);
            out[(k/n*28+j)*n+k%n] = state.put(p+(v>>shift));
        }
    }
    Ok(())
}

pub(super) fn encode(history:&mut [History;2],n:usize,bits:u8,choice:Option<[u8;2]>,pcm:&[i16],out:&mut [u8]) {
    let units = 32/bits as usize;
    let range = 1<<(bits-1);
    for k in 0..units {
        let ch = k%n;
        let mut best = u64::MAX;
        let mut next = history[ch];
        let mut codes = [0;28];
        for filter in 0..4 {
            if choice.is_some_and(|c| c[ch] as usize!=filter) { continue; }
            for shift in (0..=16-bits).rev() {
                let step = 1<<(16-bits-shift);
                let mut state = history[ch];
                let mut trial = [0;28];
                let mut error = 0;
                for (j,code) in trial.iter_mut().enumerate() {
                    let target = pcm[(k/n*28+j)*n+ch];
                    let p = state.predict(filter);
                    let v = (i32::from(target)-p+step/2).div_euclid(step).clamp(-range,range-1);
                    *code = v as u8;
                    let y = state.put(p+v*step);
                    error+=u64::from(y.abs_diff(target)).pow(2);
                    if error>=best { break; }
                }
                if error<best {
                    best = error;
                    out[4+k] = (filter as u8)<<4|shift;
                    next = state;
                    codes = trial;
                }
                if best==0 { break; }
            }
            if best==0 { break; }
        }
        history[ch] = next;
        for (j,code) in codes.into_iter().enumerate() {
            if bits==4 { out[16+j*4+k/2] |= (code&15)<<(4*(k%2)); }
            else { out[16+j*4+k] = code; }
        }
    }
    out.copy_within(4..8,0);
    if bits==8 { out.copy_within(4..8,8); }
    out.copy_within(8..12,12);
}

use super::{no,Adpcm,Codec};
use std::collections::BTreeMap;

const SYNC:[u8;12] = [0,255,255,255,255,255,255,255,255,255,255,0];

fn edc(data:&[u8]) -> u32 {
    let mut acc = 0u32;
    for &x in data {
        acc^=u32::from(x);
        for _ in 0..8 { acc = (acc>>1)^(0xd8018001&0u32.wrapping_sub(acc&1)); }
    }
    acc
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct XaTrack {
    pub file:u8,pub channel:u8,pub channels:usize,pub bits:u8,pub rate:u32,pub emphasis:bool,
}

impl XaTrack {
    fn read(h:&[u8]) -> R<Self> {
        let code = h[3];
        if code&0xaa!=0 { return Err(bad("reserved XA coding information")); }
        Ok(Self { file:h[0],channel:h[1],channels:1+(code&1) as usize,
            rate:if code&4==0 { 37800 } else { 18900 },bits:if code&16==0 { 4 } else { 8 },emphasis:code&64!=0 })
    }

    /// Write consecutive mode 2 form 2 sectors. Incomplete final sectors
    /// are filled with silence. XA has no sample-accurate trim field.
    pub fn write(self,pcm:&[i16],filters:Option<[u8;2]>,riff:bool) -> R<Vec<u8>> {
        if !matches!(self.rate,18900|37800) { return Err(bad("invalid XA sample rate")); }
        let mut codec = Adpcm::new(Codec::Xa,self.channels)?.with_bits(self.bits)?;
        codec.predictors(filters)?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(self.channels) || pcm.len()>1<<26 {
            return Err(bad("invalid or oversized XA input"));
        }
        let coding = (self.channels-1) as u8|(u8::from(self.rate==18900)<<2)|(u8::from(self.bits==8)<<4)|(u8::from(self.emphasis)<<6);
        let samples = 896/self.bits as usize;
        let sectors = pcm.len().div_ceil(samples*18);
        let mut bytes = Vec::new();
        if riff {
            bytes.extend(b"RIFF");
            bytes.extend((36+sectors as u32*2352).to_le_bytes());
            bytes.extend(b"CDXAfmt \x10\0\0\0");
            bytes.extend([0;16]);
            bytes.extend(b"data");
            bytes.extend((sectors as u32*2352).to_le_bytes());
        }
        let bcd = |n:usize| ((n/10)*16+n%10) as u8;
        for (s,source) in pcm.chunks(samples*18).enumerate() {
            let address = s+150;
            let mut sector = [0;2352];
            sector[..12].copy_from_slice(&SYNC);
            sector[12..16].copy_from_slice(&[bcd(address/4500),bcd(address/75%60),bcd(address%75),2]);
            let flags = 0x64|if s+1==sectors { 0x81 } else { 0 };
            sector[16..20].copy_from_slice(&[self.file,self.channel,flags,coding]);
            sector.copy_within(16..20,20);
            for (j,unit) in sector[24..2328].chunks_exact_mut(128).enumerate() {
                let mut input = [0;224];
                if let Some(p) = source.get(j*samples..) {
                    let n = p.len().min(samples);
                    input[..n].copy_from_slice(&p[..n]);
                }
                unit.copy_from_slice(&codec.encode(&input[..samples])?);
            }
            let checksum = edc(&sector[16..2348]);
            sector[2348..].copy_from_slice(&checksum.to_le_bytes());
            bytes.extend(sector);
        }
        Ok(bytes)
    }
}

/// A sequence of CD-ROM XA sectors, optionally wrapped in RIFF CDXA.
/// Identify audio streams by the pair of file and channel numbers.
pub struct XaDisc<'a> { bytes:&'a [u8],tracks:Vec<XaTrack> }

impl<'a> XaDisc<'a> {
    pub fn read(mut bytes:&'a [u8]) -> R<Self> {
        if bytes.starts_with(b"RIFF") {
            let le = |p:&[u8]| u32::from_le_bytes(p[..4].try_into().unwrap()) as usize;
            if bytes.len()<44 || le(&bytes[4..])!=bytes.len()-8 || &bytes[8..16]!=b"CDXAfmt " ||
                le(&bytes[16..])!=16 || &bytes[36..40]!=b"data" || le(&bytes[40..])!=bytes.len()-44 {
                return Err(bad("invalid RIFF CDXA header"));
            }
            bytes = &bytes[44..];
        }
        if !bytes.len().is_multiple_of(2352) { return Err(bad("incomplete XA sector")); }
        let mut streams = BTreeMap::new();
        for s in bytes.chunks_exact(2352) {
            if s[..12]!=SYNC { return Err(bad("bad sector sync")); }
            if s[15]!=2 { continue; }
            if s[16..20]!=s[20..24] { return Err(bad("XA subheader copies disagree")); }
            if s[18]&14!=4 { continue; }
            if s[18]&32==0 { return Err(bad("XA audio needs form 2")); }
            if s[2348..]!=[0;4] && s[2348..]!=edc(&s[16..2348]).to_le_bytes() {
                return Err(bad("XA sector EDC mismatch"));
            }
            let t = XaTrack::read(&s[16..20])?;
            if streams.insert((t.file,t.channel),t).is_some_and(|v| v!=t) {
                return Err(no("XA channel changes format"));
            }
        }
        if streams.is_empty() { return Err(bad("no XA audio sector")); }
        Ok(Self { bytes,tracks:streams.into_values().collect() })
    }

    pub fn tracks(&self) -> &[XaTrack] { &self.tracks }

    /// Decode the selected channel at its native sampling rate. Emphasis
    /// is reported in the track description and left to the playback stage.
    pub fn decode(&self,index:usize) -> R<Vec<i16>> {
        let t = self.tracks.get(index).ok_or_else(|| bad("XA track index"))?;
        let mut codec = Adpcm::new(Codec::Xa,t.channels)?.with_bits(t.bits)?;
        let mut pcm = Vec::new();
        for s in self.bytes.chunks_exact(2352) {
            if s[15]!=2 || s[18]&14!=4 || s[16]!=t.file || s[17]!=t.channel { continue; }
            if pcm.len()+18*896/t.bits as usize>1<<26 { return Err(no("decoded XA channel exceeds 128 MiB")); }
            for group in s[24..2328].chunks_exact(128) { pcm.extend(codec.decode(group)?); }
        }
        Ok(pcm)
    }
}
