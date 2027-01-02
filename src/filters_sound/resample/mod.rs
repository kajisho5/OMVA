use super::{Audio,bad,limit,MAX,Arg,Spec,Config};
use crate::R;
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
    let mut state = seed;
    Ok(a.samples.iter().map(|&v| code(v,full,&mut state)).collect())
}

fn code(v:f64,full:f64,state:&mut Option<u64>) -> i32 {
    let noise = if let Some(s) = state {
        let mut uniform = || {
            *s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            f64::from((*s>>32) as u32)/4294967296.0
        };
        uniform()-uniform()
    } else { 0.0 };
    (v.clamp(-1.0-1.0/full,1.0)*full+noise).round().clamp(-full,full-1.0) as i32
}

pub(super) fn register(out:&mut Vec<Spec>) {
    out.push(Spec::new("resample","Band-limited conversion. Constant sample extension at both ends.",1,
        vec![Arg::int("rate",8000,192000,48000,"output Hz")]));
    out.push(Spec::new("quantize","Round to signed PCM and return normalized codes. Dither advances in interleaved order.",1,vec![
        Arg::int("bits",2,32,16,"signed bits"),Arg::choice("dither","off|triangular","triangular"),
        Arg::int("seed",0,i64::MAX,0,"initial generator state"),
    ]));
}

pub(super) fn validate(_: &Config) -> R<()> { Ok(()) }

pub(super) struct Processor {
    input:u32,
    pub rate:u32,
    channels:usize,
    quantizer:Option<(f64,Option<u64>)>,
    history:Vec<f64>,
    base:u64,
    next:u64,
    ratio:f64,
    radius:usize,
    cache:std::collections::BTreeMap<u32,Vec<f64>>,
}

impl Processor {
    pub fn new(c:&Config,input:u32,channels:usize) -> R<Self> {
        let mut rate = input;
        let mut quantizer = None;
        if c.name=="resample" { rate = c.i("rate") as u32; }
        else {
            let seed = (c.s("dither")=="triangular").then(|| c.signed("seed") as u64);
            quantizer = Some((scale(c.i("bits") as u8)?,seed));
        }
        let ratio = (f64::from(rate)/f64::from(input)).min(1.);
        Ok(Self { input,rate,channels,quantizer,history:vec![],base:0,next:0,ratio,
            radius:(128./ratio).ceil() as usize,cache:Default::default() })
    }

    fn position(&self) -> R<(u64,u32)> {
        let t = u128::from(self.next)*u128::from(self.input);
        let d = u128::from(self.rate);
        let index = u64::try_from(t/d).map_err(|_| limit("resampling position overflow"))?;
        Ok((index,(t%d) as u32))
    }

    pub fn process(&mut self,input:&[f64],last:bool) -> R<Vec<f64>> {
        if let Some((full,state)) = &mut self.quantizer {
            return Ok(input.iter().map(|&x| f64::from(code(x,*full,state))/ *full).collect());
        }
        if self.input==self.rate { return Ok(input.to_vec()); }
        let ch = self.channels;
        self.history.extend_from_slice(input);
        let end = self.base.checked_add((self.history.len()/ch) as u64)
            .ok_or_else(|| limit("resampling input count overflow"))?;
        let mut out = vec![];
        let r = self.radius as u64;
        loop {
            let (at,phase) = self.position()?;
            if at>=end || (!last && end-at<=r) {
                // Never discard the left support for the next phase.
                let keep = at.saturating_sub(r).min(end);
                let drop = (keep-self.base) as usize*ch;
                self.history.drain(..drop);
                self.base = keep;
                break;
            }
            self.next = self.next.checked_add(1).ok_or_else(|| limit("resampling output count overflow"))?;
            if end==1 {
                out.extend_from_slice(&self.history);
                continue;
            }
            if self.cache.len()>=512 && !self.cache.contains_key(&phase) { self.cache.clear(); }
            let taps = self.cache.entry(phase).or_insert_with(||
                kernel(f64::from(phase)/f64::from(self.rate),self.ratio,self.radius as isize));
            let mut frame = [0.;8];
            for (i,&w) in taps.iter().enumerate() {
                let k = at.saturating_add(i as u64).saturating_sub(r).min(end-1);
                let first = (k-self.base) as usize*ch;
                for (sum,v) in frame[..ch].iter_mut().zip(&self.history[first..]) { *sum += w*v; }
            }
            out.extend_from_slice(&frame[..ch]);
        }
        Ok(out)
    }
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
