use super::{bad,limit,Config,Format,Frame,Group,R,effects,planes,time,deinterlace::Scan};

/// Integer ticks in a caller-selected time base. Use at least two ticks per
/// frame when separating fields. Analysis stages attach their findings.
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct Timed {
    pub frame:Frame,
    pub pts:i64,
    pub duration:i64,
    pub scan:Option<Scan>,
    pub duplicate:Option<bool>,
}

impl Timed {
    pub fn new(frame:Frame,pts:i64,duration:i64) -> Self {
        Self { frame,pts,duration,scan:None,duplicate:None }
    }

    pub(super) fn end(&self) -> R<i64> {
        if self.duration<=0 { return Err(bad("use a positive frame duration in ticks")); }
        self.pts.checked_add(self.duration).ok_or_else(|| bad("frame end exceeds signed 64-bit time"))
    }
}

type Sink<'a> = dyn FnMut(Timed)->R<()>+'a;

struct Stage {
    config:Config,
    format:Option<Format>,
    group:Vec<Frame>,
    first:Option<(i64,i64,Option<Scan>,Option<bool>)>,
    time:time::State,
}

impl Stage {
    fn push(&mut self,input:Timed,emit:&mut Sink<'_>) -> R<()> {
        let c = &self.config;
        let f = input.frame.format;
        if *self.format.get_or_insert(f)!=f {
            return Err(bad(&format!("{} requires a constant input format",c.name)));
        }
        if matches!(c.group,Group::Time) { return self.time.push(c,input,emit); }
        let timing = (input.pts,input.duration,input.scan,input.duplicate);
        self.first.get_or_insert(timing);
        if c.frames>0 { self.group.push(input.frame); }
        if self.group.len()<c.frames { return Ok(()); }
        let frames = std::mem::take(&mut self.group);
        let frame = match c.group {
            Group::Effects=>effects::apply(c,&frames,f),
            Group::Planes=>planes::apply(c,&frames),
            Group::Time=>return Err(bad("internal time routing error")),
        }.map_err(|mut e| {
            e.message = format!("{}: {}. Check input shape and declared argument ranges for {}",c.name,e.message,c.name);
            e
        })?;
        let (pts,duration,scan,duplicate) = self.first.take().unwrap_or(timing);
        emit(Timed {frame,pts,duration,scan,duplicate})
    }
}

/// Synchronous N-input stages consume successive groups of N pictures of the
/// same format and use the first timestamp. Time filters describe their own
/// windows in the catalog. A callback error stops the chain immediately.
pub struct Chain {
    stages:Vec<Stage>,
    closed:bool,
}

fn send(stages:&mut [Stage],input:Timed,emit:&mut Sink<'_>) -> R<()> {
    input.end()?;
    if let Some((stage,rest)) = stages.split_first_mut() {
        stage.push(input,&mut |v| send(rest,v,emit))
    } else { emit(input) }
}

impl Chain {
    pub fn new(configs:Vec<Config>) -> R<Self> {
        if configs.len()>64 { return Err(limit("use at most 64 stages in a video chain")); }
        let stages = configs.into_iter().map(|config| Stage {
            config,format:None,group:vec![],first:None,time:time::State::default(),
        }).collect();
        Ok(Self {stages,closed:false})
    }

    fn check_open(&self) -> R<()> {
        if self.closed { return Err(bad("video chain already finished or failed")); }
        Ok(())
    }

    // Transfer ownership for the duration of a step. On any early return
    // drop retained frames and scratch files even if the caller keeps us.
    fn step(&mut self,run:impl FnOnce(&mut [Stage])->R<()>) -> R<()> {
        self.check_open()?;
        self.closed = true;
        let mut stages = std::mem::take(&mut self.stages);
        run(&mut stages)?;
        self.stages = stages;
        self.closed = false;
        Ok(())
    }

    /// Supply one picture at a time. On failure discard the chain rather than
    /// attempting to replay an output prefix already accepted by the sink.
    pub fn push(&mut self,input:Timed,emit:&mut Sink<'_>) -> R<()> {
        self.step(|stages| {
            input.frame.validate()?;
            send(stages,input,emit)
        })
    }

    pub fn extend(&mut self,frames:impl IntoIterator<Item=Timed>,emit:&mut Sink<'_>) -> R<()> {
        self.check_open()?;
        for frame in frames { self.push(frame,emit)?; }
        Ok(())
    }

    /// Clock a source stage without allocating an input picture.
    pub fn generate(&mut self,format:Format,pts:i64,duration:i64,emit:&mut Sink<'_>) -> R<()> {
        self.step(|stages| {
            let (stage,rest) = stages.split_first_mut().filter(|(s,_)| s.config.frames==0)
                .ok_or_else(|| bad("start with a zero-input source such as gradient"))?;
            format.check()?;
            if duration<=0 || pts.checked_add(duration).is_none() { return Err(bad("invalid source interval")); }
            if *stage.format.get_or_insert(format)!=format { return Err(bad("source format changed")); }
            let frame = effects::apply(&stage.config,&[],format)?;
            send(rest,Timed::new(frame,pts,duration),emit)
        })
    }

    /// Drain in stage order so that each downstream stage sees the complete
    /// output of its predecessor before it is flushed.
    pub fn finish(&mut self,emit:&mut Sink<'_>) -> R<()> {
        if self.closed { return Err(bad("video chain already finished or failed")); }
        self.closed = true;
        let mut owned = std::mem::take(&mut self.stages);
        let mut stages = owned.as_mut_slice();
        while let Some((stage,rest)) = stages.split_first_mut() {
            if !stage.group.is_empty() {
                return Err(bad(&format!("{} needs {} images per group, received {}",stage.config.name,
                    stage.config.frames,stage.group.len())));
            }
            stage.time.finish(&stage.config,&mut |v| send(rest,v,emit))?;
            stages = rest;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::Layout;

    fn one() -> Timed {
        let format = Format{width:1,height:1,depth:8,layout:Layout::Rgb};
        Timed::new(Frame{format,planes:[vec![1],vec![2],vec![3]]},0,1)
    }

    #[test]
    fn terminal_batches_do_not_consume_input_or_claim_success() {
        let mut chain = Chain::new(vec![]).unwrap();
        chain.extend([], &mut |_| Ok(())).unwrap();
        chain.finish(&mut |_| Ok(())).unwrap();
        assert!(chain.extend([], &mut |_| Ok(())).is_err());
        let stream = std::iter::from_fn(|| -> Option<Timed> { panic!("consumed after close") });
        assert!(chain.extend(stream,&mut |_| Ok(())).is_err());
    }

    #[test]
    fn failure_releases_buffered_stages() {
        let mut direct = Chain::new(vec![]).unwrap();
        let mut broken = one();
        broken.frame.planes[1].clear();
        assert!(direct.push(broken,&mut |_| panic!("malformed frame reached sink")).is_err());
        let config = || Config::new("reverse",&[]).unwrap();
        let mut chain = Chain::new(vec![config()]).unwrap();
        chain.push(one(),&mut |_| Ok(())).unwrap();
        assert!(chain.push(one(),&mut |_| Ok(())).is_err());
        assert!(chain.stages.is_empty());
        assert!(chain.extend([], &mut |_| Ok(())).is_err());

        let mut grouped = Chain::new(vec![Config::new("blend",&[]).unwrap()]).unwrap();
        grouped.push(one(),&mut |_| Ok(())).unwrap();
        assert!(grouped.finish(&mut |_| Ok(())).is_err());
        let mut chain = Chain::new(vec![Config::new("weave",&[]).unwrap()]).unwrap();
        chain.push(one(),&mut |_| Ok(())).unwrap();
        assert!(chain.finish(&mut |_| Ok(())).is_err());
        assert!(chain.stages.is_empty());
    }
}
