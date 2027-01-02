//! ITU-T H.266 (01/2026), Annex B, §§7.3, 7.4, 8.3.1 and Annex D.
//! Preserve the original byte stream, including optional zero bytes. Each
//! access unit becomes one contiguous sample of the private 'VVC ' entry.
//! https://www.itu.int/rec/T-REC-H.266
use super::*;

fn check(ok:bool,message:&str) -> R<()> {
    if ok { Ok(()) } else { Err(invalid(message)) }
}

struct Bits<'a> {
    bytes:&'a [u8],
    at:usize,
}

impl Bits<'_> {
    fn skip(&mut self,n:u32) -> R<()> {
        check(n as usize<=self.bytes.len()*8-self.at,"truncated VVC syntax")?;
        self.at+=n as usize;
        Ok(())
    }

    fn u(&mut self,n:u32) -> R<u32> {
        let start=self.at;
        self.skip(n)?;
        let mut value=0;
        for i in start..self.at {
            value=(value<<1)|u32::from(self.bytes[i/8]>>(7-i%8)&1);
        }
        Ok(value)
    }

    fn flag(&mut self) -> R<bool> { Ok(self.u(1)?!=0) }

    fn ue(&mut self,max:u32) -> R<u32> {
        let mut n=0;
        while !self.flag()? {
            n+=1;
            check(n<32,"oversized VVC Exp-Golomb code")?;
        }
        let value=(1u32<<n)-1+self.u(n)?;
        check(value<=max,"out-of-range VVC Exp-Golomb value")?;
        Ok(value)
    }

    // Bypass both signed and unsigned Exp-Golomb values with the same prefix.
    fn codes(&mut self,count:u32) -> R<()> {
        for _ in 0..count { self.ue(u32::MAX)?; }
        Ok(())
    }

    fn align(&mut self) -> R<()> {
        check(self.u((8-self.at%8) as u32%8)?==0,"nonzero VVC alignment bits")
    }

    fn trailing(&mut self,extension:bool) -> R<()> {
        if extension {
            let last=self.bytes.last().copied().unwrap_or(0);
            check(last!=0,"missing VVC stop bit")?;
            let end=self.bytes.len()*8-1-last.trailing_zeros() as usize;
            check(self.at<=end,"truncated VVC extension")?;
            self.at=end;
        }
        check(self.flag()?,"missing VVC stop bit")?;
        self.align()?;
        check(self.at==self.bytes.len()*8,"data after VVC trailing bits")
    }
}

type Rate=(u32,u32);

fn reduce(scale:u32,ticks:u64) -> R<Rate> {
    check(scale!=0 && ticks!=0,"zero VVC time scale or duration")?;
    let (mut a,mut b)=(u64::from(scale),ticks);
    while b!=0 { (a,b)=(b,a%b); }
    Ok((scale/a as u32,u32::try_from(ticks/a)
        .map_err(|_|unsupported("VVC picture duration exceeds movie field"))?))
}

// general_timing_hrd_parameters and ols_timing_hrd_parameters. Only
// fixed_pic_rate_within_cvs_flag guarantees a period (§7.4.6.2, Eq. 108).
fn timing(b:&mut Bits,max:u32) -> R<Option<Rate>> {
    let tick=b.u(32)?;
    let scale=b.u(32)?;
    check(tick!=0 && scale!=0,"zero VVC clock")?;
    let sets=b.u(2)?.count_ones();
    let mut du=false;
    let mut last=0;
    if sets!=0 {
        b.skip(1)?;
        du=b.flag()?;
        b.skip(if du {20} else {8})?;
        last=b.ue(31)?;
    }
    let first=if max>0 && b.flag()? {0} else {max};
    let mut rate=None;
    for layer in first..=max {
        if b.flag()? || b.flag()? {
            let interval=b.ue(2047)?+1;
            if layer==max { rate=Some(reduce(scale,u64::from(tick)*u64::from(interval))?); }
        } else if sets!=0 && last==0 { b.skip(1)?; }
        for _ in 0..sets*(last+1) {
            b.codes(if du {4} else {2})?;
            b.skip(1)?;
        }
    }
    Ok(rate)
}

fn profile(b:&mut Bits,max:u32) -> R<()> {
    b.skip(18)?;
    if b.flag()? {
        b.skip(3)?;
        check(b.u(4)?<=8,"invalid VVC depth constraint")?;
        b.skip(64)?;
        let more=b.u(8)?;
        check(more==0 || more>=6,"invalid VVC constraint length")?;
        b.skip(more)?;
    }
    b.align()?;
    let levels=b.u(max)?.count_ones();
    b.align()?;
    b.skip(8*levels)?;
    let profiles=b.u(8)?;
    b.skip(32*profiles)
}

type Size=(u32,u32);

fn crop(b:&mut Bits,format:u32,(w,h):Size) -> R<Size> {
    let x=(b.ue(w)?+b.ue(w)?)*if matches!(format,1|2) {2} else {1};
    let y=(b.ue(h)?+b.ue(h)?)*if format==1 {2} else {1};
    check(x<w && y<h,"empty VVC conformance window")?;
    Ok((w-x,h-y))
}

fn subpictures(b:&mut Bits,w:u32,h:u32) -> R<(u32,u32)> {
    let count=b.ue((w*h).min(65536)-1)?+1;
    if count>1 {
        let separate=b.flag()?;
        let same=b.flag()?;
        let bits=64-(w-1).leading_zeros()-(h-1).leading_zeros();
        b.skip(if same {bits} else {2*(count-1)*bits})?;
        if !separate { b.skip(2*count)?; }
    }
    let bits=b.ue(15)?+1;
    check(1<<bits>=count,"too few VVC subpicture IDs")?;
    if b.flag()? && b.flag()? { b.skip(count*bits)?; }
    Ok((count,bits))
}

fn partition(b:&mut Bits) -> R<()> {
    b.ue(5)?;
    if b.ue(10)?!=0 { b.codes(2)?; }
    Ok(())
}

fn references(b:&mut Bits,vps:bool,bits:u32) -> R<()> {
    let weighted=b.u(2)?!=0;
    let long=b.flag()?;
    let inter_layer=vps && b.flag()?;
    b.skip(1)?;
    for _ in 0..if b.flag()? {1} else {2} {
        for _ in 0..b.ue(64)? {
            let n=b.ue(29)?;
            let later=long && n!=0 && b.flag()?;
            for i in 0..n {
                if inter_layer && b.flag()? {
                    b.ue(54)?;
                } else if !long || b.flag()? {
                    if b.ue(32767)?!=0 || i==0 || !weighted { b.skip(1)?; }
                } else if !later { b.skip(bits)?; }
            }
        }
    }
    Ok(())
}

fn boundaries(b:&mut Bits) -> R<()> {
    for _ in 0..2 {
        let n=b.ue(3)?;
        b.codes(n)?;
    }
    Ok(())
}

#[derive(Default,Clone,Copy)]
struct Sequence {
    coded:Size,
    display:Size,
    format:u32,
    ctu:u32,
    sub:(u32,u32),
    sh_extra:u32,
    resize:bool,
    unit:u32,
    max:u32,
    bits:u32,
    cycle:u32,
    extra:u32,
    reorder:u32,
    rate:Option<Rate>,
    fields:bool,
    gdr:bool,
    alf:bool,
    ccalf:bool,
    lmcs:bool,
    scaling:bool,
    edges:bool,
}

// Traverse the coding tools in §7.3.2.4 to reach the HRD without
// materializing transform tables, partitions or reference lists.
fn tools(b:&mut Bits,s:&mut Sequence,ctu:u32,vps:bool) -> R<bool> {
    b.skip(1)?;
    partition(b)?;
    if s.format!=0 && b.flag()? { partition(b)?; }
    partition(b)?;
    let large=ctu>5 && b.flag()?;
    let skip=b.flag()?;
    if skip { b.ue(3)?; b.skip(1)?; }
    if b.flag()? { b.skip(2)?; }
    let lfnst=b.flag()?;
    if s.format!=0 {
        let joint=b.flag()?;
        let tables=if b.flag()? {1} else {2+u32::from(joint)};
        for _ in 0..tables {
            b.codes(1)?;
            let points=b.ue(110)?+1;
            b.codes(2*points)?;
        }
    }
    b.skip(1)?;
    s.alf=b.flag()?;
    s.ccalf=s.alf && s.format!=0 && b.flag()?;
    s.lmcs=b.flag()?;
    references(b,vps,s.bits)?;
    b.skip(1)?;
    if b.flag()? { b.skip(1)?; } // temporal MVP
    let amvr=b.flag()?;
    if b.flag()? { b.skip(1)?; } // BDOF
    b.skip(1)?;
    if b.flag()? { b.skip(1)?; } // DMVR
    if b.flag()? { b.skip(1)?; } // MMVD
    let merge=6-b.ue(5)?;
    b.skip(1)?;
    if b.flag()? {
        b.ue(5)?;
        b.skip(1+u32::from(amvr))?;
        if b.flag()? { b.skip(1)?; }
    }
    b.skip(2)?;
    if merge>=2 && b.flag()? && merge>=3 { b.ue(merge-2)?; }
    b.ue(ctu-2)?;
    b.skip(3+u32::from(s.format!=0)+2*u32::from(s.format==1))?;
    let palette=b.flag()?;
    let act=s.format==3 && !large && b.flag()?;
    if skip || palette { b.ue(8)?; }
    if b.flag()? { b.ue(5)?; }
    if b.flag()? {
        let intervals=b.u(2)?+1;
        b.codes(1+2*intervals)?;
    }
    s.scaling=b.flag()?;
    if s.scaling && lfnst { b.skip(1)?; }
    if s.scaling && act && b.flag()? { b.skip(1)?; }
    b.skip(2)?;
    if b.flag()? {
        if b.flag()? { boundaries(b)?; } else { s.edges=true; }
    }
    Ok(skip)
}

fn sequence(b:&mut Bits) -> R<(usize,Sequence)> {
    let id=b.u(4)? as usize;
    let vps=b.u(4)?!=0;
    let mut s=Sequence { max:b.u(3)?,format:b.u(2)?,..Default::default() };
    let ctu=b.u(2)?+5;
    check(s.max<=6 && ctu<=7,"invalid VVC SPS sublayers or CTU size")?;
    let ptl=b.flag()?;
    check(ptl || vps,"VVC SPS lacks both profile and VPS")?;
    if ptl { profile(b,s.max)?; }
    s.gdr=b.flag()?;
    s.resize=b.flag()? && b.flag()?;
    s.ctu=ctu;
    s.sub=(1,0);
    let (w,h)=(b.ue(65535)?,b.ue(65535)?);
    check(w>0 && h>0,"zero VVC picture dimension")?;
    s.coded=(w,h);
    s.display=if b.flag()? {crop(b,s.format,s.coded)?} else {s.coded};
    if b.flag()? {
        check(!s.resize,"VVC subpictures with resolution change")?;
        s.sub=subpictures(b,w.div_ceil(1<<ctu),h.div_ceil(1<<ctu))?;
    }
    let depth=b.ue(8)?+8;
    b.skip(2)?;
    s.bits=b.u(4)?+4;
    check(s.bits<=16,"invalid VVC POC width")?;
    if b.flag()? { s.cycle=b.ue(31-s.bits)?+1; }
    for i in 0..2 {
        let n=b.u(2)?;
        check(n<=2,"reserved VVC header extension length")?;
        let count=b.u(8*n)?.count_ones();
        if i==0 { s.extra=count; } else { s.sh_extra=count; }
    }
    if ptl {
        let first=if s.max>0 && b.flag()? {0} else {s.max};
        for _ in first..=s.max {
            let size_minus_one=b.ue(15)?;
            s.reorder=b.ue(size_minus_one)?;
            b.codes(1)?;
        }
    } else {
        return Err(unsupported("VVC layer requires external VPS timing and DPB parameters"));
    }
    let unit=1<<(b.ue(ctu.min(6)-2)?+2).max(3);
    s.unit=unit;
    check(w%unit==0 && h%unit==0,"unaligned VVC picture dimensions")?;
    let skip=tools(b,&mut s,ctu,vps)?;
    if b.flag()? { s.rate=timing(b,s.max)?; }
    s.fields=b.flag()?;
    if b.flag()? {
        let size=b.ue(1023)?+1;
        b.align()?;
        b.skip(size*8)?;
    }
    let mut extension=false;
    if b.flag()? {
        let range=b.flag()?;
        extension=b.u(7)?!=0;
        if range {
            check(depth>10,"unexpected VVC range extension")?;
            b.skip(4+u32::from(skip))?;
        }
    }
    b.trailing(extension)?;
    Ok((id,s))
}

// PPS tile widths and heights repeat the last explicit value up to the
// remaining extent. The same rule applies to slices inside a single tile.
fn divisions(b:&mut Bits,mut extent:u32,explicit:u32) -> R<Vec<u32>> {
    let mut result=Vec::new();
    let mut step=0;
    while extent!=0 {
        if result.len()<explicit as usize { step=b.ue(extent-1)?+1; }
        result.push(step.min(extent));
        extent=extent.saturating_sub(step);
    }
    check(result.len()>=explicit as usize,"VVC tile dimensions exceed picture")?;
    Ok(result)
}

fn rectangles(b:&mut Bits,nx:u32,rows:&[u32],limit:u32) -> R<u32> {
    let count=b.ue(limit-1)?+1;
    let delta=count>2 && b.flag()?;
    let total=nx*rows.len() as u32;
    let (mut i,mut tile,mut height)=(0,0,1);
    while i+1<count {
        check(tile<total,"VVC slice outside tile grid")?;
        let (x,y)=(tile%nx,tile/nx);
        let width=if x+1==nx {1} else {b.ue(nx-x-1)?+1};
        let down=rows.len() as u32-y;
        if down==1 { height=1; }
        else if delta || x==0 { height=b.ue(down-1)?+1; }
        check(height<=down,"VVC rectangle outside tile grid")?;
        let h=rows[y as usize];
        let explicit=if width==1 && height==1 && h>1 {b.ue(h-1)?} else {0};
        i+=if explicit==0 {1} else {divisions(b,h,explicit)?.len() as u32};
        check(i<=count,"too many VVC slices in tile")?;
        if i<count && delta {
            let v=b.ue(2*total)?;
            check(v!=0,"zero VVC slice tile delta")?;
            tile=if v&1!=0 {tile+v.div_ceil(2)} else {tile.checked_sub(v/2)
                .ok_or_else(||invalid("negative VVC tile index"))?};
        } else {
            tile+=width;
            if tile%nx==0 { tile+=(height-1)*nx; }
        }
    }
    check(i==count || tile<total,"missing VVC tile for final slice")?;
    Ok(count)
}

#[derive(Clone,Copy)]
struct Picture {
    sps:usize,
    size:Size,
    mixed:bool,
    output:bool,
    alf:bool,
    raster:bool,
    units:u32,
}

fn picture(b:&mut Bits,sets:&[Option<Sequence>;16]) -> R<(usize,Picture)> {
    let id=b.u(6)? as usize;
    let sps=b.u(4)? as usize;
    let s=sets[sps].ok_or_else(||invalid("VVC PPS references missing SPS"))?;
    let mixed=b.flag()?;
    let (w,h)=(b.ue(s.coded.0)?,b.ue(s.coded.1)?);
    let same=(w,h)==s.coded;
    check(w!=0 && h!=0 && w%s.unit==0 && h%s.unit==0 && (same || s.resize),
        "invalid VVC PPS picture dimensions")?;
    let size=if b.flag()? {
        check(!same,"unexpected VVC PPS conformance window")?;
        crop(b,s.format,(w,h))?
    } else if same {s.display} else {(w,h)};
    if b.flag()? { b.codes(4)?; }
    let output=b.flag()?;
    let split=!b.flag()?;
    check(split || (!mixed && s.sub.0==1),"missing VVC picture partition")?;
    if b.flag()? {
        let count=if split {b.ue(65535)?+1} else {1};
        let bits=b.ue(15)?+1;
        check(s.sub==(count,bits),"VVC subpicture ID mapping differs from SPS")?;
        b.skip(count*bits)?;
    }
    let mut raster=false;
    let mut units=1;
    if split {
        check(b.u(2)?+5==s.ctu,"VVC PPS and SPS CTU sizes differ")?;
        let (x,y)=(w.div_ceil(1<<s.ctu),h.div_ceil(1<<s.ctu));
        let (nx,ny)=(b.ue(x-1)?+1,b.ue(y-1)?+1);
        let cols=divisions(b,x,nx)?.len() as u32;
        let rows=divisions(b,y,ny)?;
        let tiles=cols*rows.len() as u32;
        if tiles>1 { b.skip(1)?; raster=!b.flag()?; }
        let single=!raster && b.flag()?;
        units=if single {s.sub.0} else if raster {tiles} else {rectangles(b,cols,&rows,x*y)?};
        if raster || single || units>1 { b.skip(1)?; }
    }
    b.skip(1)?;
    b.ue(14)?;
    b.ue(14)?;
    b.skip(1)?;
    let weighted=b.u(2)?!=0;
    if b.flag()? { b.codes(1)?; }
    b.codes(1)?;
    b.skip(1)?;
    let chroma=b.flag()?;
    if chroma {
        b.codes(2)?;
        let joint=b.flag()?;
        if joint { b.codes(1)?; }
        b.skip(1)?;
        if b.flag()? {
            let n=b.ue(5)?+1;
            b.codes(n*(2+u32::from(joint)))?;
        }
    }
    if b.flag()? {
        let override_filter=b.flag()?;
        let disabled=b.flag()?;
        if split && override_filter { b.skip(1)?; }
        if !disabled { b.codes(if chroma {6} else {2})?; }
    }
    let mut alf=false;
    if split {
        let rpl=b.flag()?;
        b.skip(1)?;
        alf=b.flag()?;
        b.skip(1+u32::from(rpl && weighted))?;
    }
    b.skip(2)?;
    let extension=b.flag()?;
    b.trailing(extension)?;
    Ok((id,Picture {sps,size,mixed,output,alf,raster,units}))
}

#[derive(Clone,Copy)]
struct Header {
    s:Sequence,
    p:Picture,
    access:bool,
    gdr:bool,
    non_ref:bool,
    inter:bool,
    low:u32,
    cycle:Option<u32>,
    recovery:u32,
    output:bool,
}

fn header(b:&mut Bits,seq:&[Option<Sequence>;16],pic:&[Option<Picture>]) -> R<Header> {
    let access=b.flag()?;
    let non_ref=b.flag()?;
    let gdr=access && b.flag()?;
    let inter=b.flag()?;
    if inter { b.skip(1)?; }
    let p=pic[b.ue(63)? as usize].ok_or_else(||invalid("VVC PH references missing PPS"))?;
    let s=seq[p.sps].ok_or_else(||invalid("VVC PH references missing SPS"))?;
    check(!gdr || s.gdr,"VVC gradual refresh disabled by SPS")?;
    let low=b.u(s.bits)?;
    let recovery=if gdr {b.ue((1<<s.bits)-1)?} else {0};
    b.skip(s.extra)?;
    let cycle=if s.cycle!=0 && b.flag()? {Some(b.u(s.cycle)?)} else {None};
    if s.alf && p.alf && b.flag()? {
        let n=b.u(3)?;
        b.skip(3*n)?;
        if s.format!=0 && b.u(2)?!=0 { b.skip(3)?; }
        if s.ccalf { for _ in 0..2 { if b.flag()? { b.skip(3)?; } } }
    }
    if s.lmcs && b.flag()? { b.skip(2+u32::from(s.format!=0))?; }
    if s.scaling && b.flag()? { b.skip(3)?; }
    if s.edges && b.flag()? { boundaries(b)?; }
    let output=!p.output || non_ref || b.flag()?;
    Ok(Header {s,p,access,gdr,non_ref,inter,low,cycle,recovery,output})
}

// Annex D.3 and D.4. Parse the delay field lengths to locate the number
// of elemental display periods. Repeated pictures need a longer duration.
struct Buffering {
    cpb:u32,
    dpb:u32,
    du_cpb:u32,
    du_dpb:u32,
    concat:bool,
    max:u32,
    deltas:u32,
    alt:u32,
}

impl Buffering {
    fn read(b:&mut Bits) -> R<Self> {
        let sets=b.u(2)?.count_ones();
        let init=b.u(5)?+1;
        let cpb=b.u(5)?+1;
        let dpb=b.u(5)?+1;
        let du=b.flag()?;
        let (mut du_cpb,mut du_dpb)=(0,0);
        if du {
            let c=b.u(5)?+1;
            let d=b.u(5)?+1;
            if b.flag()? { du_cpb=c; }
            if b.flag()? { du_dpb=d; }
        }
        b.skip(1)?;
        let concat=b.flag()?;
        if concat { b.skip(init)?; }
        b.skip(cpb)?;
        let max=b.u(3)?;
        check(max<7,"invalid VVC buffering sublayer count")?;
        let deltas=if max>0 && b.flag()? {b.ue(15)?+1} else {0};
        b.skip(deltas*cpb)?;
        let count=b.ue(31)?+1;
        let layers=if max>0 && b.flag()? {max+1} else {1};
        b.skip(sets*layers*count*init*if du {4} else {2})?;
        if max>0 && b.flag()? { b.codes(max)?; }
        let alt=if b.flag()? {
            b.skip(1)?;
            sets*layers*(2*count*init+cpb+dpb)
        } else {0};
        Ok(Self {cpb,dpb,du_cpb,du_dpb,concat,max,deltas,alt})
    }

    fn periods(&self,b:&mut Bits,tid:u32) -> R<u32> {
        check(tid<=self.max,"invalid VVC picture timing sublayer")?;
        b.skip(self.cpb)?;
        let mut present=1;
        for _ in tid..self.max {
            if b.flag()? {
                present+=1;
                if self.deltas!=0 && b.flag()? {
                    b.skip(32-(self.deltas-1).leading_zeros())?;
                } else { b.skip(self.cpb)?; }
            }
        }
        b.skip(self.dpb)?;
        if self.alt!=0 && b.flag()? { b.skip(self.alt)?; }
        b.skip(self.du_dpb)?;
        if self.du_cpb!=0 {
            let last=b.ue((1<<22)-1)?;
            if last!=0 {
                let common=b.flag()?;
                if common { b.skip(self.du_cpb*present)?; }
                for i in 0..=last {
                    b.codes(1)?;
                    if !common && i<last { b.skip(self.du_cpb*present)?; }
                }
            }
        }
        if self.concat { b.skip(1)?; }
        Ok(b.u(8)?+1)
    }
}

fn sei_field(b:&mut Bits) -> R<u32> {
    let mut total=0u32;
    loop {
        let v=b.u(8)?;
        total=total.checked_add(v).ok_or_else(||invalid("VVC SEI field overflow"))?;
        if v!=255 { return Ok(total); }
    }
}

fn sei(b:&mut Bits,tid:u32,bp:&mut Option<Buffering>,periods:&mut u32) -> R<()> {
    while b.bytes.len()-b.at/8>1 {
        let typ=sei_field(b)?;
        let size=sei_field(b)?;
        let start=b.at/8;
        check(size as usize<=b.bytes.len()-start,"truncated VVC SEI payload")?;
        b.skip(size*8)?;
        let mut msg=Bits {bytes:&b.bytes[start..b.at/8],at:0};
        match typ {
            0 => *bp=Some(Buffering::read(&mut msg)?),
            1 => {
                let timing=bp.as_ref().ok_or_else(||invalid("VVC picture timing without buffering period"))?;
                *periods=timing.periods(&mut msg,tid)?;
            }
            _ => {}
        }
    }
    b.trailing(false)
}

// §8.3.1. The asymmetric half-range tests distinguish the two tie cases.
fn poc(previous:Option<i32>,bits:u32,low:u32,cycle:Option<u32>,reset:bool) -> R<i32> {
    let span=1i64<<bits;
    let low=i64::from(low);
    let upper=if let Some(n)=cycle {
        i64::from(n)*span
    } else if reset {0} else {
        let prev=i64::from(previous.ok_or_else(||invalid("missing VVC previous temporal-zero POC"))?);
        let last=prev&(span-1);
        let base=prev-last;
        if last-low>=span/2 {base+span}
        else if low-last>span/2 {base-span}
        else {base}
    };
    i32::try_from(upper+low).map_err(|_|invalid("VVC picture order count overflow"))
}

#[derive(Default)]
struct Unit {
    header:Option<Header>,
    inline:bool,
    tid:u32,
    kinds:u32,
    slices:u32,
    periods:u32,
    eos:bool,
    suffix:bool,
}

impl Unit {
    fn slice(&mut self,b:&mut Bits,kind:u8,tid:u32) -> R<()> {
        let h=self.header.ok_or_else(||invalid("missing VVC picture header before slice"))?;
        check(!self.suffix && self.tid==tid && tid<=h.s.max,"inconsistent VVC slice ordering or temporal ID")?;
        let p=h.p;
        check(self.slices<p.units,"too many VVC slices")?;
        let mut covered=1;
        if self.inline {
            check(p.units==1 || p.raster,"inline VVC header with multiple slices")?;
            covered=p.units;
        } else {
            b.skip(h.s.sub.1)?;
            if h.s.sub.0==1 || p.units==h.s.sub.0 {
                if h.s.sub.0==1 {
                    let address=b.u(32-(p.units-1).leading_zeros())?;
                    check(address==self.slices,"VVC slices are missing or out of order")?;
                }
                b.skip(h.s.sh_extra)?;
                if p.raster && p.units-self.slices>1 { covered=b.ue(p.units-self.slices-1)?+1; }
                if h.inter { b.ue(2)?; }
                if matches!(kind,7..=10) { b.skip(1)?; }
            }
        }
        check(b.bytes.len()*8-b.at>8,"truncated VVC slice")?;
        self.slices+=covered;
        self.kinds|=1<<kind;
        Ok(())
    }
}

struct Frame {
    start:u64,
    size:u32,
    poc:i32,
    duration:u32,
    sync:bool,
    output:bool,
    reset:bool,
    reorder:u32,
    pts:i64,
}

#[derive(Default)]
struct Parser {
    layer:Option<u8>,
    seq:[Option<Sequence>;16],
    pic:Vec<Option<Picture>>,
    bp:Option<Buffering>,
    start:u64,
    unit:Unit,
    eob:bool,
    after_eos:bool,
    previous:Option<i32>,
    recovery:Option<i32>,
    hide_rasl:bool,
    size:Option<Size>,
    fallback:Option<Rate>,
    scale:Option<u32>,
    frames:Vec<Frame>,
}

impl Parser {
    fn finish(&mut self,end:u64) -> R<()> {
        let unit=std::mem::take(&mut self.unit);
        let h=unit.header.ok_or_else(||invalid("VVC access unit without picture header"))?;
        check(unit.slices==h.p.units,"VVC picture missing one or more slices")?;
        let kind=unit.kinds.trailing_zeros();
        let same=unit.kinds.count_ones()==1;
        check(same!=h.p.mixed,"VVC mixed NAL types disagree with PPS")?;
        let irap=same && matches!(kind,7..=9);
        let gdr=same && kind==10;
        let leading=unit.kinds&!12==0;
        let rasl=leading && unit.kinds&8!=0;
        let fresh=self.frames.is_empty() || self.after_eos;
        check(!fresh || irap || gdr,"VVC sequence starts without random access or gradual refresh")?;
        check((!h.access || irap || gdr) && h.gdr==gdr,"VVC access flags disagree with picture type")?;
        let reset=fresh || irap && kind!=9;
        if reset { self.previous=None; self.recovery=None; }
        let current=poc(self.previous,h.s.bits,h.low,h.cycle,reset)?;
        if unit.tid==0 && !h.non_ref && !leading { self.previous=Some(current); }
        if irap { self.hide_rasl=reset; }
        if gdr && reset {
            self.recovery=Some(current.checked_add(h.recovery as i32)
                .ok_or_else(||invalid("VVC gradual recovery POC overflow"))?);
        }
        let output=h.output && !(rasl && self.hide_rasl)
            && !self.recovery.is_some_and(|limit|current<limit);
        if unit.eos { self.bp=None; }
        self.after_eos=unit.eos;
        if let (Some(rate),Some(requested))=(h.s.rate,self.fallback) {
            if rate!=requested { return Err(unsupported("requested VVC rate conflicts with SPS timing")); }
        }
        let (scale,ticks)=h.s.rate.or(self.fallback).ok_or_else(||
            unsupported("VVC has no fixed picture rate, supply pictures per second"))?;
        if self.scale.replace(scale).is_some_and(|old| old!=scale) {
            return Err(unsupported("VVC picture rate changes time base"));
        }
        let periods=unit.periods.max(1);
        check(!h.s.fields || periods==1,"repeated VVC field")?;
        let duration=ticks.checked_mul(periods)
            .ok_or_else(||unsupported("VVC sample duration exceeds movie field"))?;
        let (width,height)=h.p.size;
        let (mw,mh)=self.size.unwrap_or_default();
        self.size=Some((width.max(mw),height.max(mh)));
        let size=end-self.start;
        if size>64<<20 { return Err(unsupported("VVC access unit exceeds 64 MiB")); }
        self.frames.try_reserve(1).map_err(|_|unsupported("too many VVC pictures"))?;
        self.frames.push(Frame { start:self.start,size:size as u32,poc:current,duration,
            sync:irap || gdr && reset,output,reset,reorder:h.s.reorder,pts:0 });
        self.start=end;
        Ok(())
    }

    fn nal(&mut self,start:u64,data:&mut [u8]) -> R<()> {
        check(!self.eob,"VVC NAL unit after EOB")?;
        let [a,b,payload @ ..]=data else { return Err(invalid("short VVC NAL header")); };
        let (a,b)=(*a,*b);
        check(a&128==0 && b&7!=0,"invalid VVC NAL header")?;
        let (layer,kind,tid)=(a&63,b>>3,u32::from(b&7)-1);
        if a&64!=0 || layer>55 || matches!(kind,4..=6|11|26..) { return Ok(()); }
        check(tid==0 || !matches!(kind,7..=15|21|22),"invalid VVC temporal ID")?;
        check(payload.is_empty()==matches!(kind,21|22),"unexpected VVC NAL payload size")?;
        let mut bits=Bits {bytes:rbsp(payload)?,at:0};
        let inline=kind<=10 && bits.flag()?;
        if self.unit.slices!=0 && (inline || matches!(kind,12..=17|19|20|23)) {
            self.finish(start)?;
        }
        check(!self.unit.eos || matches!(kind,21|22),"misplaced VVC EOS")?;
        check(self.unit.header.is_none() || !matches!(kind,12..=16|19|20),
            "misplaced VVC parameter set or picture header")?;
        if kind<=10 || kind==19 {
            if self.layer.replace(layer).is_some_and(|v|v!=layer) {
                return Err(unsupported("multilayer VVC access units"));
            }
            if inline || kind==19 {
                check(self.unit.header.is_none(),"multiple VVC picture headers")?;
                self.unit.header=Some(header(&mut bits,&self.seq,&self.pic)?);
                self.unit.inline=inline;
                self.unit.tid=tid;
            }
            if kind<=10 { self.unit.slice(&mut bits,kind,tid)?; }
        } else {
            match kind {
                15 => {
                    let (id,s)=sequence(&mut bits)?;
                    self.seq[id]=Some(s);
                }
                16 => {
                    let (id,p)=picture(&mut bits,&self.seq)?;
                    self.pic[id]=Some(p);
                }
                20 => {
                    bits.skip(1)?;
                    check(bits.u(3)?<=2,"reserved VVC AUD picture type")?;
                    bits.trailing(false)?;
                }
                23 => sei(&mut bits,tid,&mut self.bp,&mut self.unit.periods)?,
                18|21|22|24|25 => {
                    check(self.unit.slices!=0,"VVC suffix before first slice")?;
                    self.unit.suffix|=kind==18;
                    self.unit.eos|=kind==21;
                    self.eob=kind==22;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn rbsp(data:&mut [u8]) -> R<&[u8]> {
    let mut zeros=0;
    let mut n=0;
    for i in 0..data.len() {
        let v=data[i];
        if zeros==2 {
            check(v>=3,"unescaped VVC start code in payload")?;
            if v==3 {
                check(data.get(i+1).is_none_or(|&v|v<=3),"invalid VVC emulation prevention byte")?;
                zeros=0;
                continue;
            }
        }
        zeros=if v==0 {zeros+1} else {0};
        data[n]=v;
        n+=1;
    }
    Ok(&data[..n])
}

// Annex B. Keep pending zeros across read boundaries. Leading and trailing
// zero bytes belong to samples, but are outside the NAL syntax.
fn scan(data:&Input,p:&mut Parser) -> R<()> {
    let mut at=0;
    let mut prefix=None;
    let mut zeros=0u64;
    let mut bytes=Vec::new();
    while at<data.length() {
        for v in data.bytes(at,65536)? {
            if v==0 { zeros+=1; }
            else if v==1 && zeros>=2 {
                if let Some(start)=prefix { p.nal(start,&mut bytes)?; }
                prefix=Some(if prefix.is_none() {0} else {at-zeros.min(3)});
                bytes.clear();
                zeros=0;
            } else {
                check(prefix.is_some(),"missing VVC Annex B start code")?;
                if zeros+bytes.len() as u64>=64<<20 { return Err(unsupported("VVC NAL exceeds 64 MiB")); }
                bytes.resize(bytes.len()+zeros as usize,0);
                bytes.push(v);
                zeros=0;
            }
            at+=1;
        }
    }
    p.nal(prefix.ok_or_else(||invalid("empty VVC byte stream"))?,&mut bytes)?;
    p.finish(at)
}

fn timeline(frames:&mut [Frame]) -> R<(Samples,Vec<Played>)> {
    let mut samples=Samples::default();
    let mut played:Vec<Played>=Vec::new();
    let (mut time,mut shown)=(0i64,0i64);
    let mut start=0;
    while start<frames.len() {
        let end=frames[start+1..].iter().position(|f|f.reset).map_or(frames.len(),|n|start+n+1);
        let group=&mut frames[start..end];
        let mut order:Vec<_>=(0..group.len()).collect();
        order.sort_unstable_by_key(|&i|group[i].poc);
        let mut pts=time;
        let mut prev=None;
        for (rank,&i) in order.iter().enumerate() {
            let f=&mut group[i];
            check(prev!=Some(f.poc),"duplicate VVC picture order count")?;
            prev=Some(f.poc);
            check(i.saturating_sub(rank)<=f.reorder as usize,"VVC reorder depth exceeds SPS")?;
            let next=pts.checked_add(i64::from(f.duration)).ok_or_else(||unsupported("VVC timeline overflow"))?;
            if f.output {
                if let Some(last)=played.last_mut().filter(|x|x.media+x.length==pts) {
                    last.length+=i64::from(f.duration);
                } else {
                    played.push(Played {start:shown,media:pts,length:i64::from(f.duration)});
                }
                shown+=i64::from(f.duration);
            }
            f.pts=pts;
            pts=next;
        }
        for f in group {
            let shift=i32::try_from(f.pts-time).map_err(|_|unsupported("VVC composition offset exceeds movie field"))?;
            samples.push(1,&Sample {offset:f.start,size:f.size,time,duration:f.duration,shift,
                sync:f.sync,depends:0,entry:0});
            time+=i64::from(f.duration);
        }
        start=end;
    }
    check(shown>0,"no output VVC pictures")?;
    Ok((samples,played))
}

pub(super) fn read(data:Input,rate:Option<Rate>) -> R<Stream> {
    let fallback=rate.map(|(n,d)|reduce(n,u64::from(d))).transpose()?;
    let mut p=Parser {pic:vec![None;64],fallback,..Default::default()};
    scan(&data,&mut p)?;
    let scale=p.scale.ok_or_else(||invalid("untimed VVC stream"))?;
    let (w,h)=p.size.ok_or_else(||invalid("missing VVC dimensions"))?;
    let (samples,played)=timeline(&mut p.frames)?;
    let mut e=[0u8;78];
    e[7]=1;
    e[24..26].copy_from_slice(&(w as u16).to_be_bytes());
    e[26..28].copy_from_slice(&(h as u16).to_be_bytes());
    e[29]=72;
    e[33]=72;
    e[41]=1;
    e[75]=24;
    e[76..].fill(255);
    Ok(Stream {data,entry:boxed(b"VVC ",&e)?,size:Some((w as f64,h as f64)),scale,
        samples,played,left_out:Vec::new()})
}

pub(super) fn write(movie:&Movie,track:&Track,out:&mut dyn Write) -> R<()> {
    let e=entry(movie,track)?;
    if &e[4..8]!=b"VVC " {
        return Err(unsupported("VVC output needs an Annex B track, ISO vvcC is unsupported"));
    }
    for s in track.samples.iter() {
        let bytes=packet(movie,&s)?;
        let prefix=bytes.iter().take_while(|&&v|v==0).count();
        check(prefix>=2 && bytes.get(prefix)==Some(&1) && bytes.len()>=prefix+3,
            "missing VVC sample start code")?;
        out.write_all(&bytes).map_err(write_failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poc_wrap_half_range_and_explicit_msb() {
        assert_eq!(poc(None,4,14,None,true).unwrap(),14);
        assert_eq!(poc(Some(14),4,6,None,false).unwrap(),22);
        assert_eq!(poc(Some(6),4,14,None,false).unwrap(),14);
        assert_eq!(poc(Some(0),4,15,None,false).unwrap(),-1);
        assert_eq!(poc(Some(-1),4,1,None,false).unwrap(),1);
        assert_eq!(poc(None,4,5,Some(2),true).unwrap(),37);
        assert!(poc(None,4,5,None,false).is_err());
        assert!(poc(Some(i32::MAX),4,0,None,false).is_err());
    }

    #[test]
    fn fixed_picture_interval_includes_tick_count() {
        // No CPBs, fixed_pic_rate_general_flag=1, ue(1) gives two ticks.
        let data=[1001u32.to_be_bytes().as_slice(),&60000u32.to_be_bytes(),&[0b0010_1000]].concat();
        let mut b=Bits {bytes:&data,at:0};
        assert_eq!(timing(&mut b,0).unwrap(),Some((30000,1001)));
        assert_eq!(b.at,70);
        // One NAL HRD, one CPB, non-fixed picture rate and zero CPB fields.
        let data=[&data[..8],&[0x80,0x08,0xc0]].concat();
        let mut b=Bits {bytes:&data,at:0};
        assert_eq!(timing(&mut b,0).unwrap(),None);
        assert!(reduce(0,1).is_err());
        assert!(reduce(25,0).is_err());
    }

    #[test]
    fn composition_uses_output_order_and_per_picture_duration() {
        let mut frames=[(0,1),(3,1),(1,2),(2,1),(0,1)].map(|(poc,duration)|Frame {
            start:0,size:10,poc,duration,sync:poc==0,output:true,reset:poc==0,reorder:2,pts:0,
        });
        let (samples,played)=timeline(&mut frames).unwrap();
        let times=samples.iter().map(|s|(s.time,s.time+i64::from(s.shift))).collect::<Vec<_>>();
        assert_eq!(times,[(0,0),(1,4),(2,1),(4,3),(5,5)]);
        assert_eq!(played.len(),1);
        assert_eq!(played[0].length,6);
        frames[0].output=false;
        let (_,played)=timeline(&mut frames).unwrap();
        assert_eq!((played[0].start,played[0].media,played[0].length),(0,1,5));
        frames[2].poc=2;
        assert!(timeline(&mut frames).is_err());
    }

    #[test]
    fn unescape_and_truncation() {
        assert_eq!(rbsp(&mut [0,0,3,0,0,3,1]).unwrap(),[0,0,0,0,1]);
        assert!(rbsp(&mut [0,0,3,4]).is_err());
        assert!(rbsp(&mut [0,0,2]).is_err());
        for bytes in [&[0,0,1][..],&[0,0,1,0,120],&[0,0,1,0,121,0x80],&[0,0,1,0,65,0x80]] {
            assert!(read(memory(bytes.to_vec()),Some((25,1))).is_err());
        }
    }
}
