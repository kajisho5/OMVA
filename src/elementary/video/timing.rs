//! The VUI clock need not be the picture rate (H.264 and H.265 Annex E).
use super::*;
use std::collections::HashMap;

fn bounded(b:&mut BitReader,limit:u32) -> R<u32> {
    let n=b.ue()?;
    if n>limit { Err(invalid("sequence parameter out of range")) } else { Ok(n) }
}

fn skip(b:&mut BitReader,n:u32) -> R<()> {
    for _ in 0..n/32 { b.bits(32)?; }
    b.bits(n%32)?;
    Ok(())
}

fn vui_start(b:&mut BitReader) -> R<()> {
    if b.bit()?!=0 && b.bits(8)?==255 { b.bits(32)?; }
    if b.bit()?!=0 { b.bit()?; }
    if b.bit()?!=0 {
        b.bits(4)?;
        if b.bit()?!=0 { b.bits(24)?; }
    }
    if b.bit()?!=0 { b.ue()?; b.ue()?; }
    Ok(())
}

fn clock(b:&mut BitReader) -> R<Rate> {
    let units=b.bits(32)?;
    let scale=b.bits(32)?;
    if units==0 || scale==0 { return Err(invalid("zero VUI clock")); }
    Ok((scale,units))
}

fn multiply((scale,units):Rate,n:u32) -> R<Rate> {
    let mut x=u64::from(scale);
    let mut y=u64::from(units)*u64::from(n);
    let (mut a,mut b)=(x,y);
    while b!=0 { (a,b)=(b,a%b); }
    x/=a;
    y/=a;
    Ok((x as u32,u32::try_from(y).map_err(|_|unsupported("VUI tick period exceeds movie duration field"))?))
}

// H.264 §7.3.2.1.1, E.1.1 and Table E-6. Do not assume a field
// duration when pic_timing SEI could select another divisor.
pub(super) fn avc(unit:&[u8],tracker:&mut type1::Type1) -> R<Option<Rate>> {
    let data=rbsp(&unit[1..]);
    let b=&mut BitReader::new(&data);
    let profile=b.bits(8)?;
    b.bits(16)?;
    let id=bounded(b,31)?;
    let (mut chroma,mut separate)=(1,false);
    if matches!(profile,100|110|122|244|44|83|86|118|128|138|139|134|135) {
        chroma=bounded(b,3)?;
        if chroma==3 { separate=b.bit()?!=0; }
        b.ue()?; b.ue()?; b.bit()?;
        if b.bit()?!=0 {
            for i in 0..if chroma==3 {12} else {8} {
                if b.bit()?==0 { continue; }
                let mut scale=8;
                for _ in 0..if i<6 {16} else {64} {
                    if scale==0 { break; }
                    scale=(scale+i64::from(b.se()?)).rem_euclid(256);
                }
            }
        }
    }
    let frame_bits=bounded(b,12)?+4;
    let cycle=match bounded(b,2)? {
        0 => { bounded(b,12)?; None }
        1 => {
            let zero=b.bit()?!=0;
            let (non_ref,bottom)=(b.se()?,b.se()?);
            let mut offsets=Vec::new();
            for _ in 0..bounded(b,255)? { offsets.push(b.se()?); }
            Some(type1::Cycle {zero,non_ref,bottom,offsets})
        }
        _ => None,
    };
    b.ue()?; b.bit()?; b.ue()?; b.ue()?;
    let frame_only=b.bit()?!=0;
    tracker.sps(id,frame_bits,frame_only,chroma,separate,cycle)?;
    if !frame_only { b.bit()?; }
    b.bit()?;
    if b.bit()?!=0 { for _ in 0..4 { b.ue()?; } }
    if b.bit()?==0 { return Ok(None); }
    vui_start(b)?;
    if b.bit()?==0 { return Ok(None); }
    let rate=clock(b)?;
    tracker.likely=Some(multiply(rate,2)?);
    if b.bit()?==0 { return Ok(None); }
    let mut hrd=false;
    for _ in 0..2 {
        if b.bit()?==0 { continue; }
        hrd=true;
        let count=bounded(b,31)?;
        b.bits(8)?;
        for _ in 0..=count { b.ue()?; b.ue()?; b.bit()?; }
        b.bits(20)?;
    }
    if hrd { b.bit()?; }
    if b.bit()?!=0 { return Ok(None); }
    multiply(rate,2).map(Some)
}

#[derive(Clone,Copy)]
struct Sequence {
    vps:u32,
    separate:bool,
    width:u32,
    rate:Option<Rate>,
    proportional:bool,
    likely:Option<Rate>,
}

fn profile(b:&mut BitReader,higher:u32) -> R<()> {
    skip(b,96)?;
    let mut sizes=[0;7];
    for size in sizes.iter_mut().take(higher as usize) {
        *size=b.bit()?*88+b.bit()?*8;
    }
    if higher>0 { b.bits((8-higher)*2)?; }
    for size in sizes { skip(b,size)?; }
    Ok(())
}

// H.265 §§7.3.4 and 7.3.7. The next predicted set uses only
// NumDeltaPocs from the preceding set. No reference pictures are allocated.
fn reference_sets(b:&mut BitReader) -> R<()> {
    let mut previous=0;
    for i in 0..bounded(b,64)? {
        if i>0 && b.bit()?!=0 {
            b.bit()?; b.ue()?;
            let mut current=0;
            for _ in 0..=previous {
                if b.bit()?!=0 || b.bit()?!=0 { current+=1; }
            }
            previous=current;
        } else {
            previous=bounded(b,16)?+bounded(b,16)?;
            for _ in 0..previous { b.ue()?; b.bit()?; }
        }
        if previous>16 { return Err(invalid("too many short-term HEVC references")); }
    }
    Ok(())
}

fn hrd(b:&mut BitReader,higher:u32) -> R<Option<u32>> {
    let streams=b.bit()?+b.bit()?;
    let sub=streams!=0 && b.bit()?!=0;
    if streams!=0 {
        if sub { b.bits(19)?; }
        b.bits(8)?;
        if sub { b.bits(4)?; }
        b.bits(15)?;
    }
    for i in 0..=higher {
        let fixed=b.bit()?!=0 || b.bit()?!=0;
        let ticks=if fixed {Some(bounded(b,2047)?+1)} else {None};
        if i==higher { return Ok(ticks); }
        let count=if fixed || b.bit()?==0 {bounded(b,31)?} else {0};
        for _ in 0..streams {
            for _ in 0..=count {
                b.ue()?; b.ue()?;
                if sub { b.ue()?; b.ue()?; }
                b.bit()?;
            }
        }
    }
    Ok(None)
}

// The rate, whether the order of the pictures counts its ticks, and the rate of one tick for
// each picture where the stream does not say how many there are.
fn timing(b:&mut BitReader,higher:u32) -> R<(Option<Rate>,bool,Option<Rate>)> {
    if b.bit()?==0 { return Ok((None,false,None)); }
    let base=clock(b)?;
    if b.bit()?==1 {
        let ticks=bounded(b,u32::MAX-1)?+1;
        return Ok((Some(multiply(base,ticks)?),true,None));
    }
    if b.bit()?!=0 {
        if let Some(n)=hrd(b,higher)? { return Ok((Some(multiply(base,n)?),false,None)); }
    }
    Ok((None,false,Some(multiply(base,1)?)))
}

// H.265 §7.3.2.1. A VPS may supply the clock omitted by the SPS.
fn video_parameters(b:&mut BitReader) -> R<(u32,Option<Rate>,bool)> {
    let id=b.bits(4)?;
    b.bits(8)?;
    let higher=b.bits(3)?;
    b.bits(17)?;
    profile(b,higher)?;
    let first=if b.bit()?==0 {higher} else {0};
    for _ in first..=higher { b.ue()?; b.ue()?; b.ue()?; }
    let layers=b.bits(6)?+1;
    let sets=bounded(b,1023)?;
    skip(b,layers*sets)?;
    if b.bit()?==0 { return Ok((id,None,false)); }
    let rate=clock(b)?;
    if b.bit()?!=0 {
        let n=bounded(b,u32::MAX-1)?+1;
        return Ok((id,Some(multiply(rate,n)?),true));
    }
    if b.ue()?>0 && b.ue()?==0 {
        if let Some(n)=hrd(b,higher)? { return Ok((id,Some(multiply(rate,n)?),false)); }
    }
    Ok((id,None,false))
}

fn sequence(b:&mut BitReader) -> R<(u32,Sequence)> {
    let vps=b.bits(4)?;
    let higher=b.bits(3)?;
    b.bit()?;
    profile(b,higher)?;
    let id=bounded(b,15)?;
    let separate=bounded(b,3)?==3 && b.bit()?!=0;
    b.ue()?; b.ue()?;
    if b.bit()?!=0 { for _ in 0..4 { b.ue()?; } }
    b.ue()?; b.ue()?;
    let width=bounded(b,12)?+4;
    let first=if b.bit()?==0 {higher} else {0};
    for _ in first..=higher { b.ue()?; b.ue()?; b.ue()?; }
    for _ in 0..6 { b.ue()?; }
    if b.bit()?!=0 && b.bit()?!=0 {
        for size in 0..4 {
            for _ in 0..if size==3 {2} else {6} {
                if b.bit()?==0 { b.ue()?; } else {
                    if size>1 { b.se()?; }
                    for _ in 0..if size==0 {16} else {64} { b.se()?; }
                }
            }
        }
    }
    b.bits(2)?;
    if b.bit()?!=0 { b.bits(8)?; b.ue()?; b.ue()?; b.bit()?; }
    reference_sets(b)?;
    if b.bit()?!=0 { for _ in 0..bounded(b,32)? { b.bits(width+1)?; } }
    b.bits(2)?;
    let (rate,proportional,likely)=if b.bit()?!=0 {
        vui_start(b)?;
        b.bit()?;
        if b.bit()?!=0 { return Err(unsupported("HEVC field sequence needs per-field timing")); }
        b.bit()?;
        if b.bit()?!=0 { for _ in 0..4 { b.ue()?; } }
        timing(b,higher)?
    } else { (None,false,None) };
    Ok((id,Sequence { vps,separate,width,rate,proportional,likely }))
}

#[derive(Default)]
pub(super) struct Hevc {
    bases:HashMap<u32,(Option<Rate>,bool)>,
    sequences:HashMap<u32,Sequence>,
    parameters:HashMap<u32,(u32,bool,u32)>,
    group:usize,
    previous:Option<(i64,i64)>,
    pub keys:Vec<(usize,i64)>,
    pub rate:Option<Option<Rate>>,
    /// What the clock suggests if there is no rate.
    pub likely:Option<Rate>,
    pub proportional:bool,
}

fn unwrap_poc((high,low):(i64,i64),lsb:i64,modulus:i64) -> i64 {
    match lsb-low {
        d if d<= -modulus/2 => high+modulus,
        d if d>modulus/2 => high-modulus,
        _ => high,
    }
}

impl Hevc {
    pub fn unit(&mut self,unit:&[u8]) -> R<()> {
        if unit.len()<3 || unit[1]&7==0 { return Err(invalid("short HEVC NAL or zero temporal_id_plus1")); }
        if unit[0]&1!=0 || unit[1]>>3!=0 { return Err(unsupported("multiple HEVC layers")); }
        let kind=unit[0]>>1&63;
        let data=rbsp(&unit[2..unit.len().min(if kind<32 {128} else {65536})]);
        let b=&mut BitReader::new(&data);
        match kind {
            32 => {
                let (id,rate,proportional)=video_parameters(b)?;
                self.bases.insert(id,(rate,proportional));
            }
            33 => {
                let (id,seq)=sequence(b)?;
                self.sequences.insert(id,seq);
            }
            34 => {
                let id=bounded(b,63)?;
                let seq=bounded(b,15)?;
                b.bit()?;
                self.parameters.insert(id,(seq,b.bit()?!=0,b.bits(3)?));
            }
            36 => self.previous=None,
            0..=9|16..=21 if b.bit()?!=0 => {
                if kind>=16 { b.bit()?; }
                let id=bounded(b,63)?;
                let &(seq,output,extra)=self.parameters.get(&id).ok_or_else(||invalid("missing HEVC PPS"))?;
                let s=self.sequences.get(&seq).ok_or_else(||invalid("missing HEVC SPS"))?;
                b.bits(extra)?;
                bounded(b,2)?;
                if output && b.bit()?==0 { return Err(unsupported("HEVC picture with pic_output_flag zero")); }
                if s.separate { b.bits(2)?; }
                let lsb=if matches!(kind,19|20) {0} else {i64::from(b.bits(s.width)?)};
                // §8.3.1. Only eligible temporal layer zero pictures
                // advance the anchor for the next wrap.
                let reset=matches!(kind,16..=20) || (kind==21 && self.previous.is_none());
                let high=if reset {
                    self.group+=1;
                    0
                } else {
                    let prev=self.previous.ok_or_else(||unsupported("HEVC stream needs an initial random-access picture"))?;
                    unwrap_poc(prev,lsb,1<<s.width)
                };
                if unit[1]&7==1 && !matches!(kind,0|2|4|6..=9) { self.previous=Some((high,lsb)); }
                let &(base,prop)=self.bases.get(&s.vps).ok_or_else(||invalid("missing HEVC VPS"))?;
                if let (Some(a),Some(b))=(base,s.rate) {
                    if !same(a,b) { return Err(invalid("HEVC VPS and SPS timing conflict")); }
                }
                let rate=s.rate.or(base);
                let proportional=prop || s.proportional;
                if self.rate.is_some_and(|r| r!=rate || self.proportional!=proportional) {
                    return Err(unsupported("HEVC timing changes within the stream"));
                }
                self.rate=Some(rate);
                self.likely=s.likely;
                self.proportional=proportional;
                self.keys.push((self.group,high+lsb));
            }
            10..=15|22..=31 => return Err(unsupported("reserved HEVC VCL unit")),
            _ => (),
        }
        Ok(())
    }
}

#[test]
fn half_range_wrap_is_asymmetric() {
    assert_eq!(unwrap_poc((0,10),2,16),16);
    assert_eq!(unwrap_poc((0,2),10,16),0);
    assert_eq!(unwrap_poc((0,2),11,16),-16);
}
