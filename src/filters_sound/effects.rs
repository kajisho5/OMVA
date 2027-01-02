//! Interleaved PCM effects. View starts at rest, Processor carries state across blocks.
use super::{Arg,Spec,Config};
use std::collections::VecDeque;
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn unit(x:f64) -> bool { (0.0..=1.).contains(&x) }

#[derive(Clone,Copy)]
pub struct View<'a> { rate:u32,ch:usize,p:&'a [f64] }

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

// How far the delay swings, and how much of the result is heard. A vibrato
// with a part of the dry sound would be a flanger.
fn shares(kind:Modulation,lfo:f64,depth:f64) -> (f64,f64) {
    if matches!(kind,Modulation::Vibrato) { (lfo*depth,1.) } else { (lfo,depth) }
}

fn modulated(kind:Modulation,x:f64,phase:f64,lfo:f64,state:&mut [[f64;2];4],
             delayed:impl Fn(f64)->f64) -> f64 {
    match kind {
        Modulation::Phaser => {
            let a = 0.1+0.8*lfo;
            let mut v = x;
            for pair in state {
                let y = pair[0]+a*(pair[1]-v);
                *pair = [v,y];
                v = y;
            }
            (v+x)*0.5
        }
        Modulation::Tremolo => x*lfo,
        Modulation::Flanger => 0.5*(x+delayed(0.5+4.*lfo)),
        Modulation::Vibrato => delayed(6.*lfo),
        Modulation::Chorus => (x+delayed(15.+6.*lfo)+delayed(24.+3.*math::sin_pi(phase*1.3)))/3.,
    }
}

fn deemphasis(rate:u32) -> ([f64;3],[f64;2]) {
    let u = 2.*rate as f64*15e-6;
    let v = 2.*rate as f64*50e-6;
    ([(1.+u)/(1.+v),(1.-u)/(1.+v),0.],[(1.-v)/(1.+v),0.])
}

fn pole(hz:f64,rate:u32) -> f64 {
    1.-math::exp2(-std::f64::consts::TAU*std::f64::consts::LOG2_E*hz/rate as f64)
}

impl<'a> View<'a> {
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
            let (lfo,mix) = shares(kind,0.5+0.5*math::sin_pi(phase),depth);
            let delayed = |ms| self.delayed(i,ms*self.rate as f64/1000.);
            let wet = modulated(kind,x,phase,lfo,&mut states[i%self.ch],delayed);
            out.push(blend(x,wet,mix));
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
        let (b,a) = deemphasis(self.rate);
        self.iir(b,a)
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
        let a = pole(crossover,self.rate);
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

impl View<'_> {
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
        let (a,b) = (pole(700.,self.rate),pole(120.,self.rate));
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
        let a = View::new(48000,2,&pcm).unwrap();
        assert_eq!(a.stereo(Stereo::Width(1.)).unwrap(),pcm);
        let flat = Compressor {threshold_db:-20.,ratio:1.};
        assert_eq!(a.multiband(1200.,flat,flat).unwrap(),pcm);
        assert!(a.multiband(24000.,flat,flat).is_err());
        assert!(View::new(48000,1,&pcm).unwrap().stereo(Stereo::Width(1.)).is_err());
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
        let input = View::new(8000,1,&pcm).unwrap();
        let wet = input.modulate(Modulation::Vibrato,0.,1.).unwrap();
        assert_eq!(wet[24],pcm[0]);
        assert_eq!(wet[0],0.);
        assert_eq!(input.modulate(Modulation::Vibrato,1.,0.).unwrap(),pcm);
        assert!(input.modulate(Modulation::Vibrato,101.,0.).is_err());
        assert_eq!(input.modulate(Modulation::Tremolo,0.,0.5).unwrap()[40],0.75);
    }
}

pub(super) fn register(out:&mut Vec<Spec>) {
    let fraction = |name,default| Arg::real(name,0.,1.,default,"fraction");
    let freq = |name| Arg::real(name,1.,96000.,1000.,"Hz below Nyquist");
    let threshold = |name| Arg::real(name,-120.,0.,-20.,"dBFS");
    let ratio = |name| Arg::real(name,1.,100.,4.,"input dB per output dB");
    let level = || Arg::real("limit",1e-6,64.,1.,"linear amplitude");
    for (name,description) in [
        ("phaser","Mix a sweep through four allpass sections into each channel."),
        ("flanger","Mix a sinusoidally varying short delay into each channel."),
        ("chorus","Mix two independently modulated delays into each channel."),
        ("tremolo","Modulate amplitude with a sinusoidal oscillator."),
        ("vibrato","Vary pitch with a sinusoidally modulated delay."),
    ] {
        out.push(Spec::new(name,description,1,vec![Arg::real("hz",0.,100.,1.,"Hz"),fraction("depth",0.5)]));
    }
    out.push(Spec::new("echo","Feed delayed output back into each channel and trim to input duration.",1,vec![
        Arg::int("frames",1,1<<23,1,"sample frames"),Arg::real("feedback",-1f64.next_down(),1f64.next_down(),0.5,"gain")]));
    out.push(Spec::new("fir","Convolve each channel with the supplied impulse, including its tail.",1,vec![
        Arg::text("taps","1 to 262144 whitespace-separated values in [-64,64]","1","gain")]));
    let b = |name,default| Arg::real(name,-64.,64.,default,"coefficient");
    out.push(Spec::new("iir","Apply a biquad with denominator 1 + a1 z^-1 + a2 z^-2. Require |a2| < 1 and |a1| < 1 + a2.",1,vec![
        b("b0",1.),b("b1",0.),b("b2",0.),Arg::real("a1",-2.,2.,0.,"coefficient"),Arg::real("a2",-1.,1.,0.,"coefficient")]));
    out.push(Spec::new("deemphasis","Apply the 50/15 microsecond CD playback response.",1,vec![]));
    out.push(Spec::new("graphic","Cascade peaking equalizer bands in the supplied order.",1,vec![
        Arg::text("bands","1 to 32 whitespace-separated triples, 1 <= frequency < Nyquist, 0.05 <= Q <= 100, -48 <= gain <= 48",
                  "1000 1 0","Hz Q dB")]));
    out.push(Spec::new("dynamic","Blend a peaking equalizer according to the linked peak envelope.",1,vec![
        freq("hz"),Arg::real("q",0.05,100.,1.,"Q"),Arg::real("db",-48.,48.,-6.,"dB"),
        Arg::real("threshold",0.,1.,0.25,"linear amplitude")]));
    out.push(Spec::new("sidechain","Compress stream 1 using the linked peak of synchronized stream 2.",2,vec![
        threshold("threshold_db"),ratio("ratio")]));
    out.push(Spec::new("multiband","Compress low and high bands independently in each channel.",1,vec![
        freq("crossover"),threshold("low_db"),ratio("low_ratio"),threshold("high_db"),ratio("high_ratio")]));
    out.push(Spec::new("width","Scale the side signal of each adjacent pair. Leave an unpaired channel unchanged.",1,vec![
        Arg::real("width",0.,4.,1.,"ratio")]));
    out.push(Spec::new("headphones","Crossfeed low frequencies within adjacent pairs. Treat an unpaired channel as dual mono.",1,vec![
        fraction("mix",0.25)]));
    out.push(Spec::new("surround","Upmix only the first pair or duplicated mono to L R C LFE LS RS. Exclude later channels.",1,vec![]));
    out.push(Spec::new("soft_clip","Compress each sample x to x / (1 + |x|).",1,vec![]));
    out.push(Spec::new("excite","Add DC-blocked quadratic harmonics from first differences.",1,vec![fraction("amount",0.1)]));
    out.push(Spec::new("declip","Interpolate short clipped runs bounded by clean samples on both sides.",1,vec![
        level(),Arg::int("max_run",1,1<<23,16,"sample frames")]));
    out.push(Spec::new("declick","Replace isolated outliers by the mean of their two neighbours.",1,vec![level()]));
}

fn coefficients(c:&Config) -> ([f64;3],[f64;2]) {
    ([c.f("b0"),c.f("b1"),c.f("b2")],[c.f("a1"),c.f("a2")])
}

fn values(text:&str,max:usize,reason:&str) -> R<Vec<f64>> {
    let mut list = Vec::new();
    for token in text.split_ascii_whitespace() {
        let value:f64 = token.parse().map_err(|_| bad(reason))?;
        if !value.is_finite() || list.len()==max { return Err(bad(reason)); }
        list.push(value);
    }
    if list.is_empty() { return Err(bad(reason)); }
    Ok(list)
}

fn taps(c:&Config) -> R<Vec<f64>> {
    let reason = "use 1 to 262144 FIR coefficients in [-64,64], e.g. taps=1 0.5";
    let list = values(c.s("taps"),262144,reason)?;
    if list.iter().any(|v| v.abs()>64.) { return Err(bad(reason)); }
    Ok(list)
}

fn bands(c:&Config,rate:u32) -> R<Vec<Band>> {
    let reason = "use 1 to 32 triples of Hz below Nyquist, Q in [0.05,100] and dB in [-48,48], e.g. bands=1000 1 0";
    let list = values(c.s("bands"),96,reason)?;
    if !list.len().is_multiple_of(3) { return Err(bad(reason)); }
    list.chunks_exact(3).map(|v| {
        let band = Band {hz:v[0],q:v[1],db:v[2]};
        if !band.valid(rate) { return Err(bad(reason)); }
        Ok(band)
    }).collect()
}

fn frequency(c:&Config,rate:u32) -> R<f64> {
    let name = if c.name=="dynamic" { "hz" } else { "crossover" };
    let hz = c.f(name);
    if hz>=rate as f64/2. {
        return Err(bad(&format!("use {name} below {} Hz for {rate} Hz audio",rate as f64/2.)));
    }
    Ok(hz)
}

pub(super) fn validate(c:&Config) -> R<()> {
    match c.name.as_str() {
        "iir" => {
            let (_,a) = coefficients(c);
            if a[1].abs()>=1. || a[0].abs()>=1.+a[1] {
                return Err(bad("unstable IIR, use |a2| < 1 and |a1| < 1 + a2, e.g. a1=0 a2=0"));
            }
        }
        "graphic" => { bands(c,192000)?; }
        "dynamic"|"multiband" => { frequency(c,192000)?; }
        "fir" => { taps(c)?; }
        _ => {}
    }
    Ok(())
}

struct Section {
    coeff:([f64;3],[f64;2]),
    memory:[[f64;2];8],
}

impl Section {
    fn new(coeff:([f64;3],[f64;2])) -> Self {
        Self {coeff,memory:[[0.;2];8]}
    }
}

struct Envelope { threshold:f64,peak:f64,release:f64 }

enum Effect {
    Copy,
    Modulate(Modulation,f64,f64,Vec<[[f64;2];4]>),
    Echo(usize,f64),
    Fir(Vec<f64>),
    Cascade(Vec<Section>,Option<Envelope>),
    Sidechain(Compressor),
    Multiband(f64,Compressor,Compressor,[f64;8]),
    Stereo(Stereo,f64,[f64;8]),
    SoftClip,
    Excite(f64,[f64;8],[f64;8]),
    Declip(f64,usize,[usize;8],[f64;8]),
    Declick(f64),
}

pub(super) struct Processor {
    rate:u32,
    ch:usize,
    frames:u64,
    effect:Effect,
    history:VecDeque<f64>,
}

impl Processor {
    pub fn new(c:&Config,rate:u32,channels:usize) -> R<Self> {
        if !(8000..=192000).contains(&rate) || !(1..=8).contains(&channels) {
            return Err(unsupported("unsupported_format","use 8–192 kHz and 1–8 channels for effects"));
        }
        let compressor = |threshold,ratio| Compressor {threshold_db:c.f(threshold),ratio:c.f(ratio)};
        let single = |coeff| Effect::Cascade(vec![Section::new(coeff)],None);
        let effect = match c.name.as_str() {
            "phaser"|"flanger"|"chorus"|"tremolo"|"vibrato" => {
                let kind = match c.name.as_str() {
                    "phaser" => Modulation::Phaser,
                    "flanger" => Modulation::Flanger,
                    "chorus" => Modulation::Chorus,
                    "tremolo" => Modulation::Tremolo,
                    _ => Modulation::Vibrato,
                };
                if c.f("depth")==0. { Effect::Copy }
                else { Effect::Modulate(kind,c.f("hz"),c.f("depth"),vec![[[0.;2];4];channels]) }
            }
            "echo" => Effect::Echo(c.i("frames")*channels,c.f("feedback")),
            "fir" => Effect::Fir(taps(c)?),
            "iir" => single(coefficients(c)),
            "deemphasis" => single(deemphasis(rate)),
            "graphic" => Effect::Cascade(bands(c,rate)?.into_iter()
                .map(|b| Section::new(b.coefficients(rate))).collect(),None),
            "dynamic" => {
                let band = Band {hz:frequency(c,rate)?,q:c.f("q"),db:c.f("db")};
                let env = Envelope {threshold:c.f("threshold"),peak:0.,release:math::exp2(-20./rate as f64)};
                Effect::Cascade(vec![Section::new(band.coefficients(rate))],Some(env))
            }
            "sidechain" => Effect::Sidechain(compressor("threshold_db","ratio")),
            "multiband" => {
                let a = pole(frequency(c,rate)?,rate);
                let low = compressor("low_db","low_ratio");
                let high = compressor("high_db","high_ratio");
                if low.ratio==1. && high.ratio==1. { Effect::Copy }
                else { Effect::Multiband(a,low,high,[0.;8]) }
            }
            "width" if c.f("width")==1. => Effect::Copy,
            "width" => Effect::Stereo(Stereo::Width(c.f("width")),0.,[0.;8]),
            "headphones" if c.f("mix")==0. => Effect::Copy,
            "headphones" => Effect::Stereo(Stereo::Headphones(c.f("mix")),pole(700.,rate),[0.;8]),
            "surround" => Effect::Stereo(Stereo::Surround,pole(120.,rate),[0.;8]),
            "soft_clip" => Effect::SoftClip,
            "excite" => Effect::Excite(c.f("amount"),[0.;8],[0.;8]),
            "declip" => Effect::Declip(c.f("limit"),c.i("max_run"),[0;8],[0.;8]),
            "declick" => Effect::Declick(c.f("limit")),
            _ => return Err(bad("unknown audio effect, choose a name from the catalog")),
        };
        Ok(Self {rate,ch:channels,frames:0,effect,history:VecDeque::new()})
    }

    pub fn channels(&self) -> usize {
        if matches!(self.effect,Effect::Stereo(Stereo::Surround,..)) { 6 } else { self.ch }
    }

    pub fn process(&mut self,input:&[f64],side:&[f64],last:bool) -> R<Vec<f64>> {
        let ch = self.ch;
        let start = self.frames;
        let count = input.len()/ch;
        if !input.len().is_multiple_of(ch) || last && !input.is_empty() {
            return Err(bad("supply complete sample frames and flush with an empty block"));
        }
        let expected = if matches!(self.effect,Effect::Sidechain(_)) { input.len() } else { 0 };
        if side.len()!=expected { return Err(bad("supply a matching detector block only for sidechain")); }
        self.frames = start.checked_add(count as u64).ok_or_else(|| bad("effect frame counter overflow"))?;
        let rate = self.rate;
        let capacity = count.checked_mul(self.channels()).ok_or_else(|| bad("effect output length overflow"))?;
        let mut out = Vec::new();
        if !matches!(self.effect,Effect::SoftClip|Effect::Sidechain(_)) { out.reserve(capacity); }
        let q = &mut self.history;
        let view = View {rate,ch,p:input};
        match &mut self.effect {
            Effect::Copy => out.extend_from_slice(input),
            Effect::SoftClip => out = view.soft_clip(),
            Effect::Sidechain(curve) => out = view.sidechain(View {rate,ch,p:side},*curve)?,
            Effect::Modulate(kind,hz,depth,states) => {
                // The longest chorus delay is 27 ms. Keep its two interpolation points.
                let window = (27*rate as usize/1000+2)*ch;
                for (i,frame) in input.chunks_exact(ch).enumerate() {
                    let phase = 2. * *hz*(start+i as u64) as f64/rate as f64;
                    let (lfo,mix) = shares(*kind,0.5+0.5*math::sin_pi(phase),*depth);
                    if matches!(kind,Modulation::Chorus|Modulation::Vibrato|Modulation::Flanger) {
                        if q.len()==window { q.drain(..ch); }
                        q.extend(frame);
                    }
                    for (k,&x) in frame.iter().enumerate() {
                        let delayed = |ms:f64| {
                            let delay = ms*rate as f64/1000.;
                            let n = delay as usize;
                            let f = delay-n as f64;
                            let read = |j:usize| q.len().checked_sub((j+1)*ch).map_or(0.,|p| q[p+k]);
                            (1.-f)*read(n)+f*read(n+1)
                        };
                        let wet = modulated(*kind,x,phase,lfo,&mut states[k],delayed);
                        out.push(blend(x,wet,mix));
                    }
                }
            }
            Effect::Echo(offset,feedback) => {
                for &x in input {
                    let mut y = x;
                    if q.len()==*offset {
                        if let Some(prev) = q.pop_front() { y += *feedback*prev; }
                    }
                    q.push_back(y);
                    out.push(y);
                }
            }
            Effect::Fir(taps) => {
                for frame in input.chunks_exact(ch) {
                    if q.len()==taps.len()*ch { q.drain(..ch); }
                    q.extend(frame);
                    convolve(q,ch,taps,&mut out);
                }
                if last && !q.is_empty() {
                    for shift in 1..taps.len() { convolve(q,ch,&taps[shift..],&mut out); }
                }
            }
            Effect::Cascade(sections,env) => {
                out.extend_from_slice(input);
                for section_state in sections {
                    for (i,x) in out.iter_mut().enumerate() {
                        let state = &mut section_state.memory[i%ch];
                        *x = section(*x,state,section_state.coeff);
                        if !x.is_finite() || !state[0].is_finite() || !state[1].is_finite() {
                            return Err(bad("equalizer overflow, reduce gain"));
                        }
                    }
                }
                if let Some(env) = env {
                    for (dry,wet) in input.chunks_exact(ch).zip(out.chunks_exact_mut(ch)) {
                        env.peak = dry.iter().fold(env.peak*env.release,|m,x| m.max(x.abs()));
                        let mix = ((env.peak-env.threshold)*4.).clamp(0.,1.);
                        for (x,&v) in wet.iter_mut().zip(dry) { *x = blend(v,*x,mix); }
                    }
                }
            }
            Effect::Multiband(a,low,high,history) => {
                for (i,&x) in input.iter().enumerate() {
                    let y = &mut history[i%ch];
                    *y += *a*(x-*y);
                    let z = x-*y;
                    out.push(*y*low.gain(y.abs())+z*high.gain(z.abs()));
                }
            }
            Effect::Stereo(op,a,history) => {
                for frame in input.chunks_exact(ch) {
                    if let Stereo::Surround = op {
                        let (l,r) = (frame[0],frame.get(1).copied().unwrap_or(frame[0]));
                        let (mid,side) = ((l+r)/2.,(l-r)/2.);
                        history[0] += *a*(mid-history[0]);
                        out.extend([l,r,mid,history[0],side,-side]);
                    } else if let Stereo::Width(w) = op {
                        for pair in frame.chunks(2) {
                            if let [l,r] = pair {
                                let (mid,side) = ((l+r)/2.,(l-r)/2.);
                                out.extend([mid+*w*side,mid-*w*side]);
                            } else { out.push(pair[0]); }
                        }
                    } else if let Stereo::Headphones(mix) = op {
                        for (k,&x) in frame.iter().enumerate() { history[k] += *a*(x-history[k]); }
                        for (k,&x) in frame.iter().enumerate() {
                            let other = (k^1).min(ch-1);
                            out.push((x+*mix*history[other])/(1.+*mix));
                        }
                    }
                }
            }
            Effect::Excite(amount,previous,energy) => {
                for (i,frame) in input.chunks_exact(ch).enumerate() {
                    for (k,&x) in frame.iter().enumerate() {
                        if start==0 && i==0 { out.push(x); }
                        else {
                            let delta = x-previous[k];
                            let e = delta*delta;
                            out.push(x+*amount*(e-energy[k]));
                            energy[k] = e;
                        }
                        previous[k] = x;
                    }
                }
            }
            Effect::Declick(limit) => {
                // Keep the original neighbours even if a click was corrected.
                for frame in input.chunks_exact(ch) {
                    if q.is_empty() { out.extend_from_slice(frame); }
                    else if q.len()==2*ch {
                        for (k,&b) in frame.iter().enumerate() {
                            let (a,x) = (q[k],q[ch+k]);
                            let mid = (a+b)/2.;
                            out.push(if (a-b).abs()<*limit && (x-mid).abs()>=*limit { mid } else { x });
                        }
                        q.drain(..ch);
                    }
                    q.extend(frame);
                }
                if last && q.len()==2*ch { out.extend(q.drain(ch..)); }
            }
            Effect::Declip(limit,max_run,runs,previous) => {
                let damage = |at,k| unsupported("unsupported_format",&format!(
                    "unrecoverable clip at frame {at}, channel {k}. Supply clean endpoints and check limit and max_run"));
                for (i,frame) in input.chunks_exact(ch).enumerate() {
                    if q.is_empty() && frame.iter().all(|x| x.abs()<*limit) {
                        previous[..ch].copy_from_slice(frame);
                        out.extend_from_slice(frame);
                        continue;
                    }
                    let pos = start+i as u64;
                    for (k,&x) in frame.iter().enumerate() {
                        let n = runs[k];
                        if x.abs()>=*limit {
                            if pos==0 || n>=*max_run { return Err(damage(pos-n as u64,k)); }
                            runs[k] += 1;
                        } else {
                            let a = previous[k];
                            let first = q.len()-n*ch;
                            for j in 0..n {
                                q[first+j*ch+k] = a+(x-a)*(j+1) as f64/(n+1) as f64;
                            }
                            previous[k] = x;
                            runs[k] = 0;
                        }
                    }
                    // Only the longest still-open run can hold back earlier channels.
                    q.extend(frame);
                    let pending = runs.iter().copied().max().unwrap_or(0)*ch;
                    out.extend(q.drain(..q.len()-pending));
                }
                if last {
                    if let Some(k) = runs.iter().position(|&n| n>0) {
                        return Err(damage(start-runs[k] as u64,k));
                    }
                }
            }
        }
        if out.iter().any(|x| !x.is_finite()) { return Err(bad("audio effect overflow, reduce input gain")); }
        Ok(out)
    }
}

// Accumulate from the newest input towards the oldest in tap order. At
// end-of-stream the first taps fall beyond the input and contribute nothing.
fn convolve(history:&VecDeque<f64>,ch:usize,taps:&[f64],out:&mut Vec<f64>) {
    let mut sum = [0.;8];
    for (j,&tap) in taps.iter().take(history.len()/ch).enumerate() {
        let pos = history.len()-(j+1)*ch;
        for k in 0..ch { sum[k] += tap*history[pos+k]; }
    }
    out.extend_from_slice(&sum[..ch]);
}

#[cfg(test)]
mod streaming {
    use super::*;

    fn check(name:&str,args:&[(&str,&str)],view:View<'_>,expected:&[f64]) {
        let cfg = Config::new(name,args).unwrap();
        for step in [1,1024,view.p.len()/view.ch] {
            let mut proc = Processor::new(&cfg,view.rate,view.ch).unwrap();
            let mut y = Vec::new();
            for x in view.p.chunks(view.ch*step) {
                let side = if name=="sidechain" { x } else { &[] };
                y.extend(proc.process(x,side,false).unwrap());
            }
            y.extend(proc.process(&[],&[],true).unwrap());
            assert_eq!(y.len(),expected.len(),"{name} at {step}");
            for (i,(a,b)) in y.iter().zip(expected).enumerate() {
                assert_eq!(a.to_bits(),b.to_bits(),"{name} at {step}, sample {i}");
            }
        }
    }

    #[test]
    fn blocks_match_fresh_view_including_tails() {
        let pcm:Vec<_> = (0..4102).map(|n| ((n*89)%101) as f64/100.-0.5).collect();
        let v = View::new(8000,2,&pcm).unwrap();
        for (name,kind) in [
            ("phaser",Modulation::Phaser),("tremolo",Modulation::Tremolo),
            ("vibrato",Modulation::Vibrato),("chorus",Modulation::Chorus),("flanger",Modulation::Flanger)
        ] {
            check(name,&[],v,&v.modulate(kind,1.,0.5).unwrap());
        }
        check("echo",&[("frames","13")],v,&v.echo(13,0.5).unwrap());
        check("fir",&[("taps","1 0.2 -0.3")],v,&v.fir(&[1.,0.2,-0.3]).unwrap());
        check("iir",&[("a1","0.4"),("a2","0.1")],v,&v.iir([1.,0.,0.],[0.4,0.1]).unwrap());
        check("deemphasis",&[],v,&v.deemphasis().unwrap());
        let b = Band {hz:1000.,q:1.,db:-6.};
        check("graphic",&[("bands","1000 1 -6 330 2 3")],v,&v.graphic(&[b,Band{hz:330.,q:2.,db:3.}]).unwrap());
        check("dynamic",&[],v,&v.dynamic(b,0.25).unwrap());
        let curve = Compressor {threshold_db:-20.,ratio:4.};
        check("sidechain",&[],v,&v.sidechain(v,curve).unwrap());
        check("multiband",&[],v,&v.multiband(1000.,curve,curve).unwrap());
        check("width",&[("width","1.3")],v,&v.stereo(Stereo::Width(1.3)).unwrap());
        check("headphones",&[],v,&v.stereo(Stereo::Headphones(0.25)).unwrap());
        check("surround",&[],v,&v.stereo(Stereo::Surround).unwrap());
        check("soft_clip",&[],v,&v.soft_clip());
        check("excite",&[],v,&v.excite(0.1).unwrap());
        check("declick",&[("limit","0.25")],v,&v.declick(0.25).unwrap());
        let one = View::new(8000,1,&[0.75]).unwrap();
        check("fir",&[("taps","1 0.2 -0.3")],one,&one.fir(&[1.,0.2,-0.3]).unwrap());
        check("declick",&[],one,one.p);
    }

    #[test]
    fn overlapping_clips_wait_for_both_channels() {
        let pcm = [0.,0.1,1.,0.,-1.,1.,0.5,-1.,0.2,1.,0.,0.3];
        let v = View::new(8000,2,&pcm).unwrap();
        check("declip",&[],v,&v.declip(1.,16).unwrap());
        let cfg = Config::new("declip",&[("max_run","2")]).unwrap();
        let mut proc = Processor::new(&cfg,8000,2).unwrap();
        assert!(proc.process(&pcm,&[],false).is_err());
        let mut proc = Processor::new(&cfg,8000,2).unwrap();
        proc.process(&pcm[..6],&[],false).unwrap();
        assert!(proc.process(&[],&[],true).is_err());
    }
}
