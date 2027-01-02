//! Image rejection for 8 to 48 kHz interpolation (RFC 6716 §4.2.9).
use crate::math::{cos_pi,sin_pi,exp2,log10};

#[derive(Clone,Default)]
struct Section {
    b0:f64,
    b1:f64,
    a1:f64,
    a2:f64,
    memory:[[f64;2];2],
}

impl Section {
    // Inverse Chebyshev prototype, 12 poles, 56 dB from 4.5 kHz.
    // Invert the ellipse poles, then map s to (1+s)/(1-s).
    fn new(i:usize) -> Self {
        let a = exp2(56.0/20.0*std::f64::consts::LOG2_10);
        let r = exp2(log10(a+(a*a-1.0).sqrt())*std::f64::consts::LOG2_10/12.0);
        let angle = (11-2*i) as f64/24.0;
        let re = -0.5*(r-r.recip())*sin_pi(angle);
        let im = 0.5*(r+r.recip())*cos_pi(angle);
        let w = sin_pi(4.5/48.0)/cos_pi(4.5/48.0);
        let norm = re*re+im*im;
        let den = norm-2.0*w*re+w*w;
        let a1 = 2.0*(w*w-norm)/den;
        let a2 = (norm+2.0*w*re+w*w)/den;
        let z = w/cos_pi(angle);
        let zero = 2.0*(z*z-1.0)/(z*z+1.0);
        let b0 = (1.0+a1+a2)/(2.0+zero);
        Self { b0,b1:b0*zero,a1,a2,..Self::default() }
    }

    fn filter(&mut self,c:usize,x:f64) -> f64 {
        let [u,v] = self.memory[c];
        let y = self.b0*x+u;
        self.memory[c] = [v+self.b1*x-self.a1*y,self.b0*x-self.a2*y];
        y
    }
}

#[derive(Clone)]
pub(super) struct Narrow {
    stages:[Section;6],
    // Eight output samples of low frequency group delay plus 18 = Table 54.
    delay:[[f64;2];3],
}

impl Narrow {
    pub fn new() -> Self {
        Self { stages:std::array::from_fn(Section::new),delay:[[0.0;2];3] }
    }

    pub fn push(&mut self,pair:[f64;2],channels:usize,out:&mut Vec<i16>) {
        let delayed = self.delay[0];
        self.delay.rotate_left(1);
        self.delay[2] = pair;
        for phase in 0..6 {
            for (c,input) in delayed.iter().enumerate() {
                let mut v = if phase==0 { 6.0*input } else { 0.0 };
                for stage in &mut self.stages { v = stage.filter(c,v); }
                if c<channels { out.push((v*32768.0).round() as i16); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_image_and_gain() {
        let mut f = Narrow::new();
        let mut y = vec![];
        for i in 0..800 { f.push([0.5*sin_pi(0.75*i as f64),-0.25],2,&mut y); }
        assert_eq!(y.len(),9600);
        assert!(y[..36].iter().all(|&v| v==0));
        assert_eq!(y[37],-138);
        // Zero insertion creates five images even for constant input. Check DC over whole cycles.
        let dc:i32 = y[4800..].chunks_exact(2).map(|p| i32::from(p[1])).sum();
        assert!((dc+8192*2400).abs()<=1200);
        let amplitude = |hz:f64| {
            let mut re = 0.0;
            let mut im = 0.0;
            for (i,pair) in y[4800..].chunks_exact(2).enumerate() {
                let angle = hz*i as f64/24000.0;
                re += cos_pi(angle)*f64::from(pair[0]);
                im += sin_pi(angle)*f64::from(pair[0]);
            }
            (re*re+im*im).sqrt()/1200.0
        };
        assert!((16000.0..16500.0).contains(&amplitude(3000.0)));
        assert!(amplitude(5000.0)<28.0);
    }
}
