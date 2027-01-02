//! BS.1770-5 Annexes 1 and 3. Coefficient derivation in docs/loudness-spec.md §3.2.
use super::{bad,limit,Arg,Config,Spec};
use crate::{math,R};
use std::fs::{File,OpenOptions,remove_file};
use std::io::{Read,Seek,Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64,Ordering};

#[derive(Clone,Debug,PartialEq)]
pub struct Levels {
    pub peak_dbfs:f64,
    pub rms_dbfs:f64,
    pub crest_db:Option<f64>,
    pub replay_gain_db:Option<f64>,
}

pub(super) fn register(out:&mut Vec<Spec>) {
    out.push(Spec::new("levels","Pass through and report peak, RMS, crest and gated track gain at finish. Channels L R C LFE LS RS LB RB. For four use L R LS RS, for five omit LFE.",1,
        vec![Arg::real("target",-100.,0.,-18.,"LUFS")]));
}

pub(super) fn validate(_: &Config) -> R<()> { Ok(()) }

fn weights(rate:u32) -> [[f64;5];2] {
    let k = |hz| {
        let (cos,sin) = math::turn(hz/f64::from(rate));
        sin/cos
    };
    let shelf = k(1681.974450955533);
    let high = math::from_decibels(3.999843853973347);
    let middle = math::from_decibels(3.999843853973347*0.4996667741545416);
    let t = shelf*shelf;
    let r = shelf/0.7071752369554196;
    let first = [high+middle*r+t,2.*(t-high),high-middle*r+t,2.*(t-1.),1.-r+t].map(|x| x/(1.+r+t));
    let bass = k(38.13547087602444);
    let v = 1.004994898714688;
    let t = bass*bass;
    let r = bass/0.5003270373238773;
    [first,[v,-2.*v,v,2.*(t-1.),1.-r+t].map(|x| x/(1.+r+t))]
}

fn io(e:std::io::Error) -> crate::PErr { bad(&format!("loudness block storage: {e}")) }

// The relative gate is known only after the last complete block. Store one
// scalar per accepted hop on disk, independent of the number of channels.
struct Blocks {
    file:File,
    path:PathBuf,
    total:f64,
    count:u64,
}

impl Drop for Blocks {
    fn drop(&mut self) { let _ = remove_file(&self.path); }
}

impl Blocks {
    fn new() -> R<Self> {
        static INDEX:AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let id = INDEX.fetch_add(1,Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("omva-levels-{}-{id}",std::process::id()));
            let mut opts = OpenOptions::new();
            opts.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts,0o600);
            match opts.open(&path) {
                Ok(file)=>return Ok(Self {file,path,total:0.,count:0}),
                Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>return Err(io(e)),
            }
        }
        Err(limit("choose a temporary folder with a free meter filename"))
    }

    fn keep(&mut self,energy:f64) -> R<()> {
        if !energy.is_finite() { return Err(bad("loudness energy overflow")); }
        if energy>0. && loudness(energy)>-70. {
            self.file.write_all(&energy.to_le_bytes()).map_err(io)?;
            self.total += energy;
            self.count += 1;
        }
        Ok(())
    }

    fn gain(&mut self,target:f64) -> R<Option<f64>> {
        if self.count==0 { return Ok(None); }
        let gate = loudness(self.total/self.count as f64)-10.;
        self.file.rewind().map_err(io)?;
        let mut reader = std::io::BufReader::new(&self.file);
        let (mut total,mut count) = (0.,0u64);
        for _ in 0..self.count {
            let mut bytes = [0;8];
            reader.read_exact(&mut bytes).map_err(io)?;
            let e = f64::from_le_bytes(bytes);
            if loudness(e)>gate { total += e; count += 1; }
        }
        Ok((count>0).then(|| target-loudness(total/count as f64)))
    }
}

fn loudness(e:f64) -> f64 { -0.691+10.*math::log10(e) }

pub(super) struct Meter {
    target:f64,
    rate:u32,
    ch:usize,
    coeff:[[f64;5];2],
    state:[[[f64;2];2];8],
    gain:[f64;8],
    peak:f64,
    sum:f64,
    count:u64,
    window:std::collections::VecDeque<f64>,
    hop:u64,
    blocks:Blocks,
}

impl Meter {
    pub fn new(rate:u32,ch:usize,target:f64) -> R<Self> {
        super::Format::new(rate,ch)?;
        if !(-100.0..=0.).contains(&target) { return Err(bad("use target -100..0 LUFS")); }
        let mut gain = [1.;8];
        match ch {
            4=>gain[2..4].fill(1.41),
            5=>gain[3..5].fill(1.41),
            6..=8=>{ gain[3] = 0.; gain[4..6].fill(1.41); }
            _=>{}
        }
        Ok(Self {target,rate,ch,coeff:weights(rate),state:[[[0.;2];2];8],gain,
            peak:0.,sum:0.,count:0,window:Default::default(),hop:0,blocks:Blocks::new()?})
    }

    fn edge(&self,n:u64) -> u64 { ((u128::from(n)*u128::from(self.rate)+5)/10) as u64 }

    pub fn push(&mut self,input:&[f64]) -> R<()> {
        for frame in input.chunks_exact(self.ch) {
            let mut energy = 0.;
            for (i,&x) in frame.iter().enumerate() {
                self.peak = self.peak.max(x.abs());
                self.sum += x*x;
                let mut y = x;
                for (s,[b0,b1,b2,a1,a2]) in self.state[i].iter_mut().zip(self.coeff) {
                    let z = b0*y+s[0];
                    *s = [b1*y-a1*z+s[1],b2*y-a2*z];
                    y = z;
                }
                energy += self.gain[i]*y*y;
            }
            if !self.sum.is_finite() || !energy.is_finite() { return Err(bad("reduce measurement input magnitude")); }
            self.count = self.count.checked_add(1).ok_or_else(|| limit("sample count overflow"))?;
            self.window.push_back(energy);
            if self.count==self.edge(self.hop+4) {
                self.blocks.keep(self.window.iter().sum::<f64>()/self.window.len() as f64)?;
                let n = self.edge(self.hop+1)-self.edge(self.hop);
                self.window.drain(..n as usize);
                self.hop += 1;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> R<Levels> {
        if self.count==0 { return Err(bad("missing samples for levels")); }
        if self.hop==0 {
            self.blocks.keep(self.window.iter().sum::<f64>()/self.count as f64)?;
        }
        let peak_dbfs = 20.*math::log10(self.peak);
        let rms_dbfs = 10.*math::log10(self.sum/(self.count as f64*self.ch as f64));
        Ok(Levels {peak_dbfs,rms_dbfs,crest_db:(self.sum>0.).then(|| peak_dbfs-rms_dbfs),
            replay_gain_db:self.blocks.gain(self.target)?})
    }
}

pub fn levels(samples:&[i16],channels:usize,rate:u32,target_lufs:f64) -> R<Levels> {
    let mut meter = Meter::new(rate,channels,target_lufs)?;
    if !samples.len().is_multiple_of(channels) { return Err(bad("incomplete PCM for levels")); }
    for part in samples.chunks(1024*channels) {
        meter.push(&part.iter().map(|&v| f64::from(v)/32768.).collect::<Vec<_>>())?;
    }
    meter.finish()
}
