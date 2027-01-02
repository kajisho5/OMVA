use super::{bad,Arg,Config,Frame,Spec,Timed,R,deinterlace as fields,motion,spool::Spool};
use fields::Parity;

pub(super) fn register(out:&mut Vec<Spec>) {
    let parity = || Arg::choice("first","top|bottom","top");
    let threshold = || Arg::int("threshold",0,65535,4,"sample codes, at most the sample peak");
    let block = || Arg::int("block",2,128,16,"pixels");
    let radius = || Arg::int("radius",0,32,1,"pixels");
    let fraction = || Arg::real("fraction",0.,1.,0.5,"fraction of frame interval");
    out.extend([
        Spec::new("separate","Two full-height pictures per image. Repeat each field row, extending odd edges. Split duration in two.",1,vec![parity()]),
        Spec::new("weave","Interleave first parity from image one with opposite parity from image two. Use their combined time span.",2,vec![parity()]),
        Spec::new("deinterlace","Motion-adaptive reconstruction at the first field time. Sliding three-frame window, repeated endpoints.",3,vec![parity(),threshold()]),
        Spec::new("double_rate","Motion-adaptive reconstruction at both field times. Sliding three-frame window, repeated endpoints.",3,vec![parity(),threshold()]),
        Spec::new("pulldown","Convert aligned groups of four to five pictures over the same time span with 2:3 cadence.",4,vec![parity()]),
        Spec::new("inverse_pulldown","Recover four pictures per aligned group of five with exact repeated fields over the same span.",5,vec![parity()]),
        Spec::new("duplicate","Preserve each frame, mark duplicate against its predecessor. First flag is absent.",2,vec![threshold()]),
        Spec::new("detect","Preserve each frame and classify scan against its predecessor. First classification is absent.",2,vec![threshold()]),
        Spec::new("mix_frames","Linear blend of each pair at the selected fraction, keeping the first time.",2,vec![fraction()]),
        Spec::new("interpolate","Block motion interpolation of each pair, keeping the first time.",2,vec![fraction(),block(),radius()]),
        Spec::new("speed","Fixed-cadence playback at numerator / denominator input frames per output frame. Hold final sample.",2,
            vec![Arg::int("numerator",1,1024,1,"frames"),Arg::int("denominator",1,1024,2,"frames"),
                Arg::choice("method","blend|motion","blend"),block(),radius()]),
        Spec::new("reverse","Reverse display order and mirror durations and gaps on finish. One input per step, temporary disk storage.",1,vec![]),
        Spec::new("loop","Replay the complete clip including gaps on finish. One input per step, temporary disk storage.",1,
            vec![Arg::int("count",1,1024,2,"total plays")]),
    ]);
}

pub(super) fn validate(_: &Config) -> R<()> { Ok(()) }

#[derive(Default)]
pub(super) struct State {
    queue:Vec<Timed>,
    previous:Option<Timed>,
    file:Option<Spool>,
    phase:usize,
    clock:Option<i64>,
}

fn parity(c:&Config) -> Parity {
    if c.s("first")=="top" { Parity::Top } else { Parity::Bottom }
}

fn threshold(c:&Config,f:&Frame) -> R<u16> {
    let v = c.i("threshold") as u16;
    if v>f.format.peak() { return Err(bad(&format!("use threshold 0..{} for this depth",f.format.peak()))); }
    Ok(v)
}

fn movement(c:&Config) -> motion::Method {
    motion::Method::Motion {block:c.i("block"),radius:c.i("radius")}
}

// Use cumulative boundaries so durations add up even when the interval does
// not divide exactly by the number of output pictures.
fn split<const N:usize>(frames:[Frame;N],start:i64,end:i64,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
    let span = i128::from(end)-i128::from(start);
    if span<N as i128 { return Err(bad("choose a finer time base for fields or cadence conversion")); }
    let mut at = start;
    for (i,frame) in frames.into_iter().enumerate() {
        let next = (i128::from(start)+span*(i+1) as i128/N as i128) as i64;
        let len = next.checked_sub(at).ok_or_else(|| bad("cadence duration overflow"))?;
        emit(Timed::new(frame,at,len))?;
        at = next;
    }
    Ok(())
}

fn separate(v:Timed,first:Parity,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
    let f = v.frame.format;
    if f.height<2 { return Err(bad("separate requires at least two rows")); }
    let pair = fields::separate(&v.frame,first)?.map(|field| {
        let mut frame = v.frame.clone();
        for (i,p) in field.planes.iter().enumerate() {
            if p.is_empty() { continue; }
            let w = f.shape(i).0;
            for (y,row) in frame.planes[i].chunks_exact_mut(w).enumerate() {
                let k = (y/2*w).min(p.len()-w);
                row.copy_from_slice(&p[k..k+w]);
            }
        }
        frame
    });
    split(pair,v.pts,v.end()?,emit)
}

impl State {
    fn advance(&mut self,c:&Config,current:Timed,next:Option<&Timed>,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
        let b = next.unwrap_or(&current);
        if c.name=="speed" {
            if next.is_some() && (current.end()?!=b.pts || current.duration!=b.duration) {
                return Err(bad("speed requires contiguous constant-duration frames"));
            }
            let method = if c.s("method")=="motion" { movement(c) } else { motion::Method::Blend };
            let n = c.i("denominator");
            let at = self.clock.get_or_insert(current.pts);
            while self.phase<n {
                let t = self.phase as f64/n as f64;
                let frame = motion::interpolate(&current.frame,&b.frame,t,method)?;
                emit(Timed::new(frame,*at,current.duration))?;
                *at = at.checked_add(current.duration).ok_or_else(|| bad("speed output time overflow"))?;
                self.phase += c.i("numerator");
            }
            self.phase -= n;
        } else {
            let a = self.previous.as_ref().unwrap_or(&current);
            let pair = fields::double_rate(&a.frame,&current.frame,&b.frame,parity(c),threshold(c,&current.frame)?)?;
            if c.name=="deinterlace" {
                let [first,_] = pair;
                emit(Timed::new(first,current.pts,current.duration))?;
            } else { split(pair,current.pts,current.end()?,emit)?; }
            self.previous = Some(current);
        }
        Ok(())
    }

    pub fn push(&mut self,c:&Config,mut v:Timed,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
        match c.name.as_str() {
            "reverse"|"loop"=>{
                if self.file.is_none() { self.file = Some(Spool::new(&v)?); }
                return self.file.as_mut().ok_or_else(|| bad("missing scratch file"))?.append(&v);
            }
            "detect"|"duplicate"=>{
                let t = threshold(c,&v.frame)?;
                let last = self.previous.as_ref();
                if c.name=="duplicate" {
                    v.duplicate = last.map(|p| fields::duplicate(&p.frame,&v.frame,t)).transpose()?;
                } else { v.scan = last.map(|p| fields::detect(&p.frame,&v.frame,t)).transpose()?; }
                self.previous = Some(v.clone());
                return emit(v);
            }
            "separate"=>return separate(v,parity(c),emit),
            "speed"|"double_rate"|"deinterlace"=>{
                if let Some(current) = self.queue.pop() { self.advance(c,current,Some(&v),emit)?; }
                self.queue.push(v);
                return Ok(());
            }
            _=>{}
        }
        if matches!(c.name.as_str(),"pulldown"|"inverse_pulldown"|"weave") {
            if let Some(prev) = self.queue.last() {
                if prev.end()?>v.pts { return Err(bad("supply non-overlapping frames in display order")); }
            }
        }
        self.queue.push(v);
        if self.queue.len()<c.frames { return Ok(()); }
        let group = std::mem::take(&mut self.queue);
        let a = &group[0];
        let end = group[group.len()-1].end()?;
        let f = |i:usize| &group[i].frame;
        match c.name.as_str() {
            "mix_frames"|"interpolate"=>{
                let method = if c.name=="mix_frames" { motion::Method::Blend } else { movement(c) };
                let frame = motion::interpolate(f(0),f(1),c.f("fraction"),method)?;
                emit(Timed::new(frame,a.pts,a.duration))
            }
            "weave"=>{
                let [first,_] = fields::separate(f(0),parity(c))?;
                let [_,second] = fields::separate(f(1),parity(c))?;
                split([fields::weave(&first,&second)?],a.pts,end,emit)
            }
            "pulldown"=>split(fields::pulldown(std::array::from_fn(f),parity(c))?,a.pts,end,emit),
            "inverse_pulldown"=>split(fields::inverse(std::array::from_fn(f),parity(c))?,a.pts,end,emit),
            _=>Err(bad("unknown temporal operation")),
        }
    }

    pub fn finish(&mut self,c:&Config,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
        if let Some(mut file) = self.file.take() {
            let reverse = c.name=="reverse";
            return file.replay(reverse,if reverse { 1 } else { c.i("count") },emit);
        }
        if !self.queue.is_empty() {
            if !matches!(c.name.as_str(),"speed"|"double_rate"|"deinterlace") {
                return Err(bad(&format!("{} requires groups of {} pictures",c.name,c.frames)));
            }
            if let Some(last) = self.queue.pop() { self.advance(c,last,None,emit)?; }
        }
        self.previous = None;
        Ok(())
    }
}
