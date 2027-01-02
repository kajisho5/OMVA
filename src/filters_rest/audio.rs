use super::*;
use crate::math::{cos_pi,sin_pi,from_decibels};

/// Interleaved floating point samples. PTS is in units of one sample period.
#[derive(Clone,Debug,PartialEq)]
pub struct Audio {
    rate:u32,
    channels:usize,
    pts:i64,
    samples:Vec<f64>,
}
impl Audio {
    pub fn new(rate:u32,channels:usize,pts:i64,samples:Vec<f64>) -> R<Self> {
        if rate==0 || !(1..=64).contains(&channels) || samples.len()>MAX || !samples.len().is_multiple_of(channels)
            || samples.iter().any(|x| !x.is_finite()) { return Err(bad("invalid audio layout or sample")); }
        Ok(Self {rate,channels,pts,samples})
    }
    pub fn samples(&self) -> &[f64] { &self.samples }
    pub fn rate(&self) -> u32 { self.rate }
    pub fn pts(&self) -> i64 { self.pts }

    pub fn aeval(&self,mut f:impl FnMut(usize,usize,f64)->f64) -> R<Self> {
        let mut a = self.clone();
        for (i,v) in a.samples.iter_mut().enumerate() {
            *v = f(i/self.channels,i%self.channels,*v);
            if !v.is_finite() { return Err(bad("non-finite evaluated sample")); }
        }
        Ok(a)
    }
    pub fn aderivative(&self) -> R<Self> {
        let mut last = [0.0;64];
        self.aeval(|_,c,x| x-std::mem::replace(&mut last[c],x))
    }
    pub fn aintegral(&self) -> R<Self> {
        let mut sums = [0.0;64];
        self.aeval(|_,c,x| { sums[c]+=x; sums[c] })
    }
    pub fn amultiply(&self,b:&Self) -> R<Self> {
        if (self.rate,self.channels,self.pts,self.samples.len())!=(b.rate,b.channels,b.pts,b.samples.len()) {
            return Err(bad("audio alignment"));
        }
        self.aeval(|i,c,x| x*b.samples[i*self.channels+c])
    }
    pub fn apad(&self,frames:usize) -> R<Self> {
        let n = self.samples.len().saturating_add(self.channels.saturating_mul(frames));
        if n>MAX { return Err(limit("audio padding")); }
        let mut a = self.clone();
        a.samples.resize(n,0.0);
        Ok(a)
    }
    pub fn asetrate(&self,rate:u32) -> R<Self> {
        Self::new(rate,self.channels,self.pts,self.samples.clone())
    }
    pub fn atrim(&self,first:usize,end:usize) -> R<Self> {
        if end>self.samples.len()/self.channels || end<first { return Err(bad("audio trim interval")); }
        let pts = self.pts.checked_add(first as i64).ok_or_else(|| bad("trim time overflow"))?;
        Self::new(self.rate,self.channels,pts,self.samples[first*self.channels..end*self.channels].to_vec())
    }

    /// Shape clipping error toward louder frequencies. Iteratively project
    /// onto the peak constraint, with a mask estimated from the input block.
    pub fn apsyclip(&self,peak:f64,adaptive:f64,iterations:usize) -> R<Self> {
        if !(0.0..=1.0).contains(&adaptive) || !peak.is_finite() || peak<=0.0 || !(1..=20).contains(&iterations) {
            return Err(bad("clip parameters"));
        }
        let mut out = self.clone();
        for (src,dst) in self.samples.chunks(256*self.channels).zip(out.samples.chunks_mut(256*self.channels)) {
            for c in 0..self.channels {
                let signal:Vec<_> = src.iter().skip(c).step_by(self.channels).copied().collect();
                let y = super::spectrum::clip(&signal,peak,adaptive,iterations)?;
                for (v,x) in dst.iter_mut().skip(c).step_by(self.channels).zip(y) { *v=x; }
            }
        }
        Ok(out)
    }
}

pub fn aselect(frames:&[Audio],keep:impl FnMut(usize,&Audio)->bool) -> Vec<&Audio> { select(frames,keep) }

pub fn ainterleave<'a>(inputs:&[&'a [Audio]]) -> R<Vec<&'a Audio>> {
    let mut frames = vec![];
    for stream in inputs {
        if stream.windows(2).any(|p| p[0].rate!=p[1].rate || p[0].pts>p[1].pts) { return Err(bad("audio timestamps")); }
        frames.extend(stream.iter());
    }
    frames.sort_by(|a,b| (i128::from(a.pts)*i128::from(b.rate)).cmp(&(i128::from(b.pts)*i128::from(a.rate))));
    Ok(frames)
}

/// Remaining wall-clock delay. The caller schedules delivery without blocking the codec.
pub fn acue(now:std::time::SystemTime,cue:std::time::SystemTime) -> std::time::Duration {
    cue.duration_since(now).unwrap_or_default()
}

/// Odd length linear-phase FIR. Each tuple ends a constant gain band at
/// a fraction of Nyquist. Integrate its cosine response, then taper the ends.
pub fn afireqsrc(taps:usize,bands:&[(f64,f64)]) -> R<Vec<f64>> {
    if !(3..=65535).contains(&taps) || taps.is_multiple_of(2) || bands.len()>128 || bands.last().map(|x| x.0)!=Some(1.0) {
        return Err(bad("FIR length or final band"));
    }
    let mut coeff = vec![0.0;taps];
    let mut left = 0.0;
    for &(right,db) in bands {
        if !right.is_finite() || right<=left || !(-120.0..=60.0).contains(&db) { return Err(bad("FIR band order or gain")); }
        let gain = from_decibels(db);
        for (i,h) in coeff.iter_mut().enumerate() {
            let n = i as f64-(taps/2) as f64;
            let integral = if n==0.0 {right-left} else {
                (sin_pi(n*right)-sin_pi(n*left))/(n*std::f64::consts::PI)
            };
            *h+=gain*integral*(0.5+0.5*cos_pi(n/(taps/2) as f64));
        }
        left=right;
    }
    Ok(coeff)
}

pub fn hdcd(_pcm:&[i16]) -> R<Vec<i32>> {
    Err(limit("HDCD control words and peak expansion curve unavailable"))
}
