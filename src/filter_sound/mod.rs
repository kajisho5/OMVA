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

use crate::math::{exp2,from_decibels,log10,turn};
use std::f64::consts::{FRAC_1_SQRT_2,LOG2_E};

#[derive(Clone,Copy)]
pub enum Filter { LowPass, HighPass, Peak(f64), LowShelf(f64), HighShelf(f64) }

/// Frequencies in Hz, gains in dB. Each channel starts at rest.
pub fn eq(audio:&Audio,kind:Filter,hz:f64,q:f64) -> R<Audio> {
    audio.validate()?;
    let rate = f64::from(audio.rate);
    if !(0.01..rate/2.0).contains(&hz) || !(0.05..=100.0).contains(&q) {
        return Err(bad("invalid filter frequency or Q"));
    }
    let gain = match kind {
        Filter::Peak(db) | Filter::LowShelf(db) | Filter::HighShelf(db)=>db,
        _=>0.0,
    };
    if !(-60.0..=60.0).contains(&gain) { return Err(bad("EQ gain outside +/-60 dB")); }
    let (c,s) = turn(2.0*hz/rate);
    let alpha = s/(2.0*q);
    let a = from_decibels(gain/2.0);
    let (b0,b1,b2,a0,a1,a2) = match kind {
        Filter::LowPass | Filter::HighPass=>{
            let sign = if matches!(kind,Filter::LowPass) { 1.0 } else { -1.0 };
            let b = (1.0-sign*c)/2.0;
            (b,2.0*sign*b,b,1.0+alpha,-2.0*c,1.0-alpha)
        }
        Filter::Peak(_)=>(1.0+alpha*a,-2.0*c,1.0-alpha*a,1.0+alpha/a,-2.0*c,1.0-alpha/a),
        Filter::LowShelf(_) | Filter::HighShelf(_)=>{
            let d = if matches!(kind,Filter::LowShelf(_)) { 1.0 } else { -1.0 };
            let k = 2.0*from_decibels(gain/4.0)*alpha;
            let (u,v) = (a+1.0,a-1.0);
            let (p,r) = (u-d*v*c,u+d*v*c);
            (a*(p+k),2.0*a*(d*v-u*c),a*(p-k),r+k,-2.0*(d*v+u*c),r-k)
        }
    };
    if a0<=a2.abs() || a0+a2<=a1.abs() { return Err(limit("unstable biquad at this precision")); }
    let mut memory = [(0.0,0.0);8];
    let samples = audio.samples.iter().enumerate().map(|(i,&x)| {
        let (u,v) = &mut memory[i%audio.channels];
        let y = (b0*x+*u)/a0;
        *u = b1*x-a1*y+*v;
        *v = b2*x-a2*y;
        y
    }).collect();
    audio.output(samples,audio.channels)
}

#[derive(Clone,Copy)]
pub enum Dynamics {
    Compressor { ratio:f64 },
    Gate { reduction_db:f64 },
    DeEsser { ratio:f64, hz:f64 },
}

fn smoothing(ms:f64,rate:u32) -> R<f64> {
    if !(0.0..=60000.0).contains(&ms) { return Err(bad("invalid dynamics time in milliseconds")); }
    Ok(if ms==0.0 { 0.0 } else { exp2((-1000.0*LOG2_E/(ms*f64::from(rate))).max(-1000.0)) })
}

/// Linked peak detector. Attack opens the gate or engages compression.
/// For de-essing only the high-pass component is attenuated.
pub fn dynamics(audio:&Audio,mode:Dynamics,threshold_db:f64,attack_ms:f64,release_ms:f64) -> R<Audio> {
    audio.validate()?;
    if !(-160.0..=24.0).contains(&threshold_db) { return Err(bad("invalid threshold")); }
    match mode {
        Dynamics::Compressor {ratio} | Dynamics::DeEsser {ratio,..} if !(1.0..=1000.0).contains(&ratio)
            =>return Err(bad("invalid compression ratio")),
        Dynamics::Gate {reduction_db} if !(0.0..=160.0).contains(&reduction_db)=>return Err(bad("invalid gate reduction")),
        _=>(),
    }
    let attack = smoothing(attack_ms,audio.rate)?;
    let release = smoothing(release_ms,audio.rate)?;
    let filtered;
    let detector = if let Dynamics::DeEsser {hz,..} = mode {
        filtered = eq(audio,Filter::HighPass,hz,FRAC_1_SQRT_2)?;
        &filtered
    } else { audio };
    let gate = matches!(mode,Dynamics::Gate {..});
    // The closed gate attenuates by the requested range, even at startup.
    let floor = match mode {
        Dynamics::Gate {reduction_db}=>from_decibels(-reduction_db),
        _=>1.0,
    };
    let mut gain = floor;
    let mut out = audio.samples.clone();
    for (dst,src) in out.chunks_exact_mut(audio.channels).zip(detector.samples.chunks_exact(audio.channels)) {
        let peak = src.iter().fold(0.0_f64,|m,v| m.max(v.abs()));
        let excess = 20.0*log10(peak)-threshold_db;
        let target = match mode {
            Dynamics::Gate {..}=>if excess<0.0 { floor } else { 1.0 },
            Dynamics::Compressor {ratio} | Dynamics::DeEsser {ratio,..}=>from_decibels(excess.max(0.0)*(1.0/ratio-1.0)),
        };
        let factor = if (target>gain)==gate { attack } else { release };
        gain = target+(gain-target)*factor;
        for (v,&s) in dst.iter_mut().zip(src) {
            if matches!(mode,Dynamics::DeEsser {..}) { *v += s*(gain-1.0); }
            else { *v *= gain; }
        }
    }
    audio.output(out,audio.channels)
}

fn compatible(a:&Audio,b:&Audio) -> R<()> {
    a.validate()?;
    b.validate()?;
    if (a.rate,a.channels)!=(b.rate,b.channels) { return Err(bad("rate or channel mismatch")); }
    Ok(())
}

pub fn fade(a:&Audio,from:f64,to:f64) -> R<Audio> {
    a.validate()?;
    if !from.is_finite() || !to.is_finite() { return Err(bad("non-finite gain")); }
    let span = (a.frames()-1).max(1) as f64;
    let mut data = a.samples.clone();
    for (i,frame) in data.chunks_exact_mut(a.channels).enumerate() {
        let t = i as f64/span;
        let gain = if t==1.0 { to } else if from.is_sign_negative()!=to.is_sign_negative() {
            (1.0-t)*from+t*to
        } else { from+(to-from)*t };
        for x in frame { *x *= gain; }
    }
    a.output(data,a.channels)
}

pub fn mix(a:&Audio,b:&Audio,left:f64,right:f64) -> R<Audio> {
    compatible(a,b)?;
    if a.frames()!=b.frames() { return Err(bad("mix durations differ")); }
    a.output(a.samples.iter().zip(&b.samples).map(|(x,y)| left*x+right*y).collect(),a.channels)
}

pub fn crossfade(a:&Audio,b:&Audio,frames:usize) -> R<Audio> {
    compatible(a,b)?;
    if frames<2 || frames>a.frames().min(b.frames()) { return Err(bad("invalid overlap length")); }
    let n = frames*a.channels;
    let k = a.samples.len()-n;
    if k+b.samples.len()>MAX { return Err(limit("crossfade result too long")); }
    let mut data = Vec::with_capacity(k+b.samples.len());
    data.extend_from_slice(&a.samples[..k]);
    for (i,(&x,&y)) in a.samples[k..].iter().zip(&b.samples).enumerate() {
        let t = (i/a.channels) as f64/(frames-1) as f64;
        data.push((1.0-t)*x+t*y);
    }
    data.extend_from_slice(&b.samples[n..]);
    a.output(data,a.channels)
}

/// A single tap with independent dry and delayed gains and a retained tail.
pub fn delay(a:&Audio,frames:usize,dry:f64,wet:f64) -> R<Audio> {
    a.validate()?;
    if frames>(MAX-a.samples.len())/a.channels || frames>10*a.rate as usize { return Err(limit("delay exceeds block or ten seconds")); }
    let offset = frames*a.channels;
    let mut data = vec![0.0;offset+a.samples.len()];
    for (i,x) in a.samples.iter().enumerate() {
        data[i] += x*dry;
        data[i+offset] += x*wet;
    }
    a.output(data,a.channels)
}

pub fn pan(a:&Audio,position:f64) -> R<Audio> {
    a.validate()?;
    if a.channels!=1 || !(-1.0..=1.0).contains(&position) { return Err(bad("expected mono and pan from -1 to 1")); }
    if a.frames()>MAX/2 { return Err(limit("stereo result too long")); }
    let (left,right) = turn((position+1.0)/4.0);
    a.output(a.samples.iter().flat_map(|x| [left*x,right*x]).collect(),2)
}

/// Input L R C LFE SL SR [BL BR]. Omit LFE. Split surround power
/// between the side and back channels for 7.1.
pub fn stereo(a:&Audio) -> R<Audio> {
    a.validate()?;
    if !matches!(a.channels,6|8) { return Err(limit("expected 5.1 or 7.1")); }
    a.output(a.samples.chunks_exact(a.channels).flat_map(|v| {
        [0,1].map(|i| v[i]+FRAC_1_SQRT_2*v[2]+if v.len()==6 { FRAC_1_SQRT_2*v[4+i] } else { 0.5*(v[4+i]+v[6+i]) })
    }).collect(),2)
}

pub fn split(a:&Audio) -> R<Vec<Audio>> {
    a.validate()?;
    (0..a.channels).map(|c| a.output(a.samples[c..].iter().step_by(a.channels).copied().collect(),1)).collect()
}

pub fn join(mono:&[Audio]) -> R<Audio> {
    if !(1..=8).contains(&mono.len()) { return Err(limit("expected one to eight channels")); }
    let a = &mono[0];
    for b in mono {
        compatible(a,b)?;
        if b.channels!=1 || a.frames()!=b.frames() { return Err(bad("expected equal mono tracks")); }
    }
    if a.frames()>MAX/mono.len() { return Err(limit("joined result too long")); }
    a.output((0..a.frames()).flat_map(|i| mono.iter().map(move |x| x.samples[i])).collect(),mono.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn audio(samples:Vec<f64>) -> Audio { Audio { rate:48000,channels:1,samples } }
    fn close(x:f64,y:f64) { assert!((x-y).abs()<1e-9,"{x} != {y}"); }
    #[test]
    fn gains() {
        let dc = audio(vec![1.0;512]);
        let high = audio([1.0,-1.0].repeat(256));
        let mid = audio([1.0,0.0,-1.0,0.0].repeat(128));
        let db = 20.0*log10(2.0);
        for (kind,d,h) in [(Filter::LowPass,1.0,0.0),(Filter::HighPass,0.0,1.0),
            (Filter::LowShelf(db),2.0,1.0),(Filter::HighShelf(db),1.0,2.0),(Filter::Peak(db),1.0,1.0)] {
            close(eq(&dc,kind,12000.0,1.0).unwrap().samples[508],d);
            close(eq(&high,kind,12000.0,1.0).unwrap().samples[508],h);
        }
        close(eq(&mid,Filter::Peak(db),12000.0,1.0).unwrap().samples[508],2.0);
        assert!(eq(&mid,Filter::LowPass,24000.0,1.0).is_err());
        assert!(eq(&mid,Filter::LowPass,24500.0,1.0).unwrap_err().message.contains("frequency"));
    }

    #[test]
    fn gate_starts_at_its_configured_floor() {
        let a = audio(vec![0.01,1.0]);
        assert_eq!(dynamics(&a,Dynamics::Gate {reduction_db:0.0},-20.0,50.0,10.0).unwrap(),a);
        let g = dynamics(&a,Dynamics::Gate {reduction_db:20.0},-20.0,50.0,10.0).unwrap();
        close(g.samples[0],0.001);
        assert!(g.samples[1]>0.1 && g.samples[1]<1.0);
    }

    #[test]
    fn fade_reaches_the_requested_gain() {
        let a = audio(vec![1.0;3]);
        assert_eq!(fade(&a,1e20,1.0).unwrap().samples[2],1.0);
        assert_eq!(fade(&a,-f64::MAX,f64::MAX).unwrap().samples,[-f64::MAX,0.0,f64::MAX]);
    }

    #[test]
    fn levels() {
        let a = audio(vec![0.0,0.01,1.0]);
        let run = |mode| dynamics(&a,mode,-20.0,0.0,0.0).unwrap().samples;
        let g = run(Dynamics::Gate {reduction_db:40.0});
        close(g[1],0.0001);
        close(g[2],1.0);
        close(run(Dynamics::Compressor {ratio:2.0})[2],0.31622776601683794);
        let mode = Dynamics::DeEsser {ratio:2.0,hz:6000.0};
        close(dynamics(&audio([1.0,-1.0].repeat(128)),mode,-20.0,0.0,0.0).unwrap().samples[254],0.31622776601683794);
        close(dynamics(&audio(vec![1.0;256]),mode,-20.0,0.0,0.0).unwrap().samples[254],1.0);
    }

    #[test]
    fn routing() {
        let a = audio(vec![1.0;4]);
        let b = audio(vec![0.0;4]);
        assert_eq!(fade(&a,0.0,1.0).unwrap().samples,[0.0,1.0/3.0,2.0/3.0,1.0]);
        assert_eq!(mix(&a,&a,1.0,-1.0).unwrap(),b);
        assert_eq!(crossfade(&a,&b,3).unwrap().samples,[1.0,1.0,0.5,0.0,0.0]);
        assert_eq!(delay(&a,2,0.0,1.0).unwrap().samples,[0.0,0.0,1.0,1.0,1.0,1.0]);
        assert_eq!(pan(&a,1.0).unwrap().samples,[0.0,1.0].repeat(4));
        assert!(delay(&a,usize::MAX,1.0,1.0).is_err());
        let mut c = audio(vec![0.0,0.0,1.0,8.0,0.0,0.0]);
        c.channels = 6;
        assert_eq!(stereo(&c).unwrap().samples,[FRAC_1_SQRT_2;2]);
        c.channels = 8;
        c.samples.extend([1.0,0.0]);
        close(stereo(&c).unwrap().samples[0],FRAC_1_SQRT_2+0.5);
        assert_eq!(join(&split(&c).unwrap()).unwrap(),c);
    }
}
