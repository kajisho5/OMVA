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

use crate::math::{cos_pi,sin_pi,exp2};
use std::f64::consts::{LOG2_E,PI,FRAC_1_SQRT_2};

fn check(a:&Audio) -> R<()> {
    a.validate()?;
    if a.samples.iter().any(|v| v.abs()>1e6) { return Err(limit("audio exceeds processing headroom")); }
    Ok(())
}

/// Waveform similarity overlap-add. All channels share the same offset.
/// Speed 2 halves the duration. Times are expressed in input frames.
pub fn tempo(a:&Audio,speed:f64) -> R<Audio> {
    check(a)?;
    if !(0.25..=4.0).contains(&speed) { return Err(limit("tempo factor outside 0.25 through 4")); }
    if speed==1.0 { return Ok(a.clone()); }
    let n = a.frames();
    let ch = a.channels;
    let hop = a.rate as usize/100;
    if n<(a.rate as usize).div_ceil(25) { return Err(limit("tempo needs at least 40 ms of audio")); }
    let size = (n as f64/speed).round() as usize;
    if size>MAX/ch { return Err(limit("tempo result exceeds block limit")); }
    let mut out = vec![0.0;size*ch];
    let first = size.min(2*hop)*ch;
    out[..first].copy_from_slice(&a.samples[..first]);
    for j in (hop..size).step_by(hop) {
        let length = (size-j).min(2*hop);
        let overlap = length.min(hop);
        let centre = ((j as f64*speed).round() as usize).min(n-length);
        let lo = centre.saturating_sub(hop/2);
        let hi = (centre+hop/2).min(n-length);
        let stride = (overlap/128).max(1);
        let mut start = centre;
        let mut best = f64::INFINITY;
        for k in lo..=hi {
            let mut error = 0.0;
            for i in (0..overlap).step_by(stride) {
                for c in 0..ch {
                    let d = out[(j+i)*ch+c]-a.samples[(k+i)*ch+c];
                    error += d*d;
                }
                if error>best { break; }
            }
            if error<best || (error==best && k.abs_diff(centre)<start.abs_diff(centre)) {
                best = error;
                start = k;
            }
        }
        for i in 0..length {
            let gain = if i<hop { 0.5-0.5*cos_pi((i as f64+0.5)/hop as f64) } else { 1.0 };
            for c in 0..ch {
                let dst = &mut out[(j+i)*ch+c];
                *dst += (a.samples[(start+i)*ch+c]-*dst)*gain;
            }
        }
    }
    a.output(out,ch)
}

/// Stretch first, then change sampling speed with a windowed low-pass.
pub fn pitch(a:&Audio,factor:f64) -> R<Audio> {
    check(a)?;
    if !(0.25..=4.0).contains(&factor) { return Err(limit("pitch factor outside 0.25 through 4")); }
    if factor==1.0 { return Ok(a.clone()); }
    let longer = tempo(a,1.0/factor)?;
    let cut = 0.95/factor.max(1.0);
    let mut out = vec![0.0;a.samples.len()];
    for (i,p) in out.chunks_exact_mut(a.channels).enumerate() {
        let t = i as f64*factor;
        let mut total = 0.0;
        for j in -31..=32 {
            let at = t as isize+j;
            let d = at as f64-t;
            let tap = if d==0.0 { cut } else { sin_pi(cut*d)/(PI*d) }*(0.5+0.5*cos_pi(d/32.0));
            let offset = at.clamp(0,longer.frames() as isize-1) as usize*a.channels;
            for (c,v) in p.iter_mut().enumerate() { *v += tap*longer.samples[offset+c]; }
            total += tap;
        }
        for v in p { *v /= total; }
    }
    a.output(out,a.channels)
}

/// Estimate independent stationary noise powers from a noise-only recording.
/// A sine window on both transforms gives unity overlap at half-block hops.
pub fn denoise(a:&Audio,noise:&Audio,strength:f64) -> R<Audio> {
    check(a)?;
    check(noise)?;
    if (a.rate,a.channels)!=(noise.rate,noise.channels) || !(0.0..=4.0).contains(&strength) {
        return Err(bad("noise profile format or strength mismatch"));
    }
    const N:usize = 64;
    const H:usize = N/2;
    if noise.frames()<N { return Err(bad("noise profile needs at least 64 frames")); }
    if strength==0.0 { return Ok(a.clone()); }
    let mut basis = [[0.0;N];N];
    for (k,row) in basis.iter_mut().enumerate() {
        let scale = if k==0 { 0.125 } else { 0.25*FRAC_1_SQRT_2 };
        for (i,v) in row.iter_mut().enumerate() {
            let phase = (i as f64+0.5)/N as f64;
            *v = scale*cos_pi(k as f64*phase)*sin_pi(phase);
        }
    }
    let ch = a.channels;
    let mut out = vec![0.0;a.samples.len()];
    for c in 0..ch {
        let mut power = [0.0;N];
        let count = 1+(noise.frames()-N)/H;
        for j in 0..count {
            for (energy,row) in power.iter_mut().zip(&basis) {
                let x = row.iter().enumerate().map(|(i,v)| v*noise.samples[(j*H+i)*ch+c]).sum::<f64>();
                *energy += x*x/count as f64;
            }
        }
        for j in (0..a.frames()+H).step_by(H) {
            let start = H.saturating_sub(j);
            let end = N.min(a.frames()+H-j);
            for (&variance,row) in power.iter().zip(&basis) {
                let x = (start..end).map(|i| row[i]*a.samples[(j+i-H)*ch+c]).sum::<f64>();
                if x==0.0 { continue; }
                let gain = (1.0-strength*variance/(x*x).max(f64::MIN_POSITIVE)).max(0.0);
                for i in start..end { out[(j+i-H)*ch+c] += gain*x*row[i]; }
            }
        }
    }
    a.output(out,ch)
}

/// Linked peak control with instant attack, exponential release and a
/// maximum boost to avoid amplifying silence.
pub fn auto_gain(a:&Audio,target:f64,max_gain:f64,release_ms:f64) -> R<Audio> {
    check(a)?;
    if !(0.00001..=1.0).contains(&target) || !(1.0..=1000.0).contains(&max_gain)
        || !(1.0..=60000.0).contains(&release_ms) { return Err(bad("invalid gain control parameters")); }
    let decay = exp2(-1000.0*LOG2_E/(release_ms*f64::from(a.rate)));
    let mut envelope = target/max_gain;
    let mut out = a.samples.clone();
    for p in out.chunks_exact_mut(a.channels) {
        envelope = p.iter().fold((envelope*decay).max(target/max_gain),|m,x| m.max(x.abs()));
        for x in p { *x *= target/envelope; }
    }
    a.output(out,a.channels)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn signal() -> Audio {
        Audio { rate:8000,channels:1,samples:(0..1600).map(|i| sin_pi(i as f64/10.0)).collect() }
    }
    #[test]
    fn duration_is_checked_before_hop_rounding() {
        for rate in [8001u32,11025,22050,44101] {
            let n = rate.div_ceil(25) as usize;
            let mut a = Audio { rate,channels:1,samples:vec![0.0;n-1] };
            assert!(tempo(&a,2.0).is_err());
            assert!(pitch(&a,0.5).is_err());
            a.samples.push(0.0);
            assert!(tempo(&a,2.0).is_ok());
        }
    }

    #[test]
    fn zero_suppression_is_exact() {
        let a = signal();
        assert_eq!(denoise(&a,&a,0.0).unwrap().samples[0],0.0);
        assert_eq!(denoise(&a,&a,0.0).unwrap(),a);
    }

    #[test]
    fn search_tracks_input_time() {
        let mut a = signal();
        for (i,x) in a.samples.iter_mut().enumerate() { *x = i as f64; }
        let b = tempo(&a,2.0).unwrap();
        // Output frame 400 overlaps windows starting at 320 and 400.
        // Their source centres are 640 and 800 with a 40-frame search.
        assert!((680.0..=840.0).contains(&b.samples[400]));
    }

    #[test]
    fn cycles() {
        let a = signal();
        let count = |b:&Audio| b.samples.windows(2).filter(|w| w[0]<=0.0 && w[1]>0.0).count();
        let b = tempo(&a,0.5).unwrap();
        assert_eq!(b.frames(),3200);
        assert_eq!(count(&b),160);
        let c = pitch(&a,2.0).unwrap();
        assert_eq!(c.frames(),1600);
        assert!((159..=160).contains(&count(&c)));
        assert!(tempo(&a,f64::NAN).is_err());
    }
    #[test]
    fn levels() {
        let mut a = signal();
        a.samples.fill(0.05);
        let b = denoise(&a,&a,1.0).unwrap();
        assert!(b.samples[64..1500].iter().all(|v| v.abs()<1e-10));
        let c = denoise(&a,&a,0.0).unwrap();
        assert!(c.samples.iter().all(|v| (v-0.05).abs()<1e-10));
        a.samples[1] = 1.0;
        let d = auto_gain(&a,0.5,2.0,20.0).unwrap();
        assert_eq!(&d.samples[..2],&[0.1,0.5]);
        assert!(d.samples[2]<0.026);
    }
}
