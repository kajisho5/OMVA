use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

const MAX:usize = 1<<25;

/// Interleaved samples. One unit is full scale. Processing allows headroom.
#[derive(Clone,Debug,PartialEq)]
pub struct Audio {
    pub rate:u32,
    pub channels:usize,
    pub samples:Vec<f64>,
}

impl Audio {
    pub fn validate(&self) -> R<()> {
        if !(8000..=192000).contains(&self.rate) || !(1..=8).contains(&self.channels) {
            return Err(limit("expected 8 to 192 kHz and one to eight channels"));
        }
        if self.samples.len()>MAX { return Err(limit("audio block exceeds 32 Mi samples")); }
        if self.samples.is_empty() || !self.samples.len().is_multiple_of(self.channels) {
            return Err(bad("empty or incomplete audio frame"));
        }
        if self.samples.iter().any(|v| !v.is_finite()) { return Err(bad("non-finite audio sample")); }
        Ok(())
    }

    fn frames(&self) -> usize { self.samples.len()/self.channels }

    fn output(&self,samples:Vec<f64>,channels:usize) -> R<Audio> {
        let result = Audio { samples,channels,rate:self.rate };
        result.validate()?;
        Ok(result)
    }
}

#[cfg(test)]
mod storage {
    use super::*;
    #[test]
    fn boundaries() {
        let mut a = Audio { rate:8000,channels:1,samples:vec![0.0;8] };
        for rate in [7999,8000,192000,192001] {
            for channels in 0..=9 {
                a.rate = rate;
                a.channels = channels;
                a.samples = vec![0.0;channels];
                assert_eq!(a.validate().is_ok(),(8000..=192000).contains(&rate) && (1..=8).contains(&channels));
            }
        }
        a.rate = 48000;
        a.channels = 2;
        assert!(a.validate().is_err());
        a.samples = vec![f64::NAN,0.0];
        assert!(a.validate().is_err());
    }
}

use crate::math::{cos_pi,sin_pi};
use std::f64::consts::PI;

// Centre the four-term Blackman-Nuttall window on the requested sample.
// The time support grows in proportion to the decimation factor.
fn kernel(phase:f64,ratio:f64,radius:isize) -> Vec<f64> {
    let cut = 0.94*ratio;
    let mut taps:Vec<_> = (-radius..=radius).map(|i| {
        let x = i as f64-phase;
        let t = x/radius as f64;
        if t.abs()>1.0 { return 0.0; }
        let window = 0.3635819+0.4891775*cos_pi(t)+0.1365995*cos_pi(2.0*t)+0.0106411*cos_pi(3.0*t);
        let sinc = if x==0.0 { cut } else { sin_pi(cut*x)/(PI*x) };
        window*sinc
    }).collect();
    let sum = taps.iter().sum::<f64>();
    for v in &mut taps { *v /= sum; }
    taps
}

/// Output sample zero coincides with input sample zero. The result covers
/// the half-open input duration, with constant extension at either end.
pub fn resample(a:&Audio,rate:u32) -> R<Audio> {
    a.validate()?;
    if !(8000..=192000).contains(&rate) { return Err(limit("target rate outside 8 to 192 kHz")); }
    if a.rate==rate { return Ok(a.clone()); }
    let frames = (a.frames() as u64*u64::from(rate)).div_ceil(u64::from(a.rate));
    if frames>MAX as u64/a.channels as u64 { return Err(limit("resampled block too long")); }
    // Constant extension of a single frame is exact at every phase.
    if a.frames()==1 {
        return Ok(Audio { rate,channels:a.channels,samples:a.samples.repeat(frames as usize) });
    }
    let ratio = (f64::from(rate)/f64::from(a.rate)).min(1.0);
    let radius = (128.0/ratio).ceil() as isize;
    let mut samples = vec![0.0;frames as usize*a.channels];
    // A bounded phase cache also handles nearly coprime high rates.
    let mut cache = std::collections::BTreeMap::new();
    for (n,output) in samples.chunks_exact_mut(a.channels).enumerate() {
        let time = n as u64*u64::from(a.rate);
        let at = (time/u64::from(rate)) as isize;
        let rem = (time%u64::from(rate)) as u32;
        if cache.len()>=512 && !cache.contains_key(&rem) { cache.clear(); }
        let taps = cache.entry(rem).or_insert_with(|| kernel(f64::from(rem)/f64::from(rate),ratio,radius));
        for (i,&w) in taps.iter().enumerate() {
            let j = (at+i as isize-radius).clamp(0,a.frames() as isize-1) as usize*a.channels;
            for (c,v) in output.iter_mut().enumerate() { *v += w*a.samples[j+c]; }
        }
    }
    let mut result = a.output(samples,a.channels)?;
    result.rate = rate;
    Ok(result)
}

fn scale(bits:u8) -> R<f64> {
    if !(2..=32).contains(&bits) { return Err(limit("signed PCM depth must be 2 through 32")); }
    Ok(f64::from(1u32<<(bits-1)))
}

pub fn from_pcm(samples:&[i32],bits:u8,rate:u32,channels:usize) -> R<Audio> {
    let full = scale(bits)?;
    if samples.len()>MAX { return Err(limit("PCM block too long")); }
    if samples.iter().any(|&x| !(-full..full).contains(&f64::from(x))) { return Err(bad("PCM sample exceeds depth")); }
    let a = Audio {rate,channels,samples:samples.iter().map(|&x| f64::from(x)/full).collect()};
    a.validate()?;
    Ok(a)
}

/// Saturating signed quantization. Supply a seed for triangular dither
/// spanning two quantizer steps. Advance the sequence in interleaved order.
pub fn quantize(a:&Audio,bits:u8,seed:Option<u64>) -> R<Vec<i32>> {
    a.validate()?;
    let full = scale(bits)?;
    let mut state = seed.unwrap_or(0);
    let mut uniform = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        f64::from((state>>32) as u32)/4294967296.0
    };
    Ok(a.samples.iter().map(|&v| {
        let noise = if seed.is_some() { uniform()-uniform() } else { 0.0 };
        // Keep one step of headroom below the negative rail before
        // adding noise. Larger excursions saturate for every draw.
        (v.clamp(-1.0-1.0/full,1.0)*full+noise).round().clamp(-full,full-1.0) as i32
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phase_and_dc() {
        let mut a = Audio {rate:8000,channels:2,samples:[0.25,-0.5].repeat(9)};
        let b = resample(&a,192000).unwrap();
        assert_eq!(b.frames(),216);
        for p in b.samples.chunks_exact(2) {
            assert!((p[0]-0.25).abs()<1e-12 && (p[1]+0.5).abs()<1e-12);
        }
        a.rate = 44100;
        a.channels = 1;
        a.samples = vec![0.0;441];
        a.samples[147] = 1.0;
        let x = resample(&a,48000).unwrap();
        assert_eq!(x.frames(),480);
        assert!((x.samples[160]-0.94).abs()<0.00001);
        assert!((x.samples[159]-x.samples[161]).abs()<1e-12);
        assert!(resample(&a,0).is_err());
    }

    #[test]
    fn dither_precedes_saturation() {
        let mut a = Audio {rate:48000,channels:1,samples:[-2.0,2.0].repeat(128)};
        let out = quantize(&a,8,Some(7)).unwrap();
        assert_eq!(out,[-128,127].repeat(128));
        a.samples.fill(0.0);
        let reference = quantize(&a,8,Some(7)).unwrap();
        a.samples[0] = -f64::MAX;
        assert_eq!(quantize(&a,8,Some(7)).unwrap()[1..],reference[1..]);
    }

    #[test]
    fn one_frame_extends_exactly() {
        let a = Audio {rate:8000,channels:2,samples:vec![0.3,-0.7]};
        assert_eq!(resample(&a,192000).unwrap().samples,a.samples.repeat(24));
    }

    #[test]
    fn integer_conversion() {
        for depth in 2..=32 {
            let high = ((1i64<<(depth-1))-1) as i32;
            let data = [-high-1,0,high];
            let a = from_pcm(&data,depth,48000,1).unwrap();
            assert_eq!(quantize(&a,depth,None).unwrap(),data);
        }
        assert!(from_pcm(&[128],8,48000,1).is_err());
        let a = from_pcm(&[0;16384],24,44100,2).unwrap();
        let d = quantize(&a,16,Some(7)).unwrap();
        assert_eq!(d,quantize(&a,16,Some(7)).unwrap());
        assert!(d.iter().all(|x| (-1..=1).contains(x)));
        for v in [-1,1] { assert!((1800..2300).contains(&d.iter().filter(|&&x| x==v).count())); }
    }

    #[test]
    fn no_alias() {
        let a = Audio {rate:48000,channels:1,samples:[1.0,0.0,-1.0,0.0].repeat(1200)};
        let b = resample(&a,16000).unwrap();
        assert!(b.samples[150..1450].iter().all(|x| x.abs()<0.00001));
    }
}
