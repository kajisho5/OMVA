//! Audio blocks (§4.3.3 and E.1.2.4). Index 0 is the shared coupling spectrum.
use super::extension::Extension;
use super::{allocation::{Allocation,Bandwidth},feature,header,invalid,syntax::{information,Syntax},
    transform::synthesize,Bits,Header,R,CHANNELS,RATES};

pub(super) const WIDTH: [usize;16] = [0,5,7,3,7,4,5,6,7,8,9,10,11,12,14,16];
pub(super) const LEVELS: [usize;6] = [0,3,5,7,11,15];
pub(super) const GROUP: [usize;6] = [1,3,3,1,2,1];

#[derive(Default)]
struct Groups {
    remaining: [usize;6],
    values: [usize;6],
}

impl Groups {
    fn read(&mut self, b: &mut Bits, code: u8) -> R<f64> {
        let i = code as usize;
        if i==0 { return Ok(0.0); }
        let width = WIDTH[i];
        if i>=6 {
            let v = b.get(width)? as i32;
            let sign = 1<<(width-1);
            return Ok(f64::from((v^sign)-sign)/f64::from(sign));
        }
        let base = LEVELS[i];
        if self.remaining[i]==0 {
            let v = b.get(width)?;
            if v>=base.pow(GROUP[i] as u32) {
                return Err(invalid(&format!("mantissa index {v} for bap {i} at bit {}",b.pos-width)));
            }
            self.values[i]=v;
            self.remaining[i]=GROUP[i];
        }
        self.remaining[i]-=1;
        let digit = self.values[i]/base.pow(self.remaining[i] as u32)%base;
        Ok((2.0*digit as f64+1.0-base as f64)/base as f64)
    }
}

const REMATRIX: [usize;5] = [13,25,37,61,253];

#[derive(Default)]
struct Coupling {
    active: bool,
    selected: [bool;6],
    phase: bool,
    begin: usize,
    end: usize,
    bands: Vec<usize>,
    merged: [bool;18],
    coefficients: [[f64;18];6],
    invert: [bool;18],
}

impl Coupling {
    fn read(&mut self, b: &mut Bits, h: Header, s: &Syntax, block: usize, extension: &Extension) -> R<()> {
        let enhanced = h.enhanced();
        let changed = if enhanced { s.change[block] } else { b.bit()? };
        if !changed && !enhanced && block==0 { return Err(invalid("missing initial coupling strategy")); }
        let prev = self.selected;
        let previous_bands = self.bands.len();
        if changed {
            let on = if enhanced { s.coupled[block] } else { b.bit()? };
            if !on { *self=Self::default(); return Ok(()); }
            if h.mode<2 { return Err(invalid("coupling in mono or dual mono")); }
            if enhanced && b.bit()? { return Err(feature(&format!("enhanced coupling at block {block}"))); }
            for ch in 1..=CHANNELS[h.mode] { self.selected[ch]=(enhanced && h.mode==2) || b.bit()?; }
            if self.selected.iter().filter(|&&v| v).count()<2 { return Err(invalid("fewer than two coupled channels")); }
            self.phase=h.mode==2 && b.bit()?;
            let first = b.get(4)?;
            let end = if extension.active { (extension.begin-37)/12 } else { b.get(4)?+3 };
            if first>=end { return Err(invalid(&format!("coupling subbands {first}..{end}"))); }
            self.begin=37+12*first;
            self.end=37+12*end;
            if !self.active {
                for (i,v) in self.merged.iter_mut().enumerate() { *v=matches!(i,8|10|11|13..); }
            }
            if !enhanced || b.bit()? {
                for v in &mut self.merged[first+1..end] { *v=b.bit()?; }
            }
            self.bands.clear();
            self.bands.push(self.begin);
            for i in first+1..end {
                if !self.merged[i] { self.bands.push(37+12*i); }
            }
            self.bands.push(self.end);
            self.active=true;
        }
        if !self.active { return Ok(()); }
        let mut updated = false;
        for (ch,&had) in prev.iter().enumerate().take(CHANNELS[h.mode]+1).skip(1) {
            if !self.selected[ch] { continue; }
            if (enhanced && !had) || b.bit()? {
                let scale = 3*b.get(2)?;
                for v in &mut self.coefficients[ch][..self.bands.len()-1] {
                    let e = b.get(4)?;
                    let m = b.get(4)? as f64;
                    let f = if e==15 { m/16.0 } else { (m+16.0)/32.0 };
                    *v = 8.0*f/f64::from(1u32<<(e+scale));
                }
                updated=true;
            } else if !had || previous_bands!=self.bands.len() {
                return Err(invalid(&format!("missing coordinates for channel {ch} at block {block}")));
            }
        }
        if self.phase && updated {
            for v in &mut self.invert[..self.bands.len()-1] { *v=b.bit()?; }
        }
        Ok(())
    }
}

struct Frame {
    h: Header,
    syntax: Syntax,
    coup: Coupling,
    extension: Extension,
    remat: [bool;4],
    alloc: Allocation,
    channels: [Bandwidth;7],
}

impl Frame {
    fn exponents(&mut self, b: &mut Bits, block: usize) -> R<()> {
        let nf = CHANNELS[self.h.mode];
        let mut strategy = self.syntax.strategy[block];
        let first = usize::from(!self.coup.active);
        if !self.h.enhanced() {
            for code in &mut strategy[first..=nf] { *code=b.get(2)?; }
            if self.h.lfe { strategy[nf+1]=b.get(1)?; }
        }
        for (ch,&code) in strategy.iter().enumerate().take(self.h.channels()+1).skip(first) {
            let c = &mut self.channels[ch];
            let (start,end) = if ch==0 { (self.coup.begin,self.coup.end) }
            else if ch>nf { (0,7) }
            else if self.coup.selected[ch] { (0,self.coup.begin) }
            else if self.extension.selected[ch] { (0,self.extension.begin) }
            else if code!=0 {
                let width=b.get(6)?;
                if width>60 { return Err(invalid(&format!("bandwidth {width} at bit {}",b.pos-6))); }
                (0,73+3*width)
            } else { (0,c.end) };
            if code==0 && (c.end==0 || start!=c.start || end!=c.end) {
                return Err(invalid(&format!("invalid exponent reuse at block {block}, channel {ch}")));
            }
            c.start=start;
            c.end=end;
        }
        for (ch,&code) in strategy.iter().enumerate().take(self.h.channels()+1).skip(first) {
            if code==0 { continue; }
            self.channels[ch].expand(b,code)?;
            if ch>0 && ch<=nf { b.skip(2)?; }
        }
        Ok(())
    }

    fn parameters(&mut self, b: &mut Bits, block: usize, new_coupling: bool) -> R<()> {
        let s = &self.syntax;
        let a = &mut self.alloc;
        let start = usize::from(!self.coup.active);
        let channels = &mut self.channels[start..=self.h.channels()];
        let enhanced = self.h.enhanced();
        if s.params {
            if b.bit()? { a.read(b)?; }
            else if block==0 { return Err(invalid("missing first allocation parameters")); }
        }
        if s.snr==0 {
            a.coarse=s.coarse;
            for c in &mut *channels { c.fine=s.fine; }
        } else if (enhanced && block==0) || b.bit()? {
            a.coarse=b.get(6)? as i32;
            if s.snr==1 { a.shared=b.get(4)? as i32; }
            else {
                for c in &mut *channels {
                    c.fine=b.get(4)? as i32;
                    if !enhanced { c.gain=b.get(3)? as i32; }
                }
                if start==0 { a.coupled=Some(channels[0].fine); }
            }
        } else if block==0 || (!enhanced && new_coupling) {
            return Err(invalid(&format!("missing SNR offset at block {block}")));
        } else if s.snr==2 && new_coupling {
            channels[0].fine=a.coupled.ok_or_else(|| invalid(&format!("missing SNR offset of the coupling channel at block {block}")))?;
        }
        if s.snr==1 { for c in &mut *channels { c.fine=a.shared; } }
        if enhanced {
            let present = s.fast && b.bit()?;
            for c in channels { c.gain=if present { b.get(3)? as i32 } else { 4 }; }
            if self.h.stream_type==0 { b.optional(10)?; }
        }
        if self.coup.active {
            if (enhanced && new_coupling) || b.bit()? {
                for v in &mut a.leak { *v=768+256*b.get(3)? as i32; }
            } else if new_coupling { return Err(invalid("missing initial coupling leak")); }
        }
        if s.delta && b.bit()? {
            let mut codes = [0;6];
            let nf = CHANNELS[self.h.mode];
            for v in &mut codes[start..=nf] { *v=b.get(2)?; }
            for (c,&v) in self.channels[start..=nf].iter_mut().zip(&codes[start..]) {
                match v {
                    0 if block!=0 => {}
                    1 => c.adjust(b)?,
                    2 => c.delta.fill(0),
                    _ => return Err(invalid(&format!("delta allocation code {v} at block {block}"))),
                }
            }
        }
        if s.skip && b.bit()? {
            let bytes=b.get(9)?;
            b.skip(bytes*8)?;
        }
        Ok(())
    }

    fn block(&mut self, b: &mut Bits, index: usize, decoder: &mut Decoder, audio: &mut Audio) -> R<()> {
        let nf = CHANNELS[self.h.mode];
        let n = self.h.channels();
        let enhanced = self.h.enhanced();
        let mut short = [false;7];
        let mut dither = [false;7];
        for x in &mut short[1..=nf] { *x=self.syntax.switch && b.bit()?; }
        for x in &mut dither[1..=nf] { *x=!self.syntax.dither || b.bit()?; }
        b.optional(8)?;
        if self.h.mode==0 { b.optional(8)?; }
        if enhanced { self.extension.read(b,index,nf,self.h.mode==1)?; }
        let prior=self.coup.active;
        self.coup.read(b,self.h,&self.syntax,index,&self.extension)?;
        if !self.coup.active { self.channels[0]=Bandwidth::default(); }
        if self.h.mode==2 {
            if (enhanced && index==0) || b.bit()? {
                self.remat.fill(false);
                let limit = if self.coup.active { self.coup.begin }
                    else if self.extension.active { self.extension.begin } else { 253 };
                for (x,&start) in self.remat.iter_mut().zip(&REMATRIX) {
                    if start<limit { *x=b.bit()?; }
                }
            } else if index==0 { return Err(invalid("missing initial stereo rematrix flags")); }
        }
        self.exponents(b,index)?;
        self.parameters(b,index,!prior && self.coup.active)?;
        let start = usize::from(!self.coup.active);
        let mut bap = [[0;256];7];
        if self.alloc.coarse!=0 || self.channels[start..=n].iter().any(|c| c.fine!=0) {
            for (c,p) in self.channels[start..=n].iter().zip(&mut bap[start..=n]) {
                c.pointers(&self.alloc,&c.mask(&self.alloc),p);
            }
        }
        let mut order = Vec::with_capacity(7);
        let mut shared = false;
        for ch in 1..=n {
            order.push(ch);
            if ch<=nf && self.coup.selected[ch] && !shared { order.push(0); shared=true; }
        }
        let mut groups = Groups::default();
        let mut x = [[0.0;256];7];
        for ch in order {
            let c=&self.channels[ch];
            for i in c.start..c.end {
                let v = if bap[ch][i]==0 && dither[ch] { decoder.noise() }
                    else { groups.read(b,bap[ch][i])? };
                x[ch][i]=v/f64::from(1u32<<c.exponents[i]);
            }
        }
        for (ch,&enabled) in dither.iter().enumerate().take(nf+1).skip(1) {
            if !self.coup.selected[ch] { continue; }
            for (k,pair) in self.coup.bands.windows(2).enumerate() {
                let mut scale=self.coup.coefficients[ch][k];
                if ch==2 && self.coup.phase && self.coup.invert[k] { scale = -scale; }
                for i in pair[0]..pair[1] {
                    let v = if enabled && bap[0][i]==0 {
                        decoder.noise()/f64::from(1u32<<self.channels[0].exponents[i])
                    } else { x[0][i] };
                    x[ch][i]=v*scale;
                }
            }
        }
        if self.h.mode==2 {
            let end=self.channels[1].end.min(self.channels[2].end);
            for (flag,pair) in self.remat.iter().zip(REMATRIX.windows(2)) {
                if *flag {
                    for i in pair[0]..pair[1].min(end) {
                        let (l,r)=(x[1][i],x[2][i]);
                        x[1][i]=l+r;
                        x[2][i]=l-r;
                    }
                }
            }
        }
        for ch in 1..=n {
            if ch<=nf && self.extension.selected[ch] {
                // Dither is uniform on ±1/sqrt(2). SPX requires unit variance.
                self.extension.apply(ch,&mut x[ch],self.syntax.attenuation[ch],|| decoder.noise()*6.0f64.sqrt());
            }
            let samples = synthesize(&x[ch],short[ch],&mut decoder.delay[ch-1]);
            audio.planes[ch-1].extend(samples.map(|v| v as f32));
        }
        Ok(())
    }
}

pub struct Audio {
    pub header: Header,
    /// Unmixed, without player gain or dynamic range compression, in coding order.
    /// LFE is last. For dual mono the second value belongs to the second programme.
    pub planes: Vec<Vec<f32>>,
    pub dialnorm: [usize;2],
}

#[derive(Clone)]
pub struct Decoder {
    delay: [[f64;256];6],
    seed: u32,
    layout: Option<(usize,usize,bool)>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self { delay:[[0.0;256];6],seed:1,layout:None }
    }
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    fn noise(&mut self) -> f64 {
        self.seed^=self.seed<<13;
        self.seed^=self.seed>>17;
        self.seed^=self.seed<<5;
        f64::from(self.seed as i32)*(std::f64::consts::FRAC_1_SQRT_2/2147483648.0)
    }

    /// Decode exactly one complete syncframe. A failed call leaves the overlap intact. The
    /// samples depend on this frame and on the one before it, and on no others, so that parts
    /// of a stream can be decoded apart from each other: the noise begins anew in each frame.
    pub fn decode(&mut self, data: &[u8]) -> R<Audio> {
        let (h,mut b)=header(data)?;
        if data.len()!=h.bytes { return Err(invalid("extra data after syncframe")); }
        let layout = (h.rate,h.mode,h.lfe);
        if self.layout.is_some_and(|v| v!=layout) { return Err(feature("rate or channel layout changed")); }
        let dialnorm=information(&mut b,h)?;
        let syntax=Syntax::read(&mut b,h)?;
        let rate=RATES.iter().position(|&v| v==h.rate).unwrap();
        let mut frame = Frame {
            h,syntax,coup:Coupling::default(),extension:Extension::default(),remat:[false;4],alloc:Allocation::new(rate),
            channels:std::array::from_fn(|_| Bandwidth::default()),
        };
        let mut next=self.clone();
        next.layout=Some(layout);
        next.seed=data[data.len()-4..].iter().fold(1,|seed: u32,&byte| (seed^u32::from(byte)).wrapping_mul(0x0100_0193)).max(1);
        let mut audio=Audio { header:h,planes:(0..h.channels()).map(|_| Vec::with_capacity(h.blocks*256)).collect(),dialnorm };
        for i in 0..h.blocks { frame.block(&mut b,i,&mut next,&mut audio)?; }
        let end = b.data.len()*8-2;
        let mut tail=Bits { data:b.data,pos:end };
        let reserved = if tail.bit()? {
            tail.pos=end-14;
            14+tail.get(14)?
        } else { 0 };
        if b.pos+reserved>end { return Err(invalid(&format!("audio ends inside auxiliary data at bit {}",b.pos))); }
        *self=next;
        Ok(audio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mantissa_codes() {
        let mut b=Bits { data:&[0b0010_1000,0],pos:0 };
        let mut g=Groups::default();
        assert_eq!(g.read(&mut b,1).unwrap(),-2.0/3.0);
        assert_eq!(g.read(&mut b,1).unwrap(),0.0);
        assert_eq!(g.read(&mut b,1).unwrap(),2.0/3.0);
        assert_eq!(b.pos,5);
        for code in 1..=5 {
            assert!(g.read(&mut Bits { data:&[255],pos:0 },code).is_err());
        }
        let mut b=Bits { data:&[128,0,127,255],pos:0 };
        assert_eq!(g.read(&mut b,15).unwrap(),-1.0);
        assert_eq!(g.read(&mut b,15).unwrap(),32767.0/32768.0);
    }

    /// E.1.2.4: an offset for all channels holds for the coupling channel as well, if the
    /// coupling begins in a later block that sends no offsets.
    #[test]
    fn offsets_of_a_later_coupling() {
        let h=Header { bytes:128,rate:48000,blocks:6,mode:2,lfe:false,bsid:16,stream_type:1,substream:0 };
        for (snr,ones) in [(1,0),(2,0),(2,1)] {
            let mut syntax=Syntax::read(&mut Bits { data:&[0;32],pos:0 },Header { bsid:8,..h }).unwrap();
            (syntax.params,syntax.fast,syntax.delta,syntax.skip,syntax.snr)=(false,false,false,false,snr);
            let mut f=Frame { h,syntax,coup:Coupling::default(),extension:Extension::default(),remat:[false;4],
                alloc:Allocation::new(48000),channels:Default::default() };
            f.coup.active=ones==1;
            // csnroffst 20, and then 9 for each offset; the rest is for the leak values.
            let mut b=Bits { data:&[0b0101_0010,0b0110_0110,0b0110_0110,0b0110_0000,0],pos:0 };
            f.parameters(&mut b,0,ones==1).unwrap();
            if ones==1 {
                f.coup.active=false;
                f.channels[0]=Bandwidth::default();
                f.parameters(&mut Bits { data:&[0],pos:0 },1,false).unwrap();
            }
            f.coup.active=true;
            f.channels[0]=Bandwidth::default();
            let later=f.parameters(&mut Bits { data:&[0;2],pos:0 },2,true);
            assert_eq!(later.is_ok(),(snr,ones)!=(2,0));
            if later.is_ok() { assert_eq!([0,1,2].map(|i| f.channels[i].fine),[9;3]); }
        }
    }

    #[test]
    fn missing_strategy() {
        let mut b=Bits { data:&[0],pos:0 };
        let h=Header { bytes:128,rate:48000,blocks:6,mode:2,lfe:false,bsid:8,stream_type:0,substream:0 };
        let s=Syntax::read(&mut b,h).unwrap();
        assert!(Coupling::default().read(&mut b,h,&s,0,&Extension::default()).is_err());
    }
}
