//! Offline interleaved PCM effects. Each call begins with zero filter state.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn unit(x:f64) -> bool { (0.0..=1.).contains(&x) }

#[derive(Clone,Copy)]
pub struct Audio<'a> { rate:u32,ch:usize,p:&'a [f64] }

#[derive(Clone,Copy)]
pub enum Modulation { Phaser,Flanger,Chorus,Tremolo,Vibrato }
#[derive(Clone,Copy)]
pub struct Band { pub hz:f64,pub q:f64,pub db:f64 }
#[derive(Clone,Copy)]
pub struct Compressor { pub threshold_db:f64,pub ratio:f64 }

impl Compressor {
    fn valid(self) -> bool {
        (-120.0..=0.).contains(&self.threshold_db) && (1.0..=100.).contains(&self.ratio)
    }

    fn gain(self,peak:f64) -> f64 {
        let excess = (20.*math::log10(peak)-self.threshold_db).max(0.);
        math::from_decibels(excess*(1./self.ratio-1.))
    }
}

impl Band {
    fn valid(self,rate:u32) -> bool {
        (1.0..rate as f64/2.).contains(&self.hz) && (0.05..=100.).contains(&self.q)
            && (-48.0..=48.).contains(&self.db)
    }
    fn coefficients(self,rate:u32) -> ([f64;3],[f64;2]) {
        let (c,s) = math::turn(2.*self.hz/rate as f64);
        let a = math::from_decibels(self.db*0.5);
        let alpha = s/(2.*self.q);
        let norm = 1.+alpha/a;
        ([(1.+alpha*a)/norm,-2.*c/norm,(1.-alpha*a)/norm],[-2.*c/norm,(1.-alpha/a)/norm])
    }
}

// At full wet gain, dry + (wet - dry) can erase a quiet wet sample.
fn blend(dry:f64,wet:f64,mix:f64) -> f64 {
    if mix==1. { wet } else { dry+mix*(wet-dry) }
}

fn section(x:f64,state:&mut [f64;2],(b,a):([f64;3],[f64;2])) -> f64 {
    let y = b[0]*x+state[0];
    *state = [b[1]*x-a[0]*y+state[1],b[2]*x-a[1]*y];
    y
}

impl<'a> Audio<'a> {
    pub fn new(rate:u32,ch:usize,p:&'a [f64]) -> R<Self> {
        if !(8000..=192000).contains(&rate) || !(1..=8).contains(&ch) || p.len()>1<<23 {
            return Err(unsupported("unsupported_format","effects require 8–192 kHz, 1–8 channels and at most 2^23 samples"));
        }
        if p.is_empty() || !p.len().is_multiple_of(ch) || p.iter().any(|x| !x.is_finite() || x.abs()>64.) {
            return Err(bad("incomplete or out-of-range PCM (maximum magnitude 64)"));
        }
        Ok(Self {rate,ch,p})
    }

    fn delayed(self,i:usize,delay:f64) -> f64 {
        let n = delay as usize;
        let f = delay-n as f64;
        let read = |k:usize| i.checked_sub(k*self.ch).map_or(0.,|j| self.p[j]);
        (1.-f)*read(n)+f*read(n+1)
    }

    pub fn modulate(self,kind:Modulation,hz:f64,depth:f64) -> R<Vec<f64>> {
        if !(0.0..=100.).contains(&hz) || !unit(depth) { return Err(bad("invalid modulation rate or depth")); }
        if depth==0. { return Ok(self.p.to_vec()); }
        let mut states = [[[0.;2];4];8];
        let mut out = Vec::with_capacity(self.p.len());
        for (i,&x) in self.p.iter().enumerate() {
            let phase = 2.*hz*(i/self.ch) as f64/self.rate as f64;
            let lfo = 0.5+0.5*math::sin_pi(phase);
            let delayed = |ms| self.delayed(i,ms*self.rate as f64/1000.);
            let wet = match kind {
                Modulation::Phaser => {
                    let a = 0.1+0.8*lfo;
                    let mut v = x;
                    for pair in &mut states[i%self.ch] {
                        let y = pair[0]+a*(pair[1]-v);
                        *pair = [v,y];
                        v = y;
                    }
                    (v+x)*0.5
                }
                Modulation::Tremolo => x*lfo,
                Modulation::Flanger => 0.5*(x+delayed(0.5+4.*lfo)),
                Modulation::Vibrato => delayed(2.+6.*lfo),
                Modulation::Chorus => (x+delayed(15.+6.*lfo)+delayed(24.+3.*math::sin_pi(phase*1.3)))/3.,
            };
            out.push(blend(x,wet,depth));
        }
        Ok(out)
    }

    /// Feedback echo, trimmed to the input duration.
    pub fn echo(self,frames:usize,feedback:f64) -> R<Vec<f64>> {
        if frames==0 || frames>self.p.len()/self.ch || !feedback.is_finite() || feedback.abs()>=1. {
            return Err(bad("invalid echo delay or feedback"));
        }
        let mut out = self.p.to_vec();
        let offset = frames*self.ch;
        for i in offset..out.len() { out[i] += feedback*out[i-offset]; }
        Ok(out)
    }

    /// Causal convolution including the complete tail.
    pub fn fir(self,taps:&[f64]) -> R<Vec<f64>> {
        if taps.is_empty() || taps.len()>262144 || taps.iter().any(|v| !v.is_finite() || v.abs()>64.) {
            return Err(bad("invalid FIR impulse response"));
        }
        if self.p.len() as u64*taps.len() as u64>500_000_000 {
            return Err(unsupported("unsupported_format","direct convolution exceeds 500 million products"));
        }
        let mut out = vec![0.;self.p.len()+(taps.len()-1)*self.ch];
        for (k,&tap) in taps.iter().enumerate() {
            for (i,&x) in self.p.iter().enumerate() { out[i+k*self.ch] += tap*x; }
        }
        Ok(out)
    }

    /// Denominator 1 + a1 z^-1 + a2 z^-2. Require both poles inside the unit circle.
    pub fn iir(self,b:[f64;3],a:[f64;2]) -> R<Vec<f64>> {
        if b.iter().any(|v| !v.is_finite() || v.abs()>64.) || !(a[1].abs()<1. && a[0].abs()<1.+a[1]) {
            return Err(bad("invalid or unstable biquad"));
        }
        let mut state = [[0.;2];8];
        let mut out = Vec::with_capacity(self.p.len());
        for (i,&x) in self.p.iter().enumerate() {
            let y = section(x,&mut state[i%self.ch],(b,a));
            if !y.is_finite() { return Err(bad("biquad overflow")); }
            out.push(y);
        }
        Ok(out)
    }

    /// Bilinear transform of the 50/15 microsecond CD playback response.
    pub fn deemphasis(self) -> R<Vec<f64>> {
        let u = 2.*self.rate as f64*15e-6;
        let v = 2.*self.rate as f64*50e-6;
        self.iir([(1.+u)/(1.+v),(1.-u)/(1.+v),0.],[(1.-v)/(1.+v),0.])
    }

    pub fn graphic(self,bands:&[Band]) -> R<Vec<f64>> {
        if bands.len()>32 || bands.iter().any(|b| !b.valid(self.rate)) {
            return Err(bad("invalid graphic EQ band"));
        }
        let mut out = self.p.to_vec();
        for &band in bands {
            let mut state = [[0.;2];8];
            let coeff = band.coefficients(self.rate);
            for (i,x) in out.iter_mut().enumerate() {
                *x = section(*x,&mut state[i%self.ch],coeff);
                if !x.is_finite() { return Err(bad("graphic EQ overflow")); }
            }
        }
        Ok(out)
    }

    /// Blend in a peaking section as the linked detector exceeds threshold.
    pub fn dynamic(self,band:Band,threshold:f64) -> R<Vec<f64>> {
        if !unit(threshold) { return Err(bad("dynamic EQ needs a linear threshold in 0 to 1")); }
        let mut wet = self.graphic(&[band])?;
        let mut envelope = 0f64;
        let release = math::exp2(-20./self.rate as f64);
        for (x,y) in self.p.chunks_exact(self.ch).zip(wet.chunks_exact_mut(self.ch)) {
            envelope = x.iter().fold(envelope*release,|m,v| m.max(v.abs()));
            let mix = ((envelope-threshold)*4.).clamp(0.,1.);
            for (v,&dry) in y.iter_mut().zip(x) { *v = blend(dry,*v,mix); }
        }
        Ok(wet)
    }

    pub fn sidechain(self,detector:Self,curve:Compressor) -> R<Vec<f64>> {
        if !curve.valid() || self.rate!=detector.rate || self.p.len()/self.ch!=detector.p.len()/detector.ch {
            return Err(bad("invalid sidechain curve or time grid"));
        }
        let mut out = self.p.to_vec();
        for (x,d) in out.chunks_exact_mut(self.ch).zip(detector.p.chunks_exact(detector.ch)) {
            let gain = curve.gain(d.iter().fold(0f64,|m,v| m.max(v.abs())));
            for v in x { *v *= gain; }
        }
        Ok(out)
    }

    /// Complementary one-pole split with separate instantaneous peak curves.
    pub fn multiband(self,crossover:f64,low:Compressor,high:Compressor) -> R<Vec<f64>> {
        if !(1.0..self.rate as f64/2.).contains(&crossover) || !low.valid() || !high.valid() {
            return Err(bad("invalid multiband crossover or curve"));
        }
        if low.ratio==1. && high.ratio==1. { return Ok(self.p.to_vec()); }
        let a = 1.-math::exp2(-std::f64::consts::TAU*std::f64::consts::LOG2_E*crossover/self.rate as f64);
        let mut history = [0.;8];
        let mut out = self.p.to_vec();
        for (i,x) in out.iter_mut().enumerate() {
            let y = &mut history[i%self.ch];
            *y += a*(*x-*y);
            let z = *x-*y;
            *x = *y*low.gain(y.abs())+z*high.gain(z.abs());
        }
        Ok(out)
    }
}

pub enum Stereo {
    Width(f64),
    Headphones(f64),
    /// Interleaved left, right, center, LFE, left surround, right surround.
    Surround,
}

impl Audio<'_> {
    pub fn stereo(self,op:Stereo) -> R<Vec<f64>> {
        if self.ch!=2 { return Err(unsupported("unsupported_format","stereo processing needs two channels")); }
        if matches!(op,Stereo::Width(1.)|Stereo::Headphones(0.)) {
            return Ok(self.p.to_vec());
        }
        let factor = match op {
            Stereo::Surround => 3,
            Stereo::Width(w) if (0.0..=4.).contains(&w) => 1,
            Stereo::Headphones(mix) if unit(mix) => 1,
            _ => return Err(bad("invalid stereo width or crossfeed")),
        };
        let mut out = Vec::with_capacity(factor*self.p.len());
        let (mut left,mut right) = (0.,0.);
        let mut bass = 0.;
        let pole = |hz| 1.-math::exp2(-std::f64::consts::TAU*std::f64::consts::LOG2_E*hz/self.rate as f64);
        let (a,b) = (pole(700.),pole(120.));
        for pair in self.p.chunks_exact(2) {
            let (l,r) = (pair[0],pair[1]);
            let (mid,side) = ((l+r)/2.,(l-r)/2.);
            match op {
                Stereo::Width(w) => out.extend([mid+w*side,mid-w*side]),
                Stereo::Headphones(mix) => {
                    left += a*(l-left);
                    right += a*(r-right);
                    out.extend([(l+mix*right)/(1.+mix),(r+mix*left)/(1.+mix)]);
                }
                Stereo::Surround => {
                    bass += b*(mid-bass);
                    out.extend([l,r,mid,bass,side,-side]);
                }
            }
        }
        Ok(out)
    }

    pub fn soft_clip(self) -> Vec<f64> {
        self.p.iter().map(|x| x/(1.+x.abs())).collect()
    }

    /// Add quadratic harmonics from first differences, blocking DC.
    pub fn excite(self,amount:f64) -> R<Vec<f64>> {
        if !unit(amount) { return Err(bad("exciter amount outside 0 to 1")); }
        let mut history = [0.;8];
        let mut out = self.p.to_vec();
        for i in self.ch..out.len() {
            let delta = self.p[i]-self.p[i-self.ch];
            let e = delta*delta;
            out[i] += amount*(e-history[i%self.ch]);
            history[i%self.ch] = e;
        }
        Ok(out)
    }

    /// Interpolate short runs at or above the clipping threshold. Reject
    /// unbounded damage so the caller knows the original was not recovered.
    pub fn declip(self,limit:f64,max_run:usize) -> R<Vec<f64>> {
        if !(1e-6..=64.).contains(&limit) || max_run==0 { return Err(bad("invalid clip threshold or length")); }
        let mut out = self.p.to_vec();
        let n = self.p.len()/self.ch;
        for ch in 0..self.ch {
            let at = |i:usize| self.p[i*self.ch+ch];
            let mut i = 0;
            while i<n {
                if at(i).abs()<limit { i+=1; continue; }
                let start = i;
                while i<n && at(i).abs()>=limit { i+=1; }
                if start==0 || i==n || i-start>max_run {
                    return Err(unsupported("unsupported_format",&format!("unrecoverable clip at frame {start}, channel {ch}")));
                }
                let a = at(start-1);
                for j in start..i {
                    out[j*self.ch+ch] = a+(at(i)-a)*(j-start+1) as f64/(i-start+1) as f64;
                }
            }
        }
        Ok(out)
    }

    pub fn declick(self,limit:f64) -> R<Vec<f64>> {
        if !(1e-6..=64.).contains(&limit) { return Err(bad("invalid click threshold")); }
        let mut out = self.p.to_vec();
        for (i,v) in out.iter_mut().enumerate().take(self.p.len()-self.ch).skip(self.ch) {
            let (a,b) = (self.p[i-self.ch],self.p[i+self.ch]);
            let mid = (a+b)/2.;
            if (a-b).abs()<limit && (*v-mid).abs()>=limit { *v = mid; }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_width_and_unity_curves_keep_quiet_samples() {
        let tiny = 1e-20;
        let pcm = [1.,tiny,tiny,1.];
        let a = Audio::new(48000,2,&pcm).unwrap();
        assert_eq!(a.stereo(Stereo::Width(1.)).unwrap(),pcm);
        let flat = Compressor {threshold_db:-20.,ratio:1.};
        assert_eq!(a.multiband(1200.,flat,flat).unwrap(),pcm);
        assert!(a.multiband(24000.,flat,flat).is_err());
        assert!(Audio::new(48000,1,&pcm).unwrap().stereo(Stereo::Width(1.)).is_err());
        assert_eq!(a.stereo(Stereo::Width(0.)).unwrap(),[0.5;4]);
        assert!(a.stereo(Stereo::Width(4.1)).is_err());
        assert!(a.stereo(Stereo::Headphones(f64::NAN)).is_err());
        let compress = Compressor {threshold_db:-20.,ratio:4.};
        assert_ne!(a.multiband(1200.,flat,compress).unwrap(),pcm);
        assert_ne!(a.multiband(1200.,compress,flat).unwrap(),pcm);
    }

    #[test]
    fn wet_delay_preserves_a_quiet_impulse() {
        let mut pcm = [0.;41];
        pcm[0] = 1e-20;
        pcm[40] = 1.;
        let input = Audio::new(8000,1,&pcm).unwrap();
        let wet = input.modulate(Modulation::Vibrato,0.,1.).unwrap();
        assert_eq!(wet[40],pcm[0]);
        assert_eq!(wet[0],0.);
        assert_eq!(input.modulate(Modulation::Vibrato,1.,0.).unwrap(),pcm);
        assert!(input.modulate(Modulation::Vibrato,101.,0.).is_err());
        assert_eq!(input.modulate(Modulation::Tremolo,0.,0.5).unwrap()[40],0.75);
    }
}
