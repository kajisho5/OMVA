//! H.264 §§7.4.1.2.4, 8.2.1 and 8.2.1.2. A frame number counts
//! references. For order type 1 an SPS cycle and two slice deltas
//! translate it to field positions within the current output group.
use super::*;
use std::collections::HashMap;

pub(super) struct Cycle {
    pub zero:bool,
    pub non_ref:i32,
    pub bottom:i32,
    pub offsets:Vec<i32>,
}

struct Sequence {
    frame_bits:u32,
    frame_only:bool,
    chroma:bool,
    separate:bool,
    cycle:Cycle,
}

fn bounded(b:&mut BitReader,max:u32) -> R<u32> {
    let v=b.ue()?;
    if v>max { return Err(invalid("AVC order parameter exceeds its permitted range")); }
    Ok(v)
}

struct Parameters {
    sps:u32,
    both:bool,
    refs:[u32;2],
    weighted:bool,
    bipred:u32,
    redundant:bool,
}

// §7.3.2.2. Only parse through redundant_pic_cnt_present_flag.
// The length of a slice-group map must fit the actual PPS.
fn parameters(b:&mut BitReader) -> R<Parameters> {
    let sps=bounded(b,31)?;
    b.bit()?;
    let both=b.bit()?!=0;
    let groups=bounded(b,7)?;
    if groups!=0 {
        match bounded(b,6)? {
            0 => for _ in 0..=groups { b.ue()?; },
            2 => for _ in 0..groups { b.ue()?; b.ue()?; },
            3..=5 => { b.bit()?; b.ue()?; }
            6 => {
                let n=u64::from(b.ue()?)+1;
                let bits=n*u64::from(32-groups.leading_zeros());
                if bits>b.bits_remaining() as u64 { return Err(invalid("truncated AVC slice-group map")); }
                b.skip(bits as u32);
            }
            _ => (),
        }
    }
    let refs=[bounded(b,31)?+1,bounded(b,31)?+1];
    let weighted=b.bit()?!=0;
    let bipred=b.bits(2)?;
    if bipred==3 { return Err(invalid("reserved AVC weighted_bipred_idc")); }
    b.se()?; b.se()?; b.se()?;
    b.bits(2)?;
    Ok(Parameters { sps,both,refs,weighted,bipred,redundant:b.bit()?!=0 })
}

// §§7.3.3.1–3. Walk the variable-length headers up to and including
// reference marking. Operation 5 changes both the current and next POC.
fn marking(b:&mut BitReader,p:&Parameters,kind:u32,chroma:bool,idr:bool) -> R<bool> {
    if idr {
        b.bits(2)?;
        return Ok(false);
    }
    if kind==1 { b.bit()?; }
    let lists=match kind { 0|3=>1,1=>2,_=>0 };
    let mut counts=p.refs;
    let refs=&mut counts[..lists];
    if lists!=0 && b.bit()?!=0 {
        for n in refs.iter_mut() { *n=bounded(b,31)?+1; }
    }
    for &count in refs.iter() {
        if b.bit()?!=0 {
            for i in 0..=count {
                if bounded(b,3)?==3 { break; }
                if i==count { return Err(invalid("too many AVC reference list modifications")); }
                b.ue()?;
            }
        }
    }
    if (lists==1 && p.weighted) || (lists==2 && p.bipred==1) {
        bounded(b,7)?;
        if chroma { bounded(b,7)?; }
        for &count in refs.iter() {
            for _ in 0..count {
                if b.bit()?!=0 { b.se()?; b.se()?; }
                if chroma && b.bit()?!=0 { for _ in 0..4 { b.se()?; } }
            }
        }
    }
    let (mut clear,mut changed,mut current)=(false,false,false);
    if b.bit()?!=0 {
        loop {
            let op=bounded(b,6)?;
            match op {
                0 => break,
                1..=3 if !clear => {
                    changed=true;
                    b.ue()?;
                    if op==3 { b.ue()?; }
                }
                4 => { b.ue()?; }
                5 if !changed && !clear && !current => clear=true,
                6 if !current => { current=true; b.ue()?; }
                _ => return Err(invalid("conflicting AVC reference marking operations")),
            }
        }
    }
    Ok(clear)
}

#[derive(Clone,Copy,PartialEq,Eq)]
struct Picture {
    pps:u32,
    number:u32,
    field:Option<bool>,
    reference:bool,
    idr:Option<u32>,
    delta:[i32;2],
}

fn header(b:&mut BitReader,nal:u8,kind:u32,pps:u32,p:&Parameters,s:&Sequence) -> R<(Picture,bool)> {
    if s.separate && b.bits(2)?==3 { return Err(invalid("reserved AVC colour plane")); }
    let number=b.bits(s.frame_bits)?;
    let field=if !s.frame_only && b.bit()?!=0 {Some(b.bit()?!=0)} else {None};
    let reference=nal&0x60!=0;
    let idr=if nal&31==5 {
        if number!=0 || !reference || !matches!(kind,2|4) { return Err(invalid("bad AVC IDR slice")); }
        Some(bounded(b,65535)?)
    } else { None };
    let mut delta=[0;2];
    if !s.cycle.zero {
        delta[0]=b.se()?;
        if p.both && field.is_none() { delta[1]=b.se()?; }
    }
    if p.redundant && b.ue()?!=0 {
        return Err(unsupported("redundant AVC coded pictures with order type 1"));
    }
    let clear=reference && marking(b,p,kind,s.chroma,idr.is_some())?;
    Ok((Picture {pps,number,field,reference,idr,delta},clear))
}

impl Cycle {
    // Equations 7-12 and 8-7 through 8-10. Count complete cycles and
    // then the inclusive prefix of the final cycle. A non-reference
    // picture reuses the preceding reference position.
    fn range(&self,p:Picture,offset:i64) -> R<(i64,i64)> {
        let mut expected=0i128;
        if !self.offsets.is_empty() {
            let n=self.offsets.len() as i64;
            let absolute=(offset+i64::from(p.number)-i64::from(!p.reference)).max(0);
            let sum=|v:&[i32]| v.iter().copied().map(i128::from).sum::<i128>();
            expected=sum(&self.offsets)*i128::from(absolute/n)+sum(&self.offsets[..(absolute%n) as usize]);
        }
        if !p.reference { expected+=i128::from(self.non_ref); }
        let base=expected+i128::from(p.delta[0]);
        let bottom=base+i128::from(self.bottom)+i128::from(p.delta[1]);
        let (lo,hi)=match p.field {
            None=>(base.min(bottom),base.max(bottom)),
            Some(true)=>(bottom,bottom),
            Some(false)=>(base,base),
        };
        if lo<i128::from(i32::MIN) || hi>i128::from(i32::MAX) {
            return Err(invalid("AVC field order count exceeds signed 32 bits"));
        }
        Ok((lo as i64,hi as i64))
    }
}

#[derive(Default)]
struct Order {
    previous:Option<Picture>,
    previous_clear:bool,
    pending:bool,
    number:u32,
    offset:i64,
    group:usize,
    high:i64,
    spans:Vec<(usize,i64,i64)>,
}

impl Order {
    fn picture(&mut self,s:&Sequence,p:Picture,clear:bool,separated:bool) -> R<()> {
        if !separated && self.previous==Some(p) {
            if self.previous_clear!=clear { return Err(invalid("inconsistent AVC marking across slices")); }
            return Ok(());
        }
        if p.idr.is_some() {
            self.number=0;
            self.offset=0;
        } else if self.previous.is_none() {
            return Err(unsupported("AVC order type 1 needs an initial IDR picture"));
        } else if self.number>p.number {
            self.offset+=1i64<<s.frame_bits;
            if self.offset>i64::from(i32::MAX) { return Err(invalid("AVC frame number offset overflow")); }
        }
        self.number=p.number;
        let (mut lo,mut hi)=s.cycle.range(p,self.offset)?;
        if p.idr.is_some() && lo!=0 { return Err(invalid("AVC IDR order count is not zero")); }
        if clear || p.idr.is_some() {
            if clear {
                if lo<=self.high { return Err(invalid("AVC MMCO 5 precedes earlier output")); }
                self.number=0;
                self.offset=0;
                hi-=lo;
                lo=0;
            }
            self.group+=1;
            self.high=hi;
        }
        self.high=self.high.max(hi);
        if self.pending {
            let completes=self.previous.is_some_and(|f| f.number==p.number &&
                p.field==f.field.map(|bottom|!bottom) && p.reference==f.reference && p.idr.is_none());
            if !completes || clear || self.previous_clear {
                return Err(unsupported("unpaired AVC field or reset within a field pair"));
            }
            let last=self.spans.last_mut().ok_or_else(||invalid("missing first AVC field"))?;
            last.1=last.1.min(lo);
            last.2=last.2.max(hi);
            self.pending=false;
        } else {
            self.spans.push((self.group,lo,hi));
            self.pending=p.field.is_some();
        }
        self.previous=Some(p);
        self.previous_clear=clear;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Type1 {
    sequences:HashMap<u32,Sequence>,
    parameters:HashMap<u32,R<Parameters>>,
    separated:bool,
    other:bool,
    order:Order,
    /// The pictures per second that the clock suggests, whether or not the stream keeps to them.
    pub likely:Option<(u32,u32)>,
}

impl Type1 {
    pub fn sps(&mut self,id:u32,frame_bits:u32,frame_only:bool,chroma:u32,separate:bool,cycle:Option<Cycle>) -> R<()> {
        if let Some(cycle)=cycle {
            if !(4..=16).contains(&frame_bits) || cycle.offsets.len()>255 {
                return Err(invalid("invalid AVC type 1 order cycle"));
            }
            self.sequences.insert(id,Sequence { frame_bits,frame_only,chroma:chroma!=0 && !separate,separate,cycle });
        } else {
            self.sequences.remove(&id);
        }
        Ok(())
    }

    pub fn unit(&mut self,unit:&[u8]) -> R<()> {
        let (&nal,payload)=unit.split_first().ok_or_else(||invalid("empty AVC NAL"))?;
        let kind=nal&31;
        self.separated|=matches!(kind,6..=9|14..=18);
        if kind==8 {
            // Defer errors until this set is actually selected by a
            // type 1 slice. The existing reader handles types 0 and 2.
            let bytes=rbsp(payload);
            let mut b=BitReader::new(&bytes);
            if let Ok(id)=bounded(&mut b,255) { self.parameters.insert(id,parameters(&mut b)); }
        }
        if !matches!(kind,1|2|5) { return Ok(()); }
        if self.sequences.is_empty() { self.other=true; return Ok(()); }
        let bytes=rbsp(payload);
        let mut b=BitReader::new(&bytes);
        b.ue()?;
        let slice=bounded(&mut b,9)?%5;
        let id=bounded(&mut b,255)?;
        let p=self.parameters.get(&id).ok_or_else(||invalid("missing AVC PPS"))?.as_ref().map_err(Clone::clone)?;
        let Some(s)=self.sequences.get(&p.sps) else { self.other=true; return Ok(()); };
        let (pic,clear)=header(&mut b,nal,slice,id,p,s)?;
        self.order.picture(s,pic,clear,std::mem::take(&mut self.separated))
    }

    pub fn active(&self) -> bool {
        !self.order.spans.is_empty() || (!self.sequences.is_empty() && !self.other)
    }

    pub fn keys(self) -> R<Vec<(usize,i64)>> {
        if self.other { return Err(unsupported("AVC switches picture order types")); }
        if self.order.pending { return Err(unsupported("missing complementary AVC field")); }
        let mut spans=self.order.spans;
        let keys=spans.iter().map(|&(group,lo,_)|(group,lo)).collect();
        // §8.2.1: fields of a frame must be consecutive in output.
        spans.sort_unstable();
        if spans.windows(2).any(|p| p[0].0==p[1].0 && p[0].2>=p[1].1) {
            return Err(invalid("overlapping AVC picture order counts"));
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_units_and_reset() {
        // Main, four-bit frame_num. A reference advances four field
        // positions. Non-references display two positions earlier.
        let mut t=Type1::default();
        let sps=[0x67,0x4d,0,10,0xd0,0xa9,8,0x23,0xc8];
        t.unit(&sps).unwrap();
        timing::avc(&sps,&mut t).unwrap();
        assert!(t.active());
        t.unit(&[0x68,0xde,0x38,0x80]).unwrap();
        // Slice prefixes through dec_ref_pic_marking. The fourth one
        // has adaptive reference marking with operations 5 and 0.
        let idr=&[0x65,0xb8,0x72,0x1a][..];
        let p=&[0x41,0xe3,0x8c,0x3e][..];
        let b=&[1,0xa9,0x61,0x83,0x10][..];
        let reset=&[0x41,0xb9,0x73,0x61,0xa0][..];
        for slice in [idr,p,b,reset,p,b] { t.unit(slice).unwrap(); }
        assert_eq!(t.keys().unwrap(),[(1,0),(1,4),(1,2),(2,0),(2,4),(2,2)]);
    }

    #[test]
    fn cycle_wrap_and_two_deltas() {
        let cycle=Cycle { zero:false,non_ref:-1,bottom:2,offsets:vec![3,5,-1] };
        let pic=Picture { pps:0,number:0,field:None,reference:true,idr:None,delta:[1,-4] };
        // absFrameNum 16 is five complete cycles and one more entry.
        assert_eq!(cycle.range(pic,16).unwrap(),(37,39));
        assert_eq!(cycle.range(Picture {reference:false,..pic},16).unwrap(),(33,35));
        let no_cycle=Cycle { offsets:vec![],..cycle };
        assert_eq!(no_cycle.range(pic,16).unwrap(),(-1,1));
    }

    #[test]
    fn opposite_fields_share_the_earlier_position() {
        let mut t=Type1::default();
        let s=Sequence {
            frame_bits:4,frame_only:false,chroma:true,separate:false,
            cycle:Cycle { zero:false,non_ref:0,bottom:1,offsets:vec![4] },
        };
        let idr=Picture { pps:0,number:0,field:Some(false),reference:true,idr:Some(0),delta:[0,0] };
        let second=Picture { idr:None,field:Some(true),..idr };
        for p in [idr,second,Picture { number:15,..second },
            Picture { number:15,field:Some(false),..second },
            Picture { number:0,field:None,..second }] {
            t.order.picture(&s,p,false,false).unwrap();
        }
        assert_eq!(t.keys().unwrap(),[(1,0),(1,60),(1,64)]);
    }

    #[test]
    fn no_silent_fallback_for_incomplete_headers() {
        let mut t=Type1::default();
        t.sps(0,4,true,1,false,None).unwrap();
        t.unit(&[0x65,0x80]).unwrap();
        assert!(!t.active());
        let mut t=Type1::default();
        t.sps(0,4,true,1,false,Some(Cycle { zero:false,non_ref:-2,bottom:1,offsets:vec![4] })).unwrap();
        t.unit(&[0x68,0xde,0x38,0x80]).unwrap();
        assert!(t.unit(&[0x65,0xb8]).is_err());
        t.unit(&[0x65,0xb8,0x72,0x1a]).unwrap();
        // A truncated memory-management operation must not be taken for
        // an ordinary reference picture.
        assert!(t.unit(&[0x41,0xb9,0x73]).is_err());
    }
}
