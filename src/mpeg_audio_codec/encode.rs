//! Layer II encoder. ISO/IEC 11172-3 §§2.4.1.6, 2.4.3.3 and Annex C.1.5.2,
//! ETSI EN 300 401 V1.4.1 §7 (including the low sample rate syntax).
use super::{bank::Analysis, checksum, invalid, layout, scale, unsupported, R};
use crate::{math, mpeg_audio::Header};

type Layout = &'static [&'static [u32]];

/// Channel coding for two-channel Layer II streams (§2.4.2.3).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum StereoMode {
    /// A stereo programme with separate samples for both channels.
    Stereo,
    /// Two independent programmes in the same stream.
    Dual,
    /// Share the sum signal starting at subband 4, 8, 12 or 16.
    /// Higher bands retain separate gains but lose phase differences.
    Joint(u8),
}

/// One analysis history per input channel. Each call consumes exactly
/// 1152 interleaved sample frames. No look-ahead or implicit end padding.
pub struct Encoder {
    banks: [Analysis;2],
    layout: Layout,
    channels: usize,
    header: [u8;4],
    bound: usize,
    rate: u32,
    numerator: u32,
    fraction: u32,
    scales: [f64;63],
    hearing: Vec<(f64,f64)>,
}

impl Encoder {
    /// Select constant bit rate, mono or independent stereo.
    pub fn new(rate: u32, channels: u8, kbps: u32) -> R<Self> {
        let layout=layout(rate,channels,kbps)?;
        let id=if rate>=32000 {0xfd} else {0xf5};
        let mode=if channels==1 {0xc0} else {0};
        // Invert the common header reader so probing and encoding use
        // the same rate indices. Protection defaults to off.
        let header=(1..=14).flat_map(|i| (0..3).map(move |j| [0xff,id,(i<<4)|(j<<2),mode]))
            .find(|b| Header::read(b).is_some_and(|h| h.sample_rate==rate && h.bit_rate/1000==kbps))
            .ok_or_else(|| unsupported("unsupported_format","no Layer II header for this rate and bit rate"))?;
        let hearing=(0..layout.len()).map(|i| {
            let hz=(i as f64+0.5)*f64::from(rate)/64.0;
            let (bark,quiet)=sensitivity(hz);
            let offset=if kbps>=96 {12.0} else {0.0};
            (bark,power(quiet-offset-96.0))
        }).collect();
        Ok(Self {
            banks: Default::default(), layout, channels:usize::from(channels), header, rate,
            bound:layout.len(),
            numerator:144000*kbps, fraction:0, scales:std::array::from_fn(scale), hearing,
        })
    }

    /// Include the optional CRC over header fields, allocations and SCFSI.
    pub fn with_crc(mut self, enabled: bool) -> Self {
        self.header[1]=(self.header[1]&!1)|u8::from(!enabled);
        self
    }

    /// Select two-channel coding. An intensity bound must leave at
    /// least one transmitted band above the independent bands.
    pub fn with_mode(mut self, mode: StereoMode) -> R<Self> {
        if self.channels!=2 {
            return Err(invalid("stereo, dual and intensity modes need two input channels"));
        }
        (self.header[3],self.bound)=match mode {
            StereoMode::Stereo => (0,self.layout.len()),
            StereoMode::Dual => (0x80,self.layout.len()),
            StereoMode::Joint(b @ (4|8|12|16)) if usize::from(b)<self.layout.len() =>
                (0x40|((b/4-1)<<4),usize::from(b)),
            StereoMode::Joint(b) => return Err(invalid(&format!(
                "intensity bound {b} must be 4, 8, 12 or 16 below the subband limit {}",self.layout.len()))),
        };
        Ok(self)
    }

    pub fn encode(&mut self, pcm: &[i16]) -> R<Vec<u8>> {
        let channels=self.channels;
        if pcm.len()!=1152*channels {
            return Err(invalid("Layer II encoding needs 1152 interleaved PCM samples per channel"));
        }
        // Carry fractional bytes so the cumulative length is always
        // the floor of the ideal length (§2.4.2.3).
        let total=self.numerator+self.fraction;
        let bytes=(total/self.rate) as usize;
        let mut header=self.header;
        if total/self.rate!=self.numerator/self.rate { header[2]|=2; }
        let crc=header[1]&1==0;
        let start=if crc {6} else {4};
        let fixed=start*8+self.layout.iter().enumerate().map(|(band,row)| {
            let count=if band<self.bound {channels} else {1};
            count*row.len().ilog2() as usize
        }).sum::<usize>();
        let budget=(bytes*8).checked_sub(fixed)
            .ok_or_else(|| invalid("Layer II frame too short for its allocation table"))?;

        // Band first, channel second, exactly the order in the stream.
        let mut blocks=vec![[0.0;36];self.layout.len()*channels];
        for (t,chunk) in pcm.chunks_exact(32*channels).enumerate() {
            for c in 0..channels {
                let input=std::array::from_fn(|i| chunk[i*channels+c]);
                let samples=self.banks[c].push(&input);
                for (band,block) in blocks.chunks_exact_mut(channels).enumerate() {
                    block[c][t]=samples[band];
                }
            }
        }
        let weights=masking(&blocks,channels,&self.hearing);
        let mut units=Vec::with_capacity(blocks.len());
        for (band,&row) in self.layout.iter().enumerate() {
            let i=band*channels;
            if band<self.bound {
                for j in i..i+channels {
                    units.push(Unit { row, samples:blocks[j], weight:weights[j], pair:None });
                }
            } else {
                let pair=[i,i+1].map(|j| (patterns(&blocks[j],&self.scales),weights[j]));
                // Annex G.1 and ETSI EN 300 401 C.6. Normalize the sum
                // separately, but transmit the two original envelopes.
                let samples=std::array::from_fn(|t| (blocks[i][t]+blocks[i+1][t])*0.5);
                units.push(Unit { row, samples, weight:1.0, pair:Some(pair) });
            }
        }
        let choices: Vec<_>=units.iter().map(|unit| candidates(unit,&self.scales)).collect();
        let selected=allocate(&choices,&units,budget);

        let mut out=Writer { data:vec![0;bytes],bit:start*8 };
        out.data[..4].copy_from_slice(&header);
        for (q,unit) in selected.iter().zip(&units) {
            out.put(q.index as u32,unit.row.len().ilog2())?;
        }
        for (q,unit) in selected.iter().zip(&units) {
            if q.index==0 { continue; }
            for _ in 0..unit.channels() { out.put(q.scfsi,2)?; }
        }
        if crc {
            let word=checksum(&header,&out.data[start..],out.bit-start*8);
            out.data[4..6].copy_from_slice(&word.to_be_bytes());
        }
        for (q,unit) in selected.iter().zip(&units) {
            if q.index==0 { continue; }
            for ch in 0..unit.channels() {
                let factors=match &unit.pair {
                    Some(pair) => pair[ch].0[q.scfsi as usize],
                    None => q.scales,
                };
                out.put(factors[0] as u32,6)?;
                if q.scfsi==0 { out.put(factors[1] as u32,6)?; }
                if q.scfsi!=2 { out.put(factors[2] as u32,6)?; }
            }
        }
        for t in (0..36).step_by(3) {
            for (q,unit) in selected.iter().zip(&units) {
                if q.index==0 { continue; }
                let n=unit.row[q.index];
                let s=self.scales[q.scales[t/12]];
                let values=[0,1,2].map(|j| quantize(unit.samples[t+j],s,n));
                out.triplet(values,n)?;
            }
        }
        // Any unused bits already contain zero ancillary data.
        self.fraction=total%self.rate;
        Ok(out.data)
    }
}

// Linear interpolation between selected entries of Table D.1f, in Hz,
// Bark and dB SPL. Evaluate them at the actual subband centre frequency.
fn sensitivity(hz: f64) -> (f64,f64) {
    const POINTS: [(f64,f64,f64);17]=[
        (93.75,0.925,24.17), (187.5,1.842,13.87), (375.0,3.618,7.94),
        (750.0,6.770,4.45), (1125.0,9.275,2.93), (1500.0,11.199,1.71),
        (2250.0,13.855,-1.43), (3281.25,16.124,-4.98), (4125.0,17.434,-2.86),
        (5250.0,18.823,1.06), (6000.0,19.606,2.08), (7500.0,20.912,3.89),
        (9000.0,21.906,7.19), (12000.0,23.195,21.23), (15000.0,23.923,51.04),
        (16125.0,24.114,68.0), (20250.0,24.597,68.0),
    ];
    let (mut x,mut z,mut q)=POINTS[0];
    for &(x1,z1,q1) in &POINTS[1..] {
        if hz<=x1 {
            let t=(hz-x)/(x1-x);
            return (z+t*(z1-z),q+t*(q1-q));
        }
        (x,z,q)=(x1,z1,q1);
    }
    (z,q)
}

fn power(db: f64) -> f64 { math::from_decibels(db*0.5) }

/// A subband approximation to Annex D.1 steps 6–8. A peak in the band
/// energies is treated as a tonal masker. Spread its power asymmetrically
/// on the critical band scale. Take the fourth root of the inverse mask
/// to keep a preference for low absolute error in the strongest bands.
fn masking(blocks: &[[f64;36]], channels: usize, hearing: &[(f64,f64)]) -> Vec<f64> {
    let energies: Vec<_>=blocks.iter().map(|x| x.iter().map(|&v| v*v).sum::<f64>()/18.0).collect();
    let mut thresholds: Vec<_>=(0..blocks.len()).map(|i| hearing[i/channels].1).collect();
    for (i,&energy) in energies.iter().enumerate() {
        let (z,quiet)=hearing[i/channels];
        if energy<=quiet { continue; }
        let lower=if i<channels {0.0} else {energies[i-channels]};
        let upper=energies.get(i+channels).copied().unwrap_or(0.0);
        let tonal=energy>5.0*lower.max(upper);
        let attenuation=1.525+if tonal {0.275*z+4.5} else {0.175*z+0.5};
        let level=96.0+10.0*math::log10(energy);
        for (j,&(target,_)) in hearing.iter().enumerate() {
            let dz=target-z;
            if !(-3.0..8.0).contains(&dz) { continue; }
            let spread=if dz< -1.0 {17.0*(dz+1.0)-(0.4*level+6.0)}
                else if dz<0.0 {(0.4*level+6.0)*dz}
                else if dz<1.0 {-17.0*dz}
                else {-17.0-(dz-1.0)*(17.0-0.15*level)};
            thresholds[j*channels+i%channels]+=energy*power(spread-attenuation);
        }
    }
    for t in &mut thresholds { *t=math::from_decibels(-5.0*math::log10(*t)); }
    thresholds
}

// With the sign bit inverted, Table C.6 gives uniformly spaced codes
// 0 through n-1. The centre code represents exactly zero.
fn quantize(value: f64, scale: f64, n: u32) -> u32 {
    (((1.0+value/scale)*(0.5*f64::from(n))) as u32).min(n-1)
}

fn group_width(n: u32) -> Option<u32> {
    match n { 3=>Some(5), 5=>Some(7), 9=>Some(10), _=>None }
}

#[derive(Clone,Copy,Default)]
struct Choice {
    index: usize,
    scfsi: u32,
    scales: [usize;3],
    bits: usize,
    error: f64,
}

type Patterns = [[usize;3];4];

fn patterns(x: &[f64;36], scales: &[f64;63]) -> Patterns {
    let [a,b,c]=[0,12,24].map(|i| {
        let peak=x[i..i+12].iter().fold(0.0f64,|peak,v| peak.max(v.abs()));
        scales.partition_point(|&s| s>peak).saturating_sub(1)
    });
    [[a,b,c],[a.min(b),a.min(b),c],[a.min(b).min(c);3],[a,b.min(c),b.min(c)]]
}

// A single allocation and sequence of codes. Intensity pairs have two
// output envelopes, with one shared choice of scale-sharing pattern.
struct Unit {
    row: &'static [u32],
    samples: [f64;36],
    weight: f64,
    pair: Option<[(Patterns,f64);2]>,
}

impl Unit {
    fn channels(&self) -> usize { if self.pair.is_some() {2} else {1} }

    // In a shared subband use the channel with greater weighted distortion
    // to set the precision (G.1). The reference waveform is the normalized
    // sum with the original per-channel gains before any scale sharing.
    fn error(&self, p: &Patterns, scales: &[f64;63], scfsi: usize, n: u32) -> f64 {
        let mut error=[0.0;2];
        for (g,part) in self.samples.chunks_exact(12).enumerate() {
            let s=scales[p[scfsi][g]];
            let step=2.0*s/f64::from(n);
            if let Some(pair)=&self.pair {
                for (ch,(gains,_)) in pair.iter().enumerate() {
                    let target=scales[gains[0][g]]/scales[p[0][g]];
                    let actual=scales[gains[scfsi][g]]*2.0/f64::from(n);
                    for &v in part {
                        let level=f64::from(quantize(v,s,n))-f64::from(n/2);
                        let difference=v*target-level*actual;
                        error[ch]+=difference*difference;
                    }
                }
            } else {
                for &v in part {
                    let code=quantize(v,s,n);
                    let difference=v-(f64::from(code)-f64::from(n/2))*step;
                    error[0]+=difference*difference;
                }
            }
        }
        match &self.pair {
            Some(pair) => (error[0]*pair[0].1).max(error[1]*pair[1].1),
            None => error[0],
        }
    }
}

/// Compare all four legal scale-sharing patterns, measuring error on
/// the actual samples rather than assuming a uniform signal distribution.
fn candidates(unit: &Unit, scales: &[f64;63]) -> Vec<Choice> {
    let patterns=patterns(&unit.samples,scales);
    // One level always reconstructs zero, i.e. no allocation.
    let uncoded=unit.error(&patterns,scales,0,1);
    let mut choices=vec![Choice { error:uncoded,..Choice::default() }];
    if uncoded==0.0 { return choices; }
    for (index,&n) in unit.row.iter().enumerate().skip(1) {
        let bits=12*group_width(n).unwrap_or_else(|| 3*(n.ilog2()+1)) as usize;
        for scfsi in [2,1,3,0] {
            let error=unit.error(&patterns,scales,scfsi,n);
            choices.push(Choice { index,scfsi:scfsi as u32,scales:patterns[scfsi],
                bits:bits+unit.channels()*[20,14,8,14][scfsi],error });
        }
    }
    // Discard choices that cost more without reducing error.
    choices.sort_by(|a,b| a.bits.cmp(&b.bits).then_with(|| a.error.total_cmp(&b.error)));
    let mut best=f64::INFINITY;
    choices.retain(|q| {
        if q.error>=best { return false; }
        best=q.error;
        true
    });
    choices
}

/// Spend the next bits where the measured fall in weighted distortion
/// per bit is largest. Consider jumps over inefficient grouped classes.
/// All increases pay the actual SCFSI and scalefactor costs.
fn allocate(options: &[Vec<Choice>], units: &[Unit], mut budget: usize) -> Vec<Choice> {
    let mut chosen: Vec<_>=options.iter().map(|q| q[0]).collect();
    loop {
        let mut gain=0.0;
        let mut best=None;
        for (i,choices) in options.iter().enumerate() {
            let old=chosen[i];
            for &next in choices {
                if next.bits<=old.bits { continue; }
                let bits=next.bits-old.bits;
                if bits>budget { break; }
                let improvement=(old.error-next.error)*units[i].weight/bits as f64;
                if improvement>gain {
                    gain=improvement;
                    best=Some((i,next));
                }
            }
        }
        let Some((i,next))=best else { break; };
        budget-=next.bits-chosen[i].bits;
        chosen[i]=next;
    }
    chosen
}

struct Writer {
    data: Vec<u8>,
    bit: usize,
}

impl Writer {
    fn put(&mut self, value: u32, width: u32) -> R<()> {
        if self.bit+width as usize>self.data.len()*8 || value>=(1<<width) {
            return Err(invalid("Layer II value exceeds its bit allocation"));
        }
        for k in (0..width).rev() {
            self.data[self.bit/8]|=((value>>k&1) as u8)<<(7-self.bit%8);
            self.bit+=1;
        }
        Ok(())
    }

    fn triplet(&mut self, [x,y,z]: [u32;3], n: u32) -> R<()> {
        if let Some(width)=group_width(n) {
            self.put(x+n*(y+n*z),width)
        } else {
            for code in [x,y,z] { self.put(code,n.ilog2()+1)?; }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Decoder;

    #[test]
    fn codes_and_grouping() {
        for n in [3,5,7,9,15,31,65535] {
            for code in 0..n {
                let v=(f64::from(2*code+1)-f64::from(n))/f64::from(n);
                assert_eq!(quantize(v,1.0,n),code);
            }
            assert_eq!(quantize(1.0,1.0,n),n-1);
            assert_eq!(quantize(-1.0,1.0,n),0);
        }
        // Three groups of 5, 7 and 10 bits, first digit least significant.
        let mut w=Writer { data:vec![0;3],bit:0 };
        w.triplet([1,2,0],3).unwrap();
        w.triplet([4,0,3],5).unwrap();
        w.triplet([8,2,1],9).unwrap();
        assert_eq!(w.bit,22);
        assert_eq!(w.data,[0b00111100,0b11110001,0b10101100]);
    }

    #[test]
    fn padding_has_no_drift() {
        for (rate,channels,kbps) in [(44100,2,128),(22050,1,64)] {
            let mut encoder=Encoder::new(rate,channels,kbps).unwrap();
            let mut length=0;
            for count in 1..=49 {
                let frame=encoder.encode(&vec![0;1152*usize::from(channels)]).unwrap();
                let h=Header::read(&frame).unwrap();
                assert_eq!((h.layer,h.sample_rate,h.channels,h.bit_rate),(2,rate,channels,kbps*1000));
                assert_eq!(h.length as usize,frame.len());
                length+=h.length;
                assert_eq!(length,count*144000*kbps/rate);
                assert!(frame[4..].iter().all(|&b| b==0));
            }
        }
    }

    #[test]
    fn interleaved_tones_and_crc() {
        let mut encoder=Encoder::new(48000,2,192).unwrap().with_crc(true);
        let mut decoder=Decoder::default();
        let mut signal=Vec::new();
        let mut decoded=Vec::new();
        for i in 0..6*1152 {
            for hz in [997.0,1302.0] {
                signal.push((12000.0*math::sin_pi(hz*f64::from(i)/24000.0)).round() as i16);
            }
        }
        for pcm in signal.chunks_exact(2304) {
            let mut frame=encoder.encode(pcm).unwrap();
            assert_eq!(frame[1]&1,0);
            decoded.extend(decoder.decode(&frame).unwrap());
            frame[4]^=1;
            assert!(decoder.decode(&frame).is_err());
        }
        // The two banks together delay the signal by 481 sample frames.
        // Require 40 dB over both channels, including the initial attack.
        let mut energy=0i64;
        let mut error=0i64;
        for (x,y) in signal.iter().zip(&decoded[2*481..]) {
            let x=i64::from(*x);
            let d=x-i64::from(*y);
            energy+=x*x;
            error+=d*d;
        }
        assert!(error*10000<energy,"signal {energy}, error {error}");
    }

    #[test]
    fn intensity_keeps_distinct_envelopes() {
        // 14.091 kHz falls above all four intensity bounds at 48 kHz.
        // A factor of two is exactly three steps in Table B.1.
        let mut signal=Vec::new();
        for i in 0..4*1152 {
            let v=(6000.0*math::sin_pi(14091.0*f64::from(i)/24000.0)).round() as i16;
            signal.extend([2*v,v]);
        }
        for (bound,flags) in [(4,0x40),(8,0x50),(12,0x60),(16,0x70)] {
            let mut enc=Encoder::new(48000,2,192).unwrap().with_crc(true)
                .with_mode(StereoMode::Joint(bound)).unwrap();
            let mut dec=Decoder::default();
            let mut decoded=Vec::new();
            for pcm in signal.chunks_exact(2304) {
                let frame=enc.encode(pcm).unwrap();
                assert_eq!(frame[3],flags);
                decoded.extend(dec.decode(&frame).unwrap());
            }
            let mut power=0i64;
            let mut residual=0i64;
            let mut imbalance=0i64;
            for (input,output) in signal.chunks_exact(2).zip(decoded[962..].chunks_exact(2)) {
                let x=i64::from(input[0]);
                let l=i64::from(output[0]);
                let r=i64::from(output[1]);
                power+=x*x;
                residual+=(l-x)*(l-x);
                imbalance+=(l-2*r)*(l-2*r);
            }
            assert!(residual*100<power,"bound {bound} lost the tone");
            assert!(imbalance*1000<power,"bound {bound} lost the channel balance");
        }
    }

    #[test]
    fn channel_modes() {
        let mono=|| Encoder::new(44100,1,64).unwrap();
        let stereo=|| Encoder::new(44100,2,64).unwrap();
        for mode in [StereoMode::Stereo,StereoMode::Dual,StereoMode::Joint(4)] {
            assert!(mono().with_mode(mode).is_err());
            assert!(stereo().with_mode(mode).is_ok());
        }
        for bound in [0,1,3,5,8,12,16,20,255] {
            assert!(stereo().with_mode(StereoMode::Joint(bound)).is_err());
        }
        // Dual carries two separate programmes with the same coding
        // syntax as ordinary stereo. Only the mode flag changes here.
        let mut dual=stereo().with_mode(StereoMode::Dual).unwrap();
        let pcm=std::array::from_fn::<_,2304,_>(|i| if i%2==0 {1234} else {-456});
        let mut expected=stereo().encode(&pcm).unwrap();
        expected[3]=0x80;
        assert_eq!(dual.encode(&pcm).unwrap(),expected);
    }

    #[test]
    fn invalid_input_does_not_consume_pcm_or_padding() {
        assert!(Encoder::new(44100,1,384).is_err());
        assert!(Encoder::new(48000,2,32).is_err());
        assert!(Encoder::new(0,0,u32::MAX).is_err());
        let mut a=Encoder::new(44100,1,96).unwrap();
        let mut b=Encoder::new(44100,1,96).unwrap();
        assert!(a.encode(&[1;1151]).is_err());
        assert!(a.encode(&[1;1153]).is_err());
        let pcm=[1234;1152];
        assert_eq!(a.encode(&pcm).unwrap(),b.encode(&pcm).unwrap());
    }
}
