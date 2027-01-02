//! BSI and E-AC-3 audio frame syntax (§4.3.2 and E.1.2.2–3).
use super::{feature,invalid,tables::STRATEGY,Bits,Header,R,CHANNELS};

impl Bits<'_> {
    pub(super) fn optional(&mut self, n: usize) -> R<()> {
        if self.bit()? { self.skip(n)?; }
        Ok(())
    }
}

fn mixing(b: &mut Bits, h: Header) -> R<()> {
    if h.mode>2 { b.skip(2)?; }
    if h.mode>2 && h.mode&1!=0 { b.skip(6)?; }
    if h.mode&4!=0 { b.skip(6)?; }
    if h.lfe { b.optional(5)?; }
    if h.stream_type==0 {
        b.optional(6)?;
        if h.mode==0 { b.optional(6)?; }
        b.optional(6)?;
        match b.get(2)? {
            1 => b.skip(5)?,
            2 => b.skip(12)?,
            3 => {
                let bytes = b.get(5)?+2;
                b.skip(bytes*8)?;
            }
            _ => {}
        }
        if h.mode<2 {
            b.optional(14)?;
            if h.mode==0 { b.optional(14)?; }
        }
        if b.bit()? {
            if h.blocks==1 { b.skip(5)?; }
            else { for _ in 0..h.blocks { b.optional(5)?; } }
        }
    }
    Ok(())
}

pub(super) fn information(b: &mut Bits, h: Header) -> R<[usize;2]> {
    if h.stream_type==1 || h.substream!=0 {
        return Err(feature("E-AC-3 dependent or additional substream at bit 16"));
    }
    let mut dial = [31;2];
    for value in &mut dial[..if h.mode==0 {2} else {1}] {
        *value = b.get(5)?;
        if *value==0 { *value=31; }
        b.optional(8)?;
        if !h.enhanced() {
            b.optional(8)?;
            b.optional(7)?;
        }
    }
    if !h.enhanced() {
        b.skip(2)?;
        b.optional(14)?;
        b.optional(14)?;
    } else {
        if b.bit()? { mixing(b,h)?; }
        if b.bit()? {
            b.skip(5)?;
            if h.mode==2 { b.skip(4)?; }
            if h.mode>=6 { b.skip(2)?; }
            b.optional(8)?;
            if h.mode==0 { b.optional(8)?; }
            b.skip(1)?;
        }
        if h.stream_type==0 && h.blocks!=6 { b.skip(1)?; }
        if h.stream_type==2 && (h.blocks==6 || b.bit()?) { b.skip(6)?; }
    }
    if b.bit()? {
        let len = b.get(6)?+1;
        b.skip(len*8)?;
    }
    Ok(dial)
}

pub(super) struct Syntax {
    pub switch: bool,
    pub dither: bool,
    pub params: bool,
    pub fast: bool,
    pub delta: bool,
    pub skip: bool,
    pub snr: usize,
    pub coarse: i32,
    pub fine: i32,
    pub strategy: [[usize;7];6],
    pub change: [bool;6],
    pub attenuation: [Option<usize>;6],
    pub coupled: [bool;6],
}

impl Syntax {
    pub fn read(b: &mut Bits, h: Header) -> R<Self> {
        let mut s = Self {
            switch:true,dither:true,params:true,fast:true,delta:true,skip:true,snr:2,
            coarse:0,fine:0,strategy:[[0;7];6],change:[false;6],coupled:[false;6],attenuation:[None;6],
        };
        if !h.enhanced() { return Ok(s); }
        let nf = CHANNELS[h.mode];
        let independent = h.blocks!=6 || b.bit()?;
        let adaptive = h.blocks==6 && b.bit()?;
        s.snr = b.get(2)?;
        if s.snr==3 { return Err(invalid("reserved E-AC-3 SNR strategy")); }
        let transient = b.bit()?;
        s.switch=b.bit()?;
        s.dither=b.bit()?;
        s.params=b.bit()?;
        s.fast=b.bit()?;
        s.delta=b.bit()?;
        s.skip=b.bit()?;
        let attenuation = b.bit()?;
        if h.mode>1 {
            for i in 0..h.blocks {
                s.change[i] = i==0 || b.bit()?;
                s.coupled[i] = if s.change[i] { b.bit()? } else { s.coupled[i-1] };
            }
        }
        if independent {
            for i in 0..h.blocks {
                for code in &mut s.strategy[i][usize::from(!s.coupled[i])..=nf] { *code=b.get(2)?; }
            }
        } else {
            for ch in usize::from(!s.coupled.contains(&true))..=nf {
                let modes = STRATEGY[b.get(5)?];
                for (block,code) in s.strategy.iter_mut().zip(modes) { block[ch]=code; }
            }
        }
        if h.lfe {
            for block in &mut s.strategy[..h.blocks] { block[nf+1]=b.get(1)?; }
        }
        if h.stream_type==0 && (h.blocks==6 || b.bit()?) { b.skip(5*nf)?; }
        if adaptive {
            for ch in 0..=h.channels() {
                if ch==0 && (!s.coupled.iter().all(|v| *v) || s.change[1..].contains(&true)) { continue; }
                if s.strategy[1..].iter().all(|row| row[ch]==0) && b.bit()? {
                    return Err(feature(&format!("E-AC-3 adaptive hybrid transform on channel {ch}")));
                }
            }
        }
        if s.snr==0 { s.coarse=b.get(6)? as i32; s.fine=b.get(4)? as i32; }
        if transient {
            for _ in 0..nf {
                if b.bit()? { return Err(feature("E-AC-3 transient processing in audio frame")); }
            }
        }
        if attenuation {
            for code in &mut s.attenuation[1..=nf] {
                if b.bit()? { *code=Some(b.get(5)?); }
            }
        }
        if h.blocks>1 && b.bit()? {
            let width = (h.bytes/2).next_power_of_two().ilog2() as usize;
            b.skip((h.blocks-1)*(4+width))?;
        }
        Ok(s)
    }
}
