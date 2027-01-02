use super::{bad,limit,Config,Group,R,checks,effects,resample,sound,stretch};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct Format {
    pub rate:u32,
    pub channels:usize,
}

impl Format {
    pub fn new(rate:u32,channels:usize) -> R<Self> {
        if !(8000..=192000).contains(&rate) || !(1..=8).contains(&channels) {
            return Err(limit("choose 8000..192000 Hz and 1..8 channels"));
        }
        Ok(Self {rate,channels})
    }
}

enum Operation {
    Core(sound::Processor),
    Effect(effects::Processor),
    Stretch(stretch::Processor),
    Rate(resample::Processor),
    Measure(Box<Option<checks::Meter>>),
}

struct Stage {
    op:Operation,
    input:Format,
    paired:bool,
    position:u64,
    index:usize,
}

type Side<'a> = dyn FnMut(usize,Format,u64,&mut [f64])->R<()>+'a;
type Sink<'a> = dyn FnMut(&[f64])->R<()>+'a;

fn missing(index:usize,_:Format,_:u64,_:&mut [f64]) -> R<()> {
    Err(bad(&format!("provide a second stream for stage {index} using push_with and finish_with")))
}

fn finite(p:&[f64]) -> R<()> {
    if p.iter().all(|x| x.is_finite()) { Ok(()) } else { Err(bad("non-finite audio sample")) }
}

impl Stage {
    fn process(&mut self,x:&[f64],last:bool,side:&mut Side<'_>) -> R<Vec<f64>> {
        let mut aux = vec![];
        if self.paired && !x.is_empty() {
            aux.resize(x.len(),f64::NAN);
            side(self.index,self.input,self.position,&mut aux)?;
            finite(&aux)?;
        }
        self.position = self.position.checked_add((x.len()/self.input.channels) as u64)
            .ok_or_else(|| limit("audio clock overflow"))?;
        let result = match &mut self.op {
            Operation::Core(p)=>p.process(x,&aux,last)?,
            Operation::Effect(p)=>p.process(x,&aux,last)?,
            Operation::Stretch(p)=>p.process(x,&aux,last)?,
            Operation::Rate(p)=>p.process(x,last)?,
            Operation::Measure(m)=>{
                m.as_mut().as_mut().ok_or_else(|| bad("levels already finalized"))?.push(x)?;
                x.to_vec()
            }
        };
        finite(&result)?;
        Ok(result)
    }
}

// Bound each downstream call as well as the first. Expanding stages and
// delay tails may produce many output blocks from one input block.
fn route(stages:&mut [Stage],x:&[f64],out:Format,side:&mut Side<'_>,emit:&mut Sink<'_>) -> R<()> {
    let ch = stages.first().map_or(out.channels,|s| s.input.channels);
    if !x.len().is_multiple_of(ch) { return Err(bad("incomplete audio frame from filter")); }
    for part in x.chunks(ch*1024) {
        if let Some((stage,rest)) = stages.split_first_mut() {
            let y = stage.process(part,false,side)?;
            route(rest,&y,out,side,emit)?;
        } else { emit(part)?; }
    }
    Ok(())
}

/// Interleaved unit-scale samples. Push accepts any scalar count, including
/// a partial frame. Finish rejects an incomplete frame and drains all tails.
/// Output chunks are channel aligned in the format returned by output().
pub struct Chain {
    stages:Vec<Stage>,
    input:Format,
    out:Format,
    partial:Vec<f64>,
    closed:bool,
    readings:Vec<(usize,checks::Levels)>,
}

impl Chain {
    pub fn new(rate:u32,channels:usize,configs:Vec<Config>) -> R<Self> {
        let input = Format::new(rate,channels)?;
        if configs.len()>64 { return Err(limit("use at most 64 audio stages")); }
        let mut stages = vec![];
        let mut out = input;
        for (index,c) in configs.into_iter().enumerate() {
            let format = out;
            let Format {rate,channels} = format;
            let op = match c.group {
                Group::Sound=>{
                    let p = sound::Processor::new(&c,rate,channels)?;
                    out = Format::new(rate,p.channels())?;
                    Operation::Core(p)
                }
                Group::Effects=>{
                    let p = effects::Processor::new(&c,rate,channels)?;
                    out = Format::new(rate,p.channels())?;
                    Operation::Effect(p)
                }
                Group::Stretch=>Operation::Stretch(stretch::Processor::new(&c,rate,channels)?),
                Group::Resample=>{
                    let p = resample::Processor::new(&c,rate,channels)?;
                    out.rate = p.rate;
                    Operation::Rate(p)
                }
                Group::Checks=>Operation::Measure(Box::new(Some(checks::Meter::new(rate,channels,c.f("target"))?))),
            };
            stages.push(Stage { op,input:format,paired:c.inputs==2,position:0,index });
        }
        Ok(Self {stages,input,out,partial:vec![],closed:false,readings:vec![]})
    }

    pub fn output(&self) -> Format { self.out }
    pub fn readings(&self) -> &[(usize,checks::Levels)] { &self.readings }

    pub fn push(&mut self,x:&[f64],emit:&mut Sink<'_>) -> R<()> {
        self.push_with(x,&mut missing,emit)
    }

    /// Fill the second stream on demand at (zero-based stage, local format,
    /// sample-frame offset). This also works after rate or channel changes.
    pub fn push_with(&mut self,mut x:&[f64],side:&mut Side<'_>,emit:&mut Sink<'_>) -> R<()> {
        if self.closed { return Err(bad("audio chain already finished or failed")); }
        self.closed = true;
        let mut stages = std::mem::take(&mut self.stages);
        finite(x)?;
        let size = 1024*self.input.channels;
        if !self.partial.is_empty() {
            let n = (size-self.partial.len()).min(x.len());
            self.partial.extend_from_slice(&x[..n]);
            x = &x[n..];
            if self.partial.len()==size {
                route(&mut stages,&self.partial,self.out,side,emit)?;
                self.partial.clear();
            }
        }
        let full = x.len()/size*size;
        route(&mut stages,&x[..full],self.out,side,emit)?;
        self.partial.extend_from_slice(&x[full..]);
        self.stages = stages;
        self.closed = false;
        Ok(())
    }

    pub fn finish(&mut self,emit:&mut Sink<'_>) -> R<()> {
        self.finish_with(&mut missing,emit)
    }

    pub fn finish_with(&mut self,side:&mut Side<'_>,emit:&mut Sink<'_>) -> R<()> {
        if self.closed { return Err(bad("audio chain already finished or failed")); }
        self.closed = true;
        let mut stages = std::mem::take(&mut self.stages);
        let mut readings = vec![];
        if !self.partial.len().is_multiple_of(self.input.channels) {
            return Err(bad("provide all channels of the final audio frame"));
        }
        route(&mut stages,&self.partial,self.out,side,emit)?;
        let mut stages = stages.as_mut_slice();
        while let Some((stage,rest)) = stages.split_first_mut() {
            if stage.position!=0 {
                let tail = stage.process(&[],true,side)?;
                route(rest,&tail,self.out,side,emit)?;
                if let Operation::Measure(m) = &mut stage.op {
                    if let Some(meter) = m.take() { readings.push((stage.index,meter.finish()?)); }
                }
            }
            stages = rest;
        }
        self.readings = readings;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured() -> Chain {
        let stages = ["levels","delay","levels"].map(|s| Config::new(s,&[]).unwrap());
        Chain::new(48000,1,stages.into()).unwrap()
    }

    #[test]
    fn failed_push_releases_stages() {
        let mut chain = measured();
        assert!(chain.push(&[f64::NAN],&mut |_| Ok(())).is_err());
        assert!(chain.stages.is_empty());
        assert!(chain.push(&[],&mut |_| Ok(())).is_err());
    }

    #[test]
    fn failed_tail_discards_partial_readings() {
        let mut chain = measured();
        chain.push(&[1.],&mut |_| Ok(())).unwrap();
        let mut calls = 0;
        assert!(chain.finish(&mut |_| {
            calls += 1;
            if calls==1 { Ok(()) } else { Err(bad("tail rejected")) }
        }).is_err());
        assert_eq!(calls,2);
        assert!(chain.readings().is_empty());
        assert!(chain.stages.is_empty());
        assert!(chain.finish(&mut |_| Ok(())).is_err());
    }
}
