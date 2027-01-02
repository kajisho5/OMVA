//! SILK synthesis, stereo and sample rate conversion (§§4.2.7.9–4.2.9).
use super::{invalid,lpc,parse,silk::{self,Parameters,rate},R};
use crate::{math::{cos_pi,sin_pi},unsupported};

fn linear_gain(log: i32) -> i32 {
    let q = ((0x1d1c71*log)>>16)+2090;
    let base = 1<<(q>>7);
    let f = q&127;
    base+(((-174*f*(128-f))>>16)+f)*(base>>7)
}

pub(super) fn gain(log: i32) -> f64 {
    f64::from(linear_gain(log))/65536.0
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
    previous_gain: i32,
    frequencies: Option<[i32;16]>,
    lpc: [i32;16],
    out: [i16;HISTORY],
}

impl Default for Channel {
    fn default() -> Self {
        Self { log: 0, previous_gain: 0, frequencies: None, lpc: [0;16], out: [0;HISTORY] }
    }
}

pub(super) fn predict(a: &[f64], samples: &[f64]) -> f64 {
    a.iter().zip(samples.iter().rev()).map(|(c,s)| c*s).sum()
}

// Normalize both Q16 gains into [2^30, 2^31). Use the short
// reciprocal and one residual correction as in §4.2.7.5.8.
// Truncation matters even when the exact ratio is representable.
fn ratio(old: i32, new: i32) -> i64 {
    if old==0 { return 0; }
    let u=old.leading_zeros()-1;
    let v=new.leading_zeros()-1;
    let a=i64::from(old)<<u;
    let b=i64::from(new)<<v;
    let inv=((1<<29)-1)/(b>>16);
    let estimate=(a*inv)>>16;
    let error=a-(((estimate*b)>>32)<<3);
    let corrected=estimate+((error*inv)>>16);
    ((corrected<<16)>>(29+u-v)).min(i64::from(i32::MAX))
}

// Reciprocal gain in Q31 for converting rewhitened i16 samples
// to the normalized Q15 pitch history.
fn inverse(gain: i32, scale: Option<i32>) -> i64 {
    let v=i64::from(gain);
    let bits=64-v.leading_zeros();
    let inv=((1<<29)-1)/(v>>(bits-15));
    let err=(1<<29)-(((v<<(31-bits))*inv)>>16);
    let reciprocal=(inv<<16)+((err*inv)>>13);
    let q=((reciprocal<<17)>>bits).min(i64::from(i32::MAX));
    if let Some(s)=scale { ((q*i64::from(s))>>16)<<2 } else { q }
}

fn narrow(x: i64) -> R<i32> {
    i32::try_from(x).map_err(|_| invalid("SILK prediction exceeds signed 32-bit range"))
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
        let a=a.map(|v| (v*4096.0) as i64);
        let early=early.map(|v| (v*4096.0) as i64);
        let mut out=self.out.to_vec();
        let mut work=vec![0i32;HISTORY];
        work[HISTORY-16..].copy_from_slice(&self.lpc);
        let mut residual=[0i32;HISTORY+320];
        for (s,e) in p.excitation.chunks_exact(n).enumerate() {
            let taps=if s<2 { &early[..d] } else { &a[..d] };
            self.log=update(self.log,p.gains[s]);
            let g=linear_gain(self.log);
            let start=out.len();
            let lag=p.lag[s];
            let rewhite=s==0 || (s==2 && interpolate);
            // Work in units of the current gain. With unchanged LPC
            // coefficients the residual only needs rescaling (§4.2.7.9.1).
            if g!=self.previous_gain {
                let factor=ratio(self.previous_gain,g);
                let adjust=|v: &mut i32| -> R<()> {
                    *v=narrow((i64::from(*v)*factor)>>16)?;
                    Ok(())
                };
                for v in &mut work[start-d..] { adjust(v)?; }
                if lag!=0 && !rewhite {
                    for v in &mut residual[start-lag-2..start] { adjust(v)?; }
                }
                self.previous_gain=g;
            }
            if lag!=0 && rewhite {
                let scale=inverse(g,(s==0).then_some(p.scale));
                for j in start-lag-2..start {
                    let prediction: i64=taps.iter().zip(out[..j].iter().rev())
                        .map(|(&c,&x)| c*i64::from(x)).sum();
                    let v=i64::from(out[j])-((prediction+2047)>>12);
                    residual[j]=narrow((v.clamp(-32768,32767)*scale)>>16)?;
                }
            }
            for &code in e {
                let i=out.len();
                // e_Q23 scaled to i16 units with 14 fractional bits.
                let mut r=i64::from(code)<<6;
                if lag!=0 {
                    // Q15 * Q7 -> Q13. Compensate for the downward
                    // rounding of each product, here and in the LPC sum.
                    let mut pitch=2;
                    for (k,&b) in p.taps[s].iter().enumerate() {
                        pitch+=(i64::from(residual[i-lag+2-k])*i64::from(b))>>9;
                    }
                    r+=pitch<<1;
                    residual[i]=narrow(r<<1)?;
                }
                let mut pred=(d/2) as i64;
                for (&c,&x) in taps.iter().zip(work.iter().rev()) {
                    pred+=(c*i64::from(x))>>16;
                }
                let v=narrow(r+(pred<<4))?;
                work.push(v);
                let sample=(i64::from(v)*i64::from(g)+(1<<29))>>30;
                out.push(sample.clamp(-32768,32767) as i16);
            }
        }
        self.lpc.copy_from_slice(&work[work.len()-16..]);
        self.out.copy_from_slice(&out[out.len()-HISTORY..]);
        Ok(out.into_iter().map(|x| f64::from(x)/32768.0).collect())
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
    sharp: bool,
    history: super::loss::History,
    narrow: Option<super::narrow::Narrow>,
    celt_silence: bool,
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

    /// Prefer higher image rejection to linear phase when upsampling narrowband.
    pub fn high_rejection() -> Self { Self {sharp:true,..Self::default()} }

    /// Decode a complete packet. A rejected packet leaves the history unchanged.
    pub fn decode(&mut self, data: &[u8]) -> R<Audio> {
        let p = parse(data)?;
        let transition = if p.config>=16 { self.band.is_some() } else {
            self.celt_silence || self.band.is_some_and(|b| b!=usize::from(p.config/4))
        };
        let mut a = self.packet(p,data)?;
        self.history.received(&mut a,transition);
        Ok(a)
    }

    /// Explicit packet loss, in 48 kHz samples per channel. No range data.
    pub fn conceal(&mut self,duration:usize) -> R<Audio> { self.history.conceal(duration) }

    fn packet(&mut self,p:super::Packet<'_>,data:&[u8]) -> R<Audio> {
        if p.config>=12 {
            let layers = super::celt::inspect(data)?;
            if p.config<16 {
                return Err(unsupported("unsupported_format","Opus: hybrid high-band synthesis is unavailable"));
            }
            if layers.iter().any(|layer| !layer.silence) {
                return Err(unsupported("unsupported_format","Opus: non-silent CELT requires spectral decoding"));
            }
            let channels = 1+usize::from(p.stereo);
            let range = layers.last().ok_or_else(|| invalid("no CELT frame"))?.range;
            *self = Self {sharp:self.sharp,celt_silence:true,history:std::mem::take(&mut self.history),..Self::default()};
            return Ok(Audio {channels,range,samples:vec![0;channels*p.duration*layers.len()]});
        }
        let band = p.config as usize/4;
        let mut next = if self.band==Some(band) { self.clone() } else {
            Self { sharp:self.sharp, narrow:(self.sharp && band==0).then(super::narrow::Narrow::new),
                band: Some(band), resampler: Resampler::new(band), ..Self::default() }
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
                    let pair = [(m+diff).clamp(-1.0,1.0),(m-diff).clamp(-1.0,1.0)];
                    if let Some(f) = &mut next.narrow { f.push(pair,channels,&mut samples); }
                    else { next.resampler.push(pair,channels,&mut samples); }
                }
                next.weights = interval.weights;
            }
        }
        next.history = std::mem::take(&mut self.history);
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
    fn normalization() {
        assert_eq!(ratio(0,linear_gain(0)),0);
        // Inverse and gain change both use the same short reciprocal.
        // Compare every legal gain against an exact division.
        for log in 0..64 {
            let g=linear_gain(log);
            for scale in [None,Some(15565),Some(12288),Some(8192)] {
                let expected=(1i64<<33)*i64::from(scale.unwrap_or(16384))/i64::from(g);
                assert!((inverse(g,scale)-expected).abs()<=8);
            }
            for old in 0..=(log+16).min(63) {
                let prev=linear_gain(old);
                let expected=(i64::from(prev)<<16)/i64::from(g);
                assert!((ratio(prev,g)-expected).abs()<=1);
            }
        }
        assert!(narrow(1<<31).is_err());
        assert!(narrow(-(1<<31)-1).is_err());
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
    fn transition_and_loss() {
        let mut dec = Decoder::high_rejection();
        assert!(dec.conceal(120).is_err());
        let mut enc = super::super::Encoder::new(8000).unwrap();
        let p = enc.encode(&[3000;160]).unwrap().packet;
        dec.decode(&p).unwrap();
        let mut copy = dec.clone();
        let direct = dec.clone().decode(&[31<<3,255,254]).unwrap();
        assert!(direct.samples[0].abs()>1000);
        assert_eq!(direct.samples[120..],[0;840]);
        assert!(dec.decode(&[128,0,0]).is_err());
        assert_eq!(dec.conceal(240).unwrap().samples,copy.conceal(240).unwrap().samples);
        let celt = dec.decode(&[31<<3,255,254]).unwrap();
        assert!(celt.samples[0].abs()>1000);
        assert_eq!(celt.samples[120..],[0;840]);
        let a = dec.decode(&p).unwrap();
        let b = Decoder::high_rejection().decode(&p).unwrap();
        assert_eq!(a.samples[120..],b.samples[120..]);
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
