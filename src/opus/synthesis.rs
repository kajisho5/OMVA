//! SILK synthesis, stereo and sample rate conversion (§§4.2.7.9–4.2.9).
use super::{invalid,lpc,parse,silk::{self,Parameters,rate},R};
use crate::{math::{cos_pi,sin_pi},unsupported};

pub(super) fn gain(log: i32) -> f64 {
    let q = ((0x1d1c71*log)>>16)+2090;
    let base = 1<<(q>>7);
    let f = q&127;
    let linear = base+(((-174*f*(128-f))>>16)+f)*(base>>7);
    f64::from(linear)/65536.0
}

fn update(last: i32, code: i32) -> i32 {
    if code>=0 { return code.max(last-16); }
    let d = -1-code;
    (2*d-16).max(last+d-4).clamp(0,63)
}

const HISTORY: usize = 306;

#[derive(Clone)]
struct Channel {
    log: i32,
    frequencies: Option<[i32;16]>,
    lpc: [f64;16],
    out: [f64;HISTORY],
}

impl Default for Channel {
    fn default() -> Self {
        Self { log: 0, frequencies: None, lpc: [0.0;16], out: [0.0;HISTORY] }
    }
}

pub(super) fn predict(a: &[f64], samples: &[f64]) -> f64 {
    a.iter().zip(samples.iter().rev()).map(|(c,s)| c*s).sum()
}

impl Channel {
    fn reconstruct(&mut self, p: &Parameters, band: usize) -> R<Vec<f64>> {
        let n = 5*rate(band);
        let wide = band==2;
        let d = if wide { 16 } else { 10 };
        let current = lpc::frequencies(wide,p.first,&p.second);
        let a = lpc::coefficients(&current,wide);
        let interpolate = self.frequencies.is_some() && p.weight<4;
        let early = if interpolate {
            let mut prev = self.frequencies.unwrap_or_default();
            for (x,y) in prev.iter_mut().zip(current) { *x += (p.weight*(y-*x))>>2; }
            lpc::coefficients(&prev,wide)
        } else { a };
        self.frequencies = Some(current);
        let mut out = self.out.to_vec();
        let mut work = out.clone();
        work[HISTORY-16..].copy_from_slice(&self.lpc);
        let mut residual = [0.0;HISTORY+320];
        for (s,e) in p.excitation.chunks_exact(n).enumerate() {
            let taps = if s<2 { &early[..d] } else { &a[..d] };
            self.log = update(self.log,p.gains[s]);
            let g = gain(self.log);
            let start = out.len();
            let lag = p.lag[s];
            if lag!=0 {
                let second = s>=2 && interpolate;
                let boundary = HISTORY+if second { 2*n } else { 0 };
                let scale = if second { 1.0 } else { f64::from(p.scale)/16384.0 };
                for j in start-lag-2..start {
                    residual[j] = if j<boundary {
                        (out[j]-predict(taps,&out[..j])).clamp(-1.0,1.0)*scale/g
                    } else {
                        (work[j]-predict(taps,&work[..j]))/g
                    };
                }
            }
            for &code in e {
                let i = out.len();
                let mut r = f64::from(code)/8388608.0;
                for (k,&b) in p.taps[s].iter().enumerate() {
                    r += residual[i-lag+2-k]*(f64::from(b)/128.0);
                }
                residual[i] = r;
                let v = r*g+predict(taps,&work);
                if !v.is_finite() { return Err(invalid("unstable SILK synthesis")); }
                work.push(v);
                out.push(v.clamp(-1.0,1.0));
            }
        }
        self.lpc.copy_from_slice(&work[work.len()-16..]);
        self.out.copy_from_slice(&out[out.len()-HISTORY..]);
        Ok(out)
    }
}

// Causal windowed sinc with a separate kernel per phase. Table 54 delays
// are rounded to the nearest output sample.
#[derive(Clone,Default)]
struct Resampler {
    kernels: Vec<[f64;6]>,
    phases: usize,
    history: Vec<[f64;2]>,
}

impl Resampler {
    fn new(band: usize) -> Self {
        let ratio = 48/rate(band);
        let delay = [26,33,34][band];
        let taps = 2*delay/ratio+2;
        let mut kernels = vec![[0.0;6];taps];
        for phase in 0..ratio {
            let mut kernel = Vec::new();
            for i in 0..taps {
                let t = (i*ratio+phase) as f64-delay as f64;
                let x = t/ratio as f64;
                let window = 0.5+0.5*cos_pi(t/delay as f64);
                kernel.push(if t.abs()>delay as f64 { 0.0 } else if x==0.0 { 1.0 }
                    else { window*sin_pi(x)/(std::f64::consts::PI*x) });
            }
            let total: f64 = kernel.iter().sum();
            for x in &mut kernel { *x/=total; }
            for (row,x) in kernels.iter_mut().zip(kernel) { row[phase]=x; }
        }
        Self { kernels, phases: ratio, history: vec![[0.0;2];taps] }
    }

    fn push(&mut self, pair: [f64;2], channels: usize, samples: &mut Vec<i16>) {
        self.history.rotate_right(1);
        self.history[0] = pair;
        // Accumulate the phases together so every tap reads the history once.
        let filter = |channel: usize| {
            let mut sum = [0.0;6];
            for (row,h) in self.kernels.iter().zip(&self.history) {
                for i in 0..6 { sum[i] += h[channel]*row[i]; }
            }
            sum
        };
        let left = filter(0);
        if channels==1 {
            samples.extend(left[..self.phases].iter().map(|&x| (x*32768.0).round() as i16));
        } else {
            let right = filter(1);
            for i in 0..self.phases {
                samples.push((left[i]*32768.0).round() as i16);
                samples.push((right[i]*32768.0).round() as i16);
            }
        }
    }
}

#[derive(Clone,Default)]
pub struct Decoder {
    band: Option<usize>,
    mid: Channel,
    side: Channel,
    weights: [i32;2],
    resampler: Resampler,
}

pub struct Audio {
    pub channels: usize,
    /// Interleaved signed samples at 48 kHz, before container trimming.
    pub samples: Vec<i16>,
    /// Final range for the last frame, for IETF vector comparison.
    pub range: u32,
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    /// Decode a complete packet. A rejected packet leaves the history unchanged.
    pub fn decode(&mut self, data: &[u8]) -> R<Audio> {
        let p = parse(data)?;
        if p.config>=12 {
            return Err(unsupported("unsupported_format",&format!("Opus configuration {} requires CELT",p.config)));
        }
        let band = p.config as usize/4;
        let mut next = if self.band==Some(band) { self.clone() } else {
            Self { band: Some(band), resampler: Resampler::new(band), ..Self::default() }
        };
        let channels = 1+usize::from(p.stereo);
        let mut samples = Vec::with_capacity(p.frames.len()*p.duration*channels);
        let mut range = 0;
        for frame in p.frames {
            let (intervals,rng) = silk::read(frame,band,p.duration,p.stereo)?;
            range = rng;
            for interval in intervals {
                let mid = next.mid.reconstruct(&interval.mid,band)?;
                let side = if let Some(ref s) = interval.side {
                    Some(next.side.reconstruct(s,band)?)
                } else {
                    next.side = Channel::default();
                    None
                };
                let span = 8*rate(band);
                for i in HISTORY..mid.len() {
                    let m = mid[i-1];
                    let mut diff = 0.0;
                    if p.stereo {
                        let t = (i-HISTORY).min(span) as f64/span as f64;
                        let w = |k: usize| (f64::from(next.weights[k])
                            +t*f64::from(interval.weights[k]-next.weights[k]))/8192.0;
                        diff = w(0)*(mid[i-2]+2.0*m+mid[i])*0.25+w(1)*m+side.as_ref().map_or(0.0,|v| v[i-1]);
                    }
                    next.resampler.push([(m+diff).clamp(-1.0,1.0),(m-diff).clamp(-1.0,1.0)],channels,&mut samples);
                }
                next.weights = interval.weights;
            }
        }
        *self = next;
        Ok(Audio { channels,samples,range })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_extremes() {
        assert_eq!(gain(0),1.25);
        assert_eq!(gain(63),25728.0);
        assert_eq!(update(62,0),46);
        assert_eq!(update(0,-41),63);
        assert_eq!(update(16,-5),16);
        assert_eq!(update(1,-1),0);
        assert_eq!(predict(&[0.25,-0.5],&[2.0,8.0]),1.0);
    }

    #[test]
    fn impulse_and_dc() {
        for (band,delay) in [26,33,34].into_iter().enumerate() {
            let mut r = Resampler::new(band);
            let mut out = vec![];
            for i in 0..48 {
                r.push([if i==0 { 1.0 } else { 0.0 },-0.5],2,&mut out);
            }
            assert_eq!(out[2*delay],32767);
            assert_eq!(out[2*delay+1],-16384);
            assert_eq!(out.last(),Some(&-16384));
        }
    }

    #[test]
    fn packet_history() {
        let mut dec = Decoder::new();
        for config in 0..12 {
            let mut packet = vec![config<<3,0,0];
            let a = dec.decode(&packet).unwrap();
            assert_eq!(a.samples.len(),[480,960,1920,2880][config as usize%4]);
            assert_eq!(a.channels,1);
            let mut clean = dec.clone();
            packet[0] |= 1;
            packet.extend([0,0]);
            let mut bad = packet.clone();
            bad.truncate(3);
            assert!(dec.decode(&bad).is_err());
            assert_eq!(dec.decode(&packet).unwrap().samples,clean.decode(&packet).unwrap().samples);
        }
        assert!(dec.decode(&[0x60,0,0]).is_err());
        assert!(dec.decode(&[0x80,0,0]).is_err());
    }
}
