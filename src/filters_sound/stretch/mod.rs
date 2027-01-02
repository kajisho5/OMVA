use super::{Audio,bad,limit,MAX,Arg,Spec,Config};
use crate::R;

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
        let start = best_match(&out[j*ch..(j+overlap)*ch],&a.samples,ch,centre,hop,n-length);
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
    let mut out = vec![0.0;a.samples.len()];
    for (i,p) in out.chunks_exact_mut(a.channels).enumerate() {
        resample(p,&longer.samples,0,i as f64*factor,factor);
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
    if noise.frames()<N { return Err(bad("noise profile needs at least 64 frames")); }
    if strength==0.0 { return Ok(a.clone()); }
    let basis = basis();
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
    let mut gain = Gain::new(a.rate,a.channels,target,max_gain,release_ms);
    a.output(gain.process(&a.samples),a.channels)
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

pub(super) fn register(out:&mut Vec<Spec>) {
    out.push(Spec::new("tempo","Change speed at constant pitch. Output frames round to input frames divided by speed, with a minimum of one.",1,vec![
        Arg::real("speed",0.25,4.0,1.0,"ratio")]));
    out.push(Spec::new("pitch","Shift pitch at constant duration.",1,vec![
        Arg::real("factor",0.25,4.0,1.0,"frequency ratio")]));
    out.push(Spec::new("denoise","Suppress noise with a running power estimate from a synchronized noise-only second stream.",2,vec![
        Arg::real("strength",0.0,4.0,1.0,"power ratio")]));
    out.push(Spec::new("auto_gain","Control linked peaks with instant attack and exponential release.",1,vec![
        Arg::real("target",0.00001,1.0,0.9,"full scale"),
        Arg::real("max_gain",1.0,1000.0,16.0,"ratio"),
        Arg::real("release_ms",1.0,60000.0,100.0,"ms")]));
}

pub(super) fn validate(_: &Config) -> R<()> { Ok(()) }

pub(super) struct Processor(Mode);

enum Mode {
    Copy,
    Tempo(Tempo),
    Pitch(Pitch),
    Noise(Noise),
    Gain(Gain),
}

impl Processor {
    pub fn new(c:&Config,rate:u32,channels:usize) -> R<Self> {
        Ok(Self(match c.name.as_str() {
            "tempo" if c.f("speed")==1.0 => Mode::Copy,
            "tempo" => Mode::Tempo(Tempo::new(rate,channels,c.f("speed"))),
            "pitch" if c.f("factor")==1.0 => Mode::Copy,
            "pitch" => Mode::Pitch(Pitch::new(rate,channels,c.f("factor"))),
            "denoise" if c.f("strength")==0.0 => Mode::Copy,
            "denoise" => Mode::Noise(Noise::new(channels,c.f("strength"))),
            "auto_gain" => Mode::Gain(Gain::new(rate,channels,c.f("target"),c.f("max_gain"),c.f("release_ms"))),
            _ => return Err(bad("unknown stretch operation")),
        }))
    }

    pub fn process(&mut self,input:&[f64],side:&[f64],last:bool) -> R<Vec<f64>> {
        if input.iter().chain(side).any(|v| v.abs()>1e6) {
            return Err(limit("audio exceeds processing headroom"));
        }
        match &mut self.0 {
            Mode::Copy => Ok(input.to_vec()),
            Mode::Tempo(t) => {
                let mut out = Vec::new();
                t.process(input,last,&mut out)?;
                Ok(out)
            }
            Mode::Pitch(p) => p.process(input,last),
            Mode::Noise(d) => d.process(input,side,last),
            Mode::Gain(g) => Ok(g.process(input)),
        }
    }
}

struct Gain {
    ch:usize,
    target:f64,
    floor:f64,
    decay:f64,
    envelope:f64,
}

impl Gain {
    fn new(rate:u32,ch:usize,target:f64,max_gain:f64,release_ms:f64) -> Self {
        let decay = exp2(-1000.0*LOG2_E/(release_ms*f64::from(rate)));
        let floor = target/max_gain;
        Self { ch,target,floor,decay,envelope:floor }
    }

    fn process(&mut self,input:&[f64]) -> Vec<f64> {
        let mut out = input.to_vec();
        for p in out.chunks_exact_mut(self.ch) {
            let released = (self.envelope*self.decay).max(self.floor);
            self.envelope = p.iter().fold(released,|m,x| m.max(x.abs()));
            for x in p { *x *= self.target/self.envelope; }
        }
        out
    }
}

fn best_match(tail:&[f64],samples:&[f64],ch:usize,centre:usize,hop:usize,last:usize) -> usize {
    let lo = centre.saturating_sub(hop/2);
    let hi = (centre+hop/2).min(last);
    let overlap = tail.len()/ch;
    let stride = (overlap/128).max(1);
    let mut start = centre;
    let mut best = f64::INFINITY;
    for k in lo..=hi {
        let mut error = 0.0;
        for i in (0..overlap).step_by(stride) {
            for c in 0..ch {
                let d = tail[i*ch+c]-samples[(k+i)*ch+c];
                error += d*d;
            }
            if error>best { break; }
        }
        if error<best || (error==best && k.abs_diff(centre)<start.abs_diff(centre)) {
            best = error;
            start = k;
        }
    }
    start
}

struct Tempo {
    ch:usize,
    hop:usize,
    speed:f64,
    // Positions are absolute frame counts. Only the samples in the search
    // region and the previous window's unfinished half survive a call.
    base:u64,
    seen:u64,
    emitted:u64,
    samples:Vec<f64>,
    tail:Vec<f64>,
}

impl Tempo {
    fn new(rate:u32,ch:usize,speed:f64) -> Self {
        Self { ch,hop:rate as usize/100,speed,base:0,seen:0,emitted:0,samples:Vec::new(),tail:Vec::new() }
    }

    fn centre(&self) -> u64 {
        (self.emitted as f64*self.speed).round() as u64
    }

    fn process(&mut self,input:&[f64],last:bool,out:&mut Vec<f64>) -> R<()> {
        let ch = self.ch;
        // Leave room for a factor of four in the floating point time axis.
        self.seen = self.seen.checked_add((input.len()/ch) as u64).filter(|&n| n<=1<<50)
            .ok_or_else(|| limit("stretch duration exceeds time precision"))?;
        self.samples.extend_from_slice(input);
        if self.seen==0 { return Ok(()); }
        if self.seen < (4*self.hop) as u64 {
            if !last { return Ok(()); }
            self.hop = (self.seen as usize/4).max(1);
            if self.seen==1 { self.samples.extend_from_within(..ch); }
        }
        let h = self.hop as u64;
        let size = ((self.seen as f64/self.speed).round() as u64).max(1);
        let n = self.samples.len()/ch;
        while self.emitted < size {
            // Wait for both the full overlap and every candidate window. A
            // short read must never cause the end-of-signal clamp to move.
            if !last && (size-self.emitted < 2*h || self.centre()+h/2+2*h>self.seen) {
                break;
            }
            let length = (size-self.emitted).min(2*h) as usize;
            let overlap = length.min(self.hop);
            let start = if self.emitted==0 {
                out.extend_from_slice(&self.samples[..overlap*ch]);
                0
            } else {
                let centre = ((self.centre()-self.base) as usize).min(n-length);
                let start = best_match(&self.tail,&self.samples,ch,centre,self.hop,n-length);
                for i in 0..overlap {
                    let gain = 0.5-0.5*cos_pi((i as f64+0.5)/self.hop as f64);
                    for c in 0..ch {
                        let old = self.tail[i*ch+c];
                        out.push(old+(self.samples[(start+i)*ch+c]-old)*gain);
                    }
                }
                start
            };
            self.tail.clear();
            self.tail.extend_from_slice(&self.samples[(start+overlap)*ch..(start+length)*ch]);
            self.emitted += overlap as u64;
        }
        if !last {
            let keep = self.centre().min(self.seen-2*h).saturating_sub(h/2);
            self.samples.drain(..(keep-self.base) as usize*ch);
            self.base = keep;
        }
        Ok(())
    }
}

fn resample(frame:&mut [f64],samples:&[f64],base:u64,t:f64,factor:f64) {
    let ch = frame.len();
    let cut = 0.95/factor.max(1.0);
    let mut total = 0.0;
    for j in -31..=32 {
        let at = t as i64+j;
        let d = at as f64-t;
        let tap = if d==0.0 { cut } else { sin_pi(cut*d)/(PI*d) }*(0.5+0.5*cos_pi(d/32.0));
        let offset = (at-base as i64).clamp(0,(samples.len()/ch) as i64-1) as usize*ch;
        for (c,v) in frame.iter_mut().enumerate() { *v += tap*samples[offset+c]; }
        total += tap;
    }
    for v in frame { *v /= total; }
}

struct Pitch {
    tempo:Tempo,
    factor:f64,
    base:u64,
    next:u64,
    samples:Vec<f64>,
}

impl Pitch {
    fn new(rate:u32,ch:usize,factor:f64) -> Self {
        Self { tempo:Tempo::new(rate,ch,1.0/factor),factor,base:0,next:0,samples:Vec::new() }
    }

    fn process(&mut self,input:&[f64],last:bool) -> R<Vec<f64>> {
        let ch = self.tempo.ch;
        self.tempo.process(input,last,&mut self.samples)?;
        let mut out = Vec::new();
        while self.next < self.tempo.seen {
            let t = self.next as f64*self.factor;
            if !last && t as u64+32 >= self.tempo.emitted { break; }
            let pos = out.len();
            out.resize(pos+ch,0.0);
            resample(&mut out[pos..],&self.samples,self.base,t,self.factor);
            self.next += 1;
        }
        let keep = ((self.next as f64*self.factor) as u64).saturating_sub(31);
        self.samples.drain(..(keep-self.base) as usize*ch);
        self.base = keep;
        Ok(out)
    }
}

const N:usize = 64;
const H:usize = N/2;
type Basis = [[f64;N];N];

fn basis() -> Basis {
    let mut basis = [[0.0;N];N];
    for (k,row) in basis.iter_mut().enumerate() {
        let scale = if k==0 { 0.125 } else { 0.25*FRAC_1_SQRT_2 };
        for (i,v) in row.iter_mut().enumerate() {
            let phase = (i as f64+0.5)/N as f64;
            *v = scale*cos_pi(k as f64*phase)*sin_pi(phase);
        }
    }
    basis
}

struct Noise {
    strength:f64,
    basis:Box<Basis>,
    power:Vec<[f64;N]>,
    count:u64,
    signal:Vec<f64>,
    reference:Vec<f64>,
    sum:Vec<f64>,
}

impl Noise {
    fn new(ch:usize,strength:f64) -> Self {
        Self {
            strength,basis:Box::new(basis()),power:vec![[0.0;N];ch],count:0,
            signal:Vec::new(),reference:Vec::new(),sum:Vec::new(),
        }
    }

    fn process(&mut self,input:&[f64],side:&[f64],last:bool) -> R<Vec<f64>> {
        if input.len()!=side.len() { return Err(bad("denoise needs synchronized noise frames")); }
        self.signal.extend_from_slice(input);
        self.reference.extend_from_slice(side);
        self.sum.resize(self.signal.len(),0.0);
        let ch = self.power.len();
        let mut pos = 0;
        while pos < self.signal.len() {
            let frames = ((self.signal.len()-pos)/ch).min(N);
            if frames<N && !last { break; }
            let first = self.count==0;
            // Update once per complete reference window, regardless of how
            // many samples arrive in each call. Pad only very short profiles.
            let update = frames==N || first;
            if update {
                self.count = self.count.checked_add(1).ok_or_else(|| limit("noise window count overflow"))?;
            }
            for c in 0..ch {
                if update {
                    for (energy,row) in self.power[c].iter_mut().zip(self.basis.iter()) {
                        let x = (0..frames).map(|i| row[i]*self.reference[pos+i*ch+c]).sum::<f64>();
                        *energy += x*x;
                    }
                }
                for start in [H,0] {
                    if start==H && !first { continue; }
                    let end = frames.min(N-start);
                    for (&energy,row) in self.power[c].iter().zip(self.basis.iter()) {
                        let x = (0..end).map(|i| row[start+i]*self.signal[pos+i*ch+c]).sum::<f64>();
                        if x==0.0 { continue; }
                        let variance = energy/self.count as f64;
                        let gain = (1.0-self.strength*variance/(x*x).max(f64::MIN_POSITIVE)).max(0.0);
                        for i in 0..end { self.sum[pos+i*ch+c] += gain*x*row[start+i]; }
                    }
                }
            }
            pos += frames.min(H)*ch;
        }
        self.signal.drain(..pos);
        self.reference.drain(..pos);
        Ok(self.sum.drain(..pos).collect())
    }
}

#[cfg(test)]
mod streaming {
    use super::*;

    fn audio(n:usize) -> Audio {
        let samples = (0..n).flat_map(|i| [sin_pi(i as f64/17.0),((13*i)%37) as f64/37.0]).collect();
        Audio { rate:8001,channels:2,samples }
    }

    fn run(a:&Audio,name:&str,args:&[(&str,&str)],side:&[f64],chunk:usize) -> Vec<f64> {
        let c = Config::new(name,args).unwrap();
        let mut stream = Processor::new(&c,a.rate,a.channels).unwrap();
        let mut out = Vec::new();
        for (i,block) in a.samples.chunks(chunk*a.channels).enumerate() {
            let pos = i*chunk*a.channels;
            let noise = if side.is_empty() { &[] } else { &side[pos..pos+block.len()] };
            out.extend(stream.process(block,noise,false).unwrap());
        }
        out.extend(stream.process(&[],&[],true).unwrap());
        out
    }

    #[test]
    fn streaming_equals_whole_signal() {
        let a = audio(1267);
        for factor in [0.25,0.85,1.0,1.3,4.0] {
            let value = factor.to_string();
            let expected_tempo = tempo(&a,factor).unwrap();
            let expected_pitch = pitch(&a,factor).unwrap();
            for chunk in [1,1024] {
                assert_eq!(run(&a,"tempo",&[("speed",&value)],&[],chunk),expected_tempo.samples);
                assert_eq!(run(&a,"pitch",&[("factor",&value)],&[],chunk),expected_pitch.samples);
            }
        }
        let args = [("target","0.6"),("max_gain","4"),("release_ms","28")];
        assert_eq!(run(&a,"auto_gain",&args,&[],31),auto_gain(&a,0.6,4.0,28.0).unwrap().samples);
    }

    #[test]
    fn causal_noise_profile_and_flush() {
        let a = audio(515);
        let mut noise = a.clone();
        noise.samples.fill(0.05);
        let expected = denoise(&a,&noise,1.0).unwrap();
        let actual = run(&a,"denoise",&[],&noise.samples,17);
        assert_eq!(actual.len(),expected.samples.len());
        assert!(actual.iter().zip(expected.samples).all(|(x,y)| (x-y).abs()<1e-12));
        noise.samples[350..].fill(0.5);
        let changed = run(&a,"denoise",&[],&noise.samples,1);
        assert_eq!(changed,run(&a,"denoise",&[],&noise.samples,512));
        assert_eq!(changed[..128],actual[..128]);
        assert_ne!(changed[700..],actual[700..]);
        assert_eq!(run(&a,"denoise",&[("strength","0")],&noise.samples,17),a.samples);
    }

    #[test]
    fn retained_windows_have_fixed_bounds() {
        let a = audio(513);
        for factor in [0.25,4.0] {
            let mut pitch = Pitch::new(a.rate,a.channels,factor);
            for _ in 0..8 {
                pitch.process(&a.samples,false).unwrap();
                let t = &pitch.tempo;
                assert!(t.samples.len()<=9*t.hop*t.ch);
                assert!(t.tail.len()<=t.hop*t.ch);
                assert!(pitch.samples.len()<=64*t.ch);
            }
        }
        let mut noise = Noise::new(a.channels,1.0);
        for _ in 0..8 {
            noise.process(&a.samples,&a.samples,false).unwrap();
            assert!(noise.signal.len()<N*a.channels);
            assert_eq!(noise.signal.len(),noise.reference.len());
            assert_eq!(noise.signal.len(),noise.sum.len());
        }
    }

    #[test]
    fn short_signals_keep_all_channels() {
        for n in [1usize,2,3,31,32,33,63,64,65,319,320,321] {
            let a = audio(n);
            let noise = vec![0.0;a.samples.len()];
            let clean = run(&a,"denoise",&[],&noise,7);
            assert_eq!(clean.len(),a.samples.len());
            assert!(clean.iter().zip(&a.samples).all(|(x,y)| (x-y).abs()<1e-12));
            for factor in [0.25,4.0] {
                let value = factor.to_string();
                let t = run(&a,"tempo",&[("speed",&value)],&[],11);
                let p = run(&a,"pitch",&[("factor",&value)],&[],11);
                assert_eq!(t.len(),2*((n as f64/factor).round() as usize).max(1));
                assert_eq!(p.len(),a.samples.len());
                assert!(p.iter().chain(&t).all(|x| x.is_finite()));
            }
        }
    }
}
