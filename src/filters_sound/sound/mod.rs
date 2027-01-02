use super::{Audio,bad,limit,MAX,Arg,Spec,Config};
use crate::R;
use std::collections::VecDeque;

use crate::math::{exp2,from_decibels,log10,turn};
use std::f64::consts::{FRAC_1_SQRT_2,LOG2_E};

#[derive(Clone,Copy)]
pub enum Filter { LowPass, HighPass, Peak(f64), LowShelf(f64), HighShelf(f64) }

/// Frequencies in Hz, gains in dB. Each channel starts at rest.
pub fn eq(audio:&Audio,kind:Filter,hz:f64,q:f64) -> R<Audio> {
    audio.validate()?;
    let mut filter = Biquad::new(audio.rate,kind,hz,q)?;
    let mut output = audio.samples.clone();
    for frame in output.chunks_exact_mut(audio.channels) { filter.apply(frame)?; }
    audio.output(output,audio.channels)
}

struct Biquad {
    coefficients:[f64;6],
    memory:[(f64,f64);8],
}

impl Biquad {
    fn new(rate:u32,kind:Filter,hz:f64,q:f64) -> R<Self> {
        let rate = f64::from(rate);
        if !(0.01..rate/2.0).contains(&hz) || !(0.05..=100.0).contains(&q) {
            return Err(bad("invalid filter frequency or Q, use 0.01 Hz up to but excluding half the sample rate and Q in 0.05..100"));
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
        if a0<=a2.abs() || a0+a2<=a1.abs() { return Err(limit("unstable biquad at this precision, use a frequency farther from DC or Nyquist")); }
        Ok(Self { coefficients:[b0,b1,b2,a0,a1,a2],memory:[(0.0,0.0);8] })
    }

    fn apply(&mut self,frame:&mut [f64]) -> R<()> {
        let [b0,b1,b2,a0,a1,a2] = self.coefficients;
        for ((u,v),sample) in self.memory.iter_mut().zip(frame) {
            let x = *sample;
            let y = (b0*x+*u)/a0;
            *u = b1*x-a1*y+*v;
            *v = b2*x-a2*y;
            if !u.is_finite() || !v.is_finite() || !y.is_finite() {
                return Err(bad("biquad overflow, reduce the signal level or EQ gain"));
            }
            *sample = y;
        }
        Ok(())
    }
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
    let mut linked = Linked::new(audio.rate,mode,threshold_db,attack_ms,release_ms)?;
    let mut output = audio.samples.clone();
    for frame in output.chunks_exact_mut(audio.channels) { linked.apply(frame)?; }
    audio.output(output,audio.channels)
}

struct Linked {
    mode:Dynamics,
    threshold_db:f64,
    attack:f64,
    release:f64,
    high:Option<Biquad>,
    floor:f64,
    gain:f64,
}

impl Linked {
    fn new(rate:u32,mode:Dynamics,threshold_db:f64,attack_ms:f64,release_ms:f64) -> R<Self> {
        if !(-160.0..=24.0).contains(&threshold_db) { return Err(bad("invalid threshold")); }
        match mode {
            Dynamics::Compressor {ratio} | Dynamics::DeEsser {ratio,..} if !(1.0..=1000.0).contains(&ratio)
                =>return Err(bad("invalid compression ratio")),
            Dynamics::Gate {reduction_db} if !(0.0..=160.0).contains(&reduction_db)=>return Err(bad("invalid gate reduction")),
            _=>(),
        }
        let attack = smoothing(attack_ms,rate)?;
        let release = smoothing(release_ms,rate)?;
        let high = if let Dynamics::DeEsser {hz,..} = mode {
            Some(Biquad::new(rate,Filter::HighPass,hz,FRAC_1_SQRT_2)?)
        } else { None };
        // The closed gate attenuates by the requested range, even at startup.
        let floor = match mode {
            Dynamics::Gate {reduction_db}=>from_decibels(-reduction_db),
            _=>1.0,
        };
        Ok(Self { mode,threshold_db,attack,release,high,floor,gain:floor })
    }

    fn apply(&mut self,frame:&mut [f64]) -> R<()> {
        let mut detector = [0.0;8];
        let src = &mut detector[..frame.len()];
        src.copy_from_slice(frame);
        if let Some(high) = &mut self.high { high.apply(src)?; }
        let peak = src.iter().fold(0.0_f64,|m,v| m.max(v.abs()));
        let excess = 20.0*log10(peak)-self.threshold_db;
        let target = match self.mode {
            Dynamics::Gate {..}=>if excess<0.0 { self.floor } else { 1.0 },
            Dynamics::Compressor {ratio} | Dynamics::DeEsser {ratio,..}=>from_decibels(excess.max(0.0)*(1.0/ratio-1.0)),
        };
        let gate = matches!(self.mode,Dynamics::Gate {..});
        let factor = if (target>self.gain)==gate { self.attack } else { self.release };
        self.gain = target+(self.gain-target)*factor;
        for (v,&s) in frame.iter_mut().zip(src.iter()) {
            if self.high.is_some() { *v += s*(self.gain-1.0); }
            else { *v *= self.gain; }
        }
        Ok(())
    }
}

fn compatible(a:&Audio,b:&Audio) -> R<()> {
    a.validate()?;
    b.validate()?;
    if (a.rate,a.channels)!=(b.rate,b.channels) { return Err(bad("rate or channel mismatch")); }
    Ok(())
}

fn interpolate(from:f64,to:f64,t:f64) -> f64 {
    if t==1.0 { to } else if from.is_sign_negative()!=to.is_sign_negative() {
        (1.0-t)*from+t*to
    } else { from+(to-from)*t }
}

pub fn fade(a:&Audio,from:f64,to:f64) -> R<Audio> {
    a.validate()?;
    if !from.is_finite() || !to.is_finite() { return Err(bad("non-finite gain")); }
    let span = (a.frames()-1).max(1) as f64;
    let mut data = a.samples.clone();
    for (i,frame) in data.chunks_exact_mut(a.channels).enumerate() {
        let t = i as f64/span;
        let gain = interpolate(from,to,t);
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
    a.output(a.samples.chunks_exact(a.channels).flat_map(downmix).collect(),2)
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

// Stereo, 3.0, quad, 5.0, 5.1, 6.1 (back centre) and 7.1 (back pair).
fn downmix(frame:&[f64]) -> [f64;2] {
    let k = FRAC_1_SQRT_2;
    std::array::from_fn(|i| match frame.len() {
        1=>frame[0],
        2=>frame[i],
        3=>frame[i]+k*frame[2],
        4=>frame[i]+k*frame[2+i],
        5=>frame[i]+k*frame[2]+k*frame[3+i],
        6=>frame[i]+k*frame[2]+k*frame[4+i],
        7=>frame[i]+k*frame[2]+k*frame[4+i]+0.5*frame[6],
        _=>frame[i]+k*frame[2]+0.5*(frame[4+i]+frame[6+i]),
    })
}

pub(super) fn register(out:&mut Vec<Spec>) {
    let frequency = |default| Arg::real("hz",0.01,96000.0_f64.next_down(),default,"Hz below Nyquist");
    for (name,description) in [
        ("lowpass","Second-order low-pass filter with independent channel histories."),
        ("highpass","Second-order high-pass filter with independent channel histories."),
        ("peak_eq","Boost or cut a band around the specified centre frequency."),
        ("low_shelf","Apply a shelving gain below the specified frequency."),
        ("high_shelf","Apply a shelving gain above the specified frequency."),
    ] {
        let mut args = vec![frequency(1000.0),Arg::real("q",0.05,100.0,FRAC_1_SQRT_2,"quality factor")];
        if !matches!(name,"lowpass"|"highpass") {
            args.push(Arg::real("gain",-60.0,60.0,0.0,"dB"));
        }
        out.push(Spec::new(name,description,1,args));
    }
    for (name,description) in [
        ("compressor","Compress linked channel peaks above the threshold."),
        ("gate","Attenuate all channels when the linked peak falls below the threshold."),
        ("deesser","Compress only the high-pass component using linked channel peaks."),
    ] {
        let mut args = vec![Arg::real("threshold",-160.0,24.0,-20.0,"dBFS"),
            Arg::real("attack",0.0,60000.0,5.0,"ms"),Arg::real("release",0.0,60000.0,100.0,"ms")];
        args.push(if name=="gate" { Arg::real("reduction",0.0,160.0,40.0,"dB") }
            else { Arg::real("ratio",1.0,1000.0,4.0,"input dB per output dB") });
        if name=="deesser" { args.push(frequency(3000.0)); }
        out.push(Spec::new(name,description,1,args));
    }
    let gain = |name,default| Arg::real(name,-f64::MAX,f64::MAX,default,"linear gain");
    // Keep integer frame positions exactly representable in the linear ramp.
    let transition = || [
        Arg::int("start",0,(1<<53)-1,0,"sample frames"),
        Arg::int("frames",2,(1<<53)-1,48000,"sample frames"),
    ];
    let mut fade = vec![gain("from",0.0),gain("to",1.0)];
    fade.extend(transition());
    out.push(Spec::new("fade","Ramp linearly over the given frames from a zero-based start, holding each endpoint outside the ramp.",1,fade));
    out.push(Spec::new("mix","Sum synchronized inputs with left gain on input 1 and right gain on input 2.",2,
        vec![gain("left",0.5),gain("right",0.5)]));
    out.push(Spec::new("crossfade","Transition linearly from input 1 to synchronized input 2 at the zero-based start, including both endpoints.",2,
        transition().to_vec()));
    out.push(Spec::new("delay","Add a delayed tap up to ten seconds (frames <= 10 times sample rate), retaining its full tail.",1,
        vec![Arg::int("frames",0,1920000,2400,"sample frames"),gain("dry",1.0),gain("wet",0.5)]));
    out.push(Spec::new("pan","Pan mono or a stereo downmix with equal-power gains, from left to right.",1,
        vec![Arg::real("position",-1.0,1.0,0.0,"pan position")]));
    out.push(Spec::new("downmix","Convert mono, stereo, L R C, quad, 5.0, 5.1, 6.1 or 7.1 to stereo. Surround order is L R C [LFE] SL SR [BC or BL BR]. Omit LFE.",1,vec![]));
    out.push(Spec::new("split","Select one channel as mono. The index must be below the input channel count.",1,
        vec![Arg::int("channel",0,7,0,"zero-based channel")]));
    out.push(Spec::new("join","Interleave two synchronized streams with 1 to 4 channels each, input 1 channels first.",2,vec![]));
}

// Additional constraints depend on the sample rate or channel count.
pub(super) fn validate(_c:&Config) -> R<()> { Ok(()) }

struct Ramp {
    skip:u64,
    step:u64,
    span:u64,
}

impl Ramp {
    fn new(c:&Config) -> Self {
        Self { skip:c.signed("start") as u64,step:0,span:c.signed("frames") as u64-1 }
    }

    fn next(&mut self) -> f64 {
        if self.skip>0 { self.skip -= 1; return 0.0; }
        if self.step==self.span { return 1.0; }
        let t = self.step as f64/self.span as f64;
        self.step += 1;
        t
    }
}

struct Tap {
    offset:usize,
    dry:f64,
    wet:f64,
    pending:VecDeque<f64>,
}

impl Tap {
    fn sample(&mut self,x:f64) -> R<f64> {
        let wet = x*self.wet;
        if !wet.is_finite() { return Err(bad("delay overflow, reduce the wet gain")); }
        if self.offset==0 { return Ok(x*self.dry+wet); }
        self.pending.push_back(wet);
        let old = if self.pending.len()>self.offset {
            self.pending.pop_front().ok_or_else(|| bad("missing delay history"))?
        } else { 0.0 };
        Ok(old+x*self.dry)
    }

    fn finish(&mut self) -> Vec<f64> {
        if self.pending.is_empty() { return Vec::new(); }
        let mut tail = Vec::from(std::mem::take(&mut self.pending));
        // A short stream ends before the first delayed sample falls due.
        let silence = self.offset-tail.len();
        tail.resize(self.offset,0.0);
        tail.rotate_right(silence);
        tail
    }
}

enum State {
    Eq(Biquad),
    Dynamics(Linked),
    Fade(Ramp,f64,f64),
    Mix(f64,f64),
    Crossfade(Ramp),
    Delay(Tap),
    Pan(f64,f64,bool),
    Downmix,
    Split(usize),
    Join,
}

pub(super) struct Processor {
    state:State,
    input:usize,
    output:usize,
}

impl Processor {
    pub fn new(c:&Config,rate:u32,channels:usize) -> R<Self> {
        let name = c.name.as_str();
        let mut output = channels;
        let state = match name {
            "lowpass"|"highpass"|"peak_eq"|"low_shelf"|"high_shelf"=>{
                let kind = match name {
                    "lowpass"=>Filter::LowPass,
                    "highpass"=>Filter::HighPass,
                    "peak_eq"=>Filter::Peak(c.f("gain")),
                    "low_shelf"=>Filter::LowShelf(c.f("gain")),
                    _=>Filter::HighShelf(c.f("gain")),
                };
                State::Eq(Biquad::new(rate,kind,c.f("hz"),c.f("q"))?)
            }
            "compressor"|"gate"|"deesser"=>{
                let mode = match name {
                    "compressor"=>Dynamics::Compressor { ratio:c.f("ratio") },
                    "gate"=>Dynamics::Gate { reduction_db:c.f("reduction") },
                    _=>Dynamics::DeEsser { ratio:c.f("ratio"),hz:c.f("hz") },
                };
                State::Dynamics(Linked::new(rate,mode,c.f("threshold"),c.f("attack"),c.f("release"))?)
            }
            "fade"=>State::Fade(Ramp::new(c),c.f("from"),c.f("to")),
            "crossfade"=>State::Crossfade(Ramp::new(c)),
            "mix"=>State::Mix(c.f("left"),c.f("right")),
            "delay"=>{
                let max = 10*rate as usize;
                if c.i("frames")>max {
                    return Err(limit(&format!("delay exceeds ten seconds at {rate} Hz, use at most {max} frames")));
                }
                State::Delay(Tap { offset:c.i("frames")*channels,dry:c.f("dry"),wet:c.f("wet"),pending:VecDeque::new() })
            }
            "pan"=>{
                output = 2;
                let p = c.f("position");
                let (cos,sin) = turn(if channels==1 { (p+1.0)/4.0 } else { p.abs()/2.0 });
                State::Pan(cos,sin,p<0.0)
            }
            "downmix"=>{ output = 2; State::Downmix }
            "split"=>{
                output = 1;
                let index = c.i("channel");
                if index>=channels {
                    return Err(bad(&format!("channel {index} is absent, choose a zero-based index below {channels}")));
                }
                State::Split(index)
            }
            "join"=>{
                if channels>4 { return Err(limit("join exceeds eight output channels, use 1 to 4 channels per input")); }
                output = channels*2;
                State::Join
            }
            _=>return Err(bad("unknown audio operation, select a listed filter")),
        };
        Ok(Self { state,input:channels,output })
    }

    pub fn channels(&self) -> usize { self.output }

    pub fn process(&mut self,input:&[f64],side:&[f64],last:bool) -> R<Vec<f64>> {
        let n = self.input;
        let paired = matches!(self.state,State::Mix(..)|State::Crossfade(_)|State::Join);
        if paired && side.len()!=input.len() {
            return Err(bad("unequal input lengths, supply one synchronized frame per input"));
        }
        if last && !input.is_empty() { return Err(bad("flush after supplying all input frames")); }
        let mut out = Vec::with_capacity(input.len()/n*self.output);
        match &mut self.state {
            State::Eq(eq)=>{
                out.extend_from_slice(input);
                for frame in out.chunks_exact_mut(n) { eq.apply(frame)?; }
            }
            State::Dynamics(linked)=>{
                out.extend_from_slice(input);
                for frame in out.chunks_exact_mut(n) { linked.apply(frame)?; }
            }
            State::Fade(ramp,from,to)=>{
                for frame in input.chunks_exact(n) {
                    let gain = interpolate(*from,*to,ramp.next());
                    out.extend(frame.iter().map(|x| gain*x));
                }
            }
            State::Mix(left,right)=>out.extend(input.iter().zip(side).map(|(x,y)| *left*x+*right*y)),
            State::Crossfade(ramp)=>{
                for (a,b) in input.chunks_exact(n).zip(side.chunks_exact(n)) {
                    let t = ramp.next();
                    out.extend(a.iter().zip(b).map(|(x,y)| (1.0-t)*x+t*y));
                }
            }
            State::Delay(tap)=>{
                for &x in input { out.push(tap.sample(x)?); }
                if last { return Ok(tap.finish()); }
            }
            State::Pan(cos,sin,leftward)=>{
                for frame in input.chunks_exact(n) {
                    if n==1 { out.extend([*cos*frame[0],*sin*frame[0]]); }
                    else {
                        let [l,r] = downmix(frame);
                        // Pan only the channel moving across the stereo field.
                        out.extend(if *leftward { [l+*sin*r,*cos*r] } else { [*cos*l,r+*sin*l] });
                    }
                }
            }
            State::Downmix=>out.extend(input.chunks_exact(n).flat_map(downmix)),
            State::Split(index)=>out.extend(input.chunks_exact(n).map(|frame| frame[*index])),
            State::Join=>{
                for (a,b) in input.chunks_exact(n).zip(side.chunks_exact(n)) {
                    out.extend_from_slice(a);
                    out.extend_from_slice(b);
                }
            }
        }
        if out.iter().any(|x| !x.is_finite()) { return Err(bad("audio overflow, reduce gain or input level")); }
        Ok(out)
    }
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

    fn stream(a:&Audio,b:&[f64],name:&str,args:&[(&str,&str)],block:usize) -> Audio {
        let config = Config::new(name,args).unwrap();
        let mut p = Processor::new(&config,a.rate,a.channels).unwrap();
        let mut samples = vec![];
        let mut other = b.chunks(block*a.channels);
        for chunk in a.samples.chunks(block*a.channels) {
            samples.extend(p.process(chunk,other.next().unwrap_or_default(),false).unwrap());
        }
        samples.extend(p.process(&[],&[],true).unwrap());
        a.output(samples,p.channels()).unwrap()
    }

    #[test]
    fn filter_history_survives_chunk_boundaries() {
        let input = Audio { rate:48000,channels:2,samples:(0..4102).map(|i| {
            if i%53<12 { 0.0 } else { (f64::from(i%31)-15.0)/16.0 }
        }).collect() };
        let high = eq(&input,Filter::HighShelf(-3.0),1000.0,FRAC_1_SQRT_2).unwrap();
        let filtered = dynamics(&input,Dynamics::DeEsser { ratio:4.0,hz:3000.0 },-20.0,5.0,100.0).unwrap();
        let gate = dynamics(&input,Dynamics::Gate { reduction_db:40.0 },-20.0,5.0,100.0).unwrap();
        let faded = fade(&input,0.0,1.0).unwrap();
        for block in [1,1024,input.frames()] {
            assert_eq!(stream(&input,&[],"high_shelf",&[("gain","-3")],block),high);
            assert_eq!(stream(&input,&[],"deesser",&[],block),filtered);
            assert_eq!(stream(&input,&[],"gate",&[],block),gate);
            assert_eq!(stream(&input,&[],"fade",&[("frames","2051")],block),faded);
            for frames in [0,7,4000] {
                let expected = delay(&input,frames,1.0,0.5).unwrap();
                assert_eq!(stream(&input,&[],"delay",&[("frames",&frames.to_string())],block),expected);
            }
        }
    }

    #[test]
    fn synchronized_inputs_and_channels() {
        let a = audio(vec![1.0;6]);
        let b = [0.0;6];
        for block in [1,2,6] {
            let transition = stream(&a,&b,"crossfade",&[("start","2"),("frames","3")],block);
            assert_eq!(transition.samples,[1.0,1.0,1.0,0.5,0.0,0.0]);
            assert_eq!(stream(&a,&b,"mix",&[("left","2")],block).samples,[2.0;6]);
            assert_eq!(stream(&a,&[],"pan",&[("position","-1")],block),pan(&a,-1.0).unwrap());
            let joined = stream(&a,&b,"join",&[],block);
            assert_eq!(joined.samples,[1.0,0.0].repeat(6));
            assert_eq!(stream(&joined,&[],"split",&[("channel","1")],block).samples,b);
        }
        for channels in 1..=8 {
            let a = Audio { rate:8000,channels,samples:(1..=channels).map(|i| i as f64).collect() };
            let stereo_pair = stream(&a,&[],"downmix",&[],1);
            assert_eq!(stereo_pair.channels,2);
            assert_eq!(stream(&a,&[],"pan",&[],1).channels,2);
            if matches!(channels,6|8) { assert_eq!(stereo_pair,stereo(&a).unwrap()); }
        }
    }

    #[test]
    fn reject_unsupported_routing_and_frequencies() {
        for (name,channels,args) in [
            ("split",2,vec![("channel","2")]),("join",5,vec![]),
            ("lowpass",1,vec![("hz","4000")]),("delay",8,vec![("frames","80001")]),
        ] {
            let config = Config::new(name,&args).unwrap();
            assert!(Processor::new(&config,8000,channels).is_err());
        }
    }
}
