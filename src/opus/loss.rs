//! Decoder-side waveform substitution, RFC 6716 §§4.4–4.5.
//! Keep one lag for both channels to preserve their relative phase.
use super::{invalid,Audio,R};
use crate::math::sin_pi;

#[derive(Clone,Default)]
pub(super) struct History {
    pcm: Vec<[i16;2]>,
    channels: usize,
    lost: usize,
    lag: usize,
}

impl History {
    fn pitch(&self) -> usize {
        let n = self.pcm.len();
        let width = (n/2).min(480);
        let tail = &self.pcm[n-width..];
        let mut best = n.min(240);
        let mut score = f64::INFINITY;
        for lag in 60..=(n-width).min(960) {
            let mut sum = 0.0;
            for (a,b) in tail.iter().zip(&self.pcm[n-width-lag..]).step_by(4) {
                for c in 0..2 { let d = f64::from(a[c].abs_diff(b[c])); sum += d*d; }
            }
            if sum<score { score=sum; best=lag; }
        }
        best
    }

    fn predict(&self,t:usize,channels:usize,c:usize) -> f64 {
        let pair = self.pcm[self.pcm.len()-self.lag+t%self.lag];
        let x = if channels==1 { (f64::from(pair[0])+f64::from(pair[1]))*0.5 } else { f64::from(pair[c]) };
        x*(2880usize.saturating_sub(t) as f64/2880.0)
    }

    pub fn conceal(&mut self,n:usize) -> R<Audio> {
        if n==0 || n>5760 || !n.is_multiple_of(120) { return Err(invalid("loss duration must be 1 to 48 units of 2.5 ms")); }
        if self.pcm.is_empty() { return Err(invalid("no decoded audio before loss")); }
        if self.lost==0 { self.lag=self.pitch(); }
        let channels = self.channels;
        let mut samples = Vec::with_capacity(n*channels);
        for t in self.lost..self.lost+n {
            for c in 0..channels { samples.push(self.predict(t,channels,c).round() as i16); }
        }
        self.lost = (self.lost+n).min(2880);
        Ok(Audio { channels,samples,range:0 })
    }

    pub fn received(&mut self,a:&mut Audio,transition:bool) {
        if !self.pcm.is_empty() && (self.lost!=0 || transition) {
            if self.lost==0 { self.lag=self.pitch(); }
            for (i,pair) in a.samples.chunks_mut(a.channels).take(120).enumerate() {
                let w = sin_pi((i as f64+0.5)/240.0);
                let window = sin_pi(0.5*w*w);
                let gain = window*window;
                for (c,x) in pair.iter_mut().enumerate() {
                    *x = ((1.0-gain)*self.predict(self.lost+i,a.channels,c)+gain*f64::from(*x)).round() as i16;
                }
            }
            self.pcm.clear();
        }
        self.channels = a.channels;
        self.lost = 0;
        self.pcm.extend(a.samples.chunks_exact(a.channels).map(|p| [p[0],p[a.channels-1]]));
        self.pcm.drain(..self.pcm.len().saturating_sub(1440));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_pitch_fade_and_recovery() {
        let mut h = History::default();
        for n in [0,120,121,usize::MAX] { assert!(h.conceal(n).is_err()); }
        let mut a = Audio { channels:2,range:1,samples:(0..960).flat_map(|i| {
            let x = (i%97)*100-4800;
            [x,-x]
        }).collect() };
        h.received(&mut a,false);
        for n in [0,119,5761,5880,usize::MAX] { assert!(h.conceal(n).is_err()); }
        let first = h.conceal(120).unwrap();
        assert_eq!(first.samples[..2],[3900,-3900]);
        assert_eq!(first.samples.len(),240);
        let rest = h.conceal(2880).unwrap();
        assert_eq!(rest.samples[..2],[-3354,3354]);
        assert!(rest.samples[5520..].iter().all(|&x| x==0));
        assert!(h.conceal(5760).unwrap().samples.iter().all(|&x| x==0));
        let mut b = Audio { channels:1,range:2,samples:vec![10000;480] };
        h.received(&mut b,false);
        assert_eq!(b.samples[0],0);
        assert_eq!(b.samples[119],10000);
        assert!(b.samples.windows(2).all(|p| p[0]<=p[1]));
    }
}
