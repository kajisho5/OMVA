//! CELT and hybrid layer boundaries and spectral primitives, RFC 6716.
use super::{invalid,parse,range::Range,silk,R};
use crate::unsupported;
mod coefficients;
use coefficients::*;

fn limit(s:&str) -> crate::PErr { unsupported("unsupported_format",s) }

#[derive(Clone,Copy,Debug)]
pub struct Band {
    pub width:usize,
    /// Maximum allocation in eighths of a bit.
    pub cap:usize,
    /// Both parameter pairs in RFC table order, without inferring probability scaling.
    pub energy_models:[[u8;2];2],
}

#[derive(Clone,Copy,Debug)]
pub struct Mode {
    lm:usize,
    stereo:bool,
    pub first:usize,
    pub end:usize,
}

impl Mode {
    pub fn new(config:u8,stereo:bool) -> R<Self> {
        let (lm,first,end) = match config {
            12..=15=>(2+usize::from(config&1),17,if config<=13 {19} else {21}),
            16..=31=>(usize::from(config&3),0,[13,17,19,21][usize::from(config-16)/4]),
            _=>return Err(invalid("not a CELT or hybrid configuration")),
        };
        Ok(Self {lm,first,end,stereo})
    }

    pub fn band(self,i:usize) -> R<Band> {
        const WIDTH:[usize;21] = [1,1,1,1,1,1,1,1,2,2,2,2,4,4,4,6,6,8,12,18,22];
        if i>=WIDTH.len() || !(self.first..self.end).contains(&i) { return Err(invalid("uncoded band")); }
        let width = WIDTH[i]<<self.lm;
        let offset = 21*(2*self.lm+usize::from(self.stereo))+i;
        let cap = (usize::from(CACHE_CAPS50[offset])+64)*width*(1+usize::from(self.stereo))/4;
        let params = |intra:usize| {
            let at = 42*(2*self.lm+intra)+2*i;
            [E_PROB_MODEL[at],E_PROB_MODEL[at+1]]
        };
        Ok(Band { width,cap,energy_models:[params(0),params(1)] })
    }

    pub fn adjustment(self,transient:bool,select:bool,changed:bool) -> i8 {
        TF_SELECT_TABLE[8*self.lm+4*usize::from(transient)+2*usize::from(select)+usize::from(changed)]
    }

    pub fn intensity_cost(self) -> R<usize> {
        let n = self.end.checked_sub(self.first).ok_or_else(|| invalid("invalid band interval"))?;
        if n>21 { return Err(invalid("invalid band count")); }
        Ok(if self.stereo {usize::from(LOG2_FRAC_TABLE[n])} else {0})
    }
}

/// Unrank an unsplit pyramid codeword, before unit normalization (§4.3.4.2).
pub fn pulses(n:usize,k:usize,index:u32) -> R<Vec<i32>> {
    if !(1..=176).contains(&n) || k>2048 { return Err(limit("PVQ dimension or pulse count out of range")); }
    let mut v = vec![vec![0u64;k+1];n+1];
    for row in &mut v { row[0] = 1; }
    for i in 1..=n {
        for j in 1..=k {
            let size = v[i-1][j]+v[i][j-1]+v[i-1][j-1];
            if size>u64::from(u32::MAX) { return Err(limit("PVQ codebook needs split decoding")); }
            v[i][j] = size;
        }
    }
    let mut rank = u64::from(index);
    if rank>=v[n][k] { return Err(invalid("PVQ rank outside codebook")); }
    let mut out = vec![];
    let mut left = k;
    for dim in (1..=n).rev() {
        let half = (v[dim-1][left]+v[dim][left])/2;
        let sign = if rank>=half { rank-=half; -1 } else { 1 };
        let mut base = half-v[dim-1][left];
        let start = left;
        while base>rank {
            if left==0 { return Err(invalid("PVQ rank underflow")); }
            left -= 1;
            base = base.checked_sub(v[dim-1][left]).ok_or_else(|| invalid("PVQ count underflow"))?;
        }
        out.push(sign*(start-left) as i32);
        rank -= base;
    }
    Ok(out)
}

#[derive(Debug,PartialEq,Eq)]
pub struct Redundancy {
    pub at_start:bool,
    pub bytes:usize,
}

#[derive(Debug)]
pub struct Prefix {
    pub mode:Mode,
    pub redundancy:Option<Redundancy>,
    pub silence:bool,
    pub range:u32,
    pub consumed_eighths:usize,
}

fn header(frame:&[u8],mode:Mode,duration:usize) -> R<Prefix> {
    if frame.len()<2 { return Err(limit("CELT loss concealment or short frame")); }
    let mut redundancy = None;
    let mut r;
    let silence;
    if mode.first==17 {
        // Hybrid SILK always uses wideband. The range state continues
        // across the speech and transform layers (§4.5.1).
        (_,r) = silk::layer(frame,2,duration,mode.stereo)?;
        if r.tell()+37<=8*frame.len() && r.bit(12) {
            let at_start = r.bit(1);
            let bytes = 2+r.uint(256)? as usize;
            if r.tell()+8*bytes>8*frame.len() { return Err(invalid("hybrid redundancy exceeds frame")); }
            redundancy = Some(Redundancy {at_start,bytes});
        }
        silence = false;
    } else {
        r = Range::new(frame);
        silence = r.bit(15);
    }
    Ok(Prefix {mode,redundancy,silence,range:r.rng,consumed_eighths:r.eighths()})
}

/// Locate the independent 5 ms CELT streams in SILK and hybrid packets.
/// The start flag describes where the stream is mixed, not where it is stored.
pub fn redundancy(packet:&[u8]) -> R<Vec<Option<(Redundancy,Prefix)>>> {
    let p = parse(packet)?;
    if p.config>=16 { return Err(invalid("redundancy requires SILK or hybrid")); }
    let band = usize::from(p.config/4);
    let config = match p.config { 0..=3=>17,4..=11=>21,12..=13=>25,_=>29 };
    let mode = Mode::new(config,p.stereo)?;
    p.frames.iter().map(|frame| {
        let info = if p.config<12 {
            let (_,mut r) = silk::layer(frame,band,p.duration,p.stereo)?;
            if r.tell()+17>frame.len()*8 { return Ok(None); }
            let at_start = r.bit(1);
            Redundancy { at_start,bytes:frame.len()-r.tell().div_ceil(8) }
        } else {
            match header(frame,Mode::new(p.config,p.stereo)?,p.duration)?.redundancy {
                None=>return Ok(None),
                Some(info)=>info,
            }
        };
        let prefix = header(&frame[frame.len()-info.bytes..],mode,240)?;
        Ok(Some((info,prefix)))
    }).collect()
}

/// Inspect the layer boundary. A prefix range is not a final packet range.
pub fn inspect(packet:&[u8]) -> R<Vec<Prefix>> {
    let p = parse(packet)?;
    let mode = Mode::new(p.config,p.stereo)?;
    p.frames.iter().map(|frame| header(frame,mode,p.duration)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codewords() {
        let mut found = std::collections::BTreeSet::new();
        for i in 0..18 {
            let x = pulses(3,2,i).unwrap();
            assert_eq!(x.iter().map(|n| n.abs()).sum::<i32>(),2);
            assert!(found.insert(x));
        }
        assert!(pulses(3,2,18).is_err());
        assert!(pulses(176,176,0).is_err());
        assert_eq!(pulses(1,5,0).unwrap(),[5]);
        assert_eq!(pulses(1,5,1).unwrap(),[-5]);
    }

    #[test]
    fn budgets() {
        let m = Mode::new(16,false).unwrap();
        let b = m.band(0).unwrap();
        assert_eq!(b.width,1);
        assert_eq!(b.cap,72);
        assert_eq!(b.energy_models[0],[72,127]);
        let h = Mode::new(15,true).unwrap();
        assert_eq!(h.first,17);
        assert!(h.band(16).is_err());
        assert_eq!(h.band(20).unwrap().width,176);
        assert_eq!(h.adjustment(true,false,false),3);
        assert_eq!(h.intensity_cost().unwrap(),19);
    }

    #[test]
    fn separate_range() {
        for config in [0,4,8] {
            let mut packet = vec![config<<3,0,0];
            assert!(redundancy(&packet).unwrap()[0].is_none());
            packet.extend([0;40]);
            let (info,prefix) = redundancy(&packet).unwrap().pop().unwrap().unwrap();
            assert!(!info.at_start && info.bytes>=2);
            assert_eq!(prefix.mode.end,if config==0 {13} else {17});
            assert!(!prefix.silence);
            let at = packet.len()-info.bytes;
            packet[at..].fill(255);
            let (_,prefix) = redundancy(&packet).unwrap().pop().unwrap().unwrap();
            assert!(prefix.silence);
        }
    }

    #[test]
    fn silence() {
        for config in 16u8..=31 {
            let mut d = super::super::Decoder::new();
            for stereo in [false,true] {
                let packet = [(config<<3)|(u8::from(stereo)<<2),255,254];
                let p = inspect(&packet).unwrap();
                assert!(p[0].silence);
                assert_eq!(p[0].consumed_eighths,128);
                let a = d.decode(&packet).unwrap();
                assert_eq!(a.range,1<<24);
                assert_eq!(a.samples,vec![0;(120usize<<(config&3))*(1+usize::from(stereo))]);
            }
        }
    }
}
