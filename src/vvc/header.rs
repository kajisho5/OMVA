//! Picture and slice headers (§§7.3.2.8 and 7.3.7–10).
use super::*;
use picture::{Controls,Deblock,Layout};
use sequence::{Partition,Reference};

pub(super) type References = [Vec<Reference>;2];

fn references(b: &mut Reader, s: &Sequence, p: &Picture) -> R<References> {
    let lists = &s.lists;
    let mut result = References::default();
    let mut selected = None;
    for (i,list) in result.iter_mut().enumerate() {
        let sets = &lists.sets[i];
        let signal = i == 0 || p.rpl1;
        selected = if sets.is_empty() || !(if signal { b.flag()? } else { selected.is_some() }) { None }
            else if sets.len() == 1 { Some(0) }
            else if signal { Some(b.u(width(sets.len() as u32))? as usize) }
            else { selected };
        *list = match selected {
            Some(j) => sets.get(j).ok_or_else(|| bad("invalid VVC SPS reference list index"))?.clone(),
            None => lists.entries(b,true)?,
        };
        let mut cycle = 0u32;
        for entry in list {
            if let Reference::Long(lsb,msb) = entry {
                if lsb.is_none() { *lsb = Some(b.u(lists.bits)?); }
                if b.flag()? {
                    let inc = b.ue(1 << (32-lists.bits))?;
                    cycle = cycle.checked_add(inc).ok_or_else(|| bad("VVC long-term POC cycle overflow"))?;
                    *msb = Some(cycle);
                }
            }
        }
    }
    Ok(result)
}

fn counts(lists: &References) -> [usize;2] { [lists[0].len(),lists[1].len()] }

#[derive(Clone,Copy,Default)]
pub(super) struct Weight {
    pub coded: bool, pub factor: i32, pub offset: i32, pub shift: u32,
}

#[derive(Clone,Default)]
pub(super) struct Weights(pub [Vec<[Weight;3]>;2]);

impl Weights {
    fn read(b: &mut Reader, s: &Sequence, p: &Picture, entries: [usize;2]) -> R<Self> {
        let mut weights = Self::default();
        let l = b.ue(7)? as i32;
        let c = if s.format != 0 { l+b.se(-l,7-l)? } else { l };
        for (i,&len) in entries.iter().enumerate() {
            let count = if p.control.wp_ph {
                if i == 1 && (!p.bipred || len == 0) { break; }
                let n = b.ue(len.min(15) as u32)?;
                check(n > 0,"empty VVC weight list")?;
                n
            } else { len as u32 };
            let luma = b.u(count)?;
            let chroma = if s.format != 0 { b.u(count)? } else { 0 };
            for j in (0..count).rev() {
                let mut row = [Weight::default();3];
                for (k,w) in row.iter_mut().enumerate() {
                    w.shift = if k == 0 { l } else { c } as u32;
                    w.factor = 1 << w.shift;
                    if (if k == 0 { luma } else { chroma }) & (1 << j) != 0 {
                        w.coded = true;
                        w.factor += b.se(-128,127)?;
                        w.offset = if k == 0 { b.se(-128,127)? } else {
                            (128+b.se(-512,508)?-((128*w.factor)>>w.shift)).clamp(-128,127)
                        };
                    }
                }
                weights.0[i].push(row);
            }
        }
        Ok(weights)
    }
}

#[derive(Clone,Default)]
pub(super) struct Alf {
    pub enabled: bool, pub luma: Vec<usize>,
    pub chroma: [Option<usize>;2], pub cc: [Option<usize>;2],
}

impl Alf {
    fn read(b: &mut Reader, s: &Sequence) -> R<Self> {
        let mut a = Self { enabled:b.flag()?,..Self::default() };
        if a.enabled {
            for _ in 0..b.u(3)? { a.luma.push(b.u(3)? as usize); }
            if s.format != 0 {
                let flags = [b.flag()?,b.flag()?];
                if flags[0] || flags[1] {
                    let id = b.u(3)? as usize;
                    a.chroma = flags.map(|on| on.then_some(id));
                }
            }
            if s.tools.ccalf {
                for cc in &mut a.cc { if b.flag()? { *cc = Some(b.u(3)? as usize); } }
            }
        }
        Ok(a)
    }
}

fn filter(b: &mut Reader, c: &Controls, default: Deblock) -> R<Deblock> {
    if !b.flag()? { return Ok(default); }
    let off = !c.deblock.off && b.flag()?;
    Deblock::read(b,off,c.chroma)
}

fn sao(b: &mut Reader, s: &Sequence) -> R<[bool;2]> { Ok([b.flag()?,s.format != 0 && b.flag()?]) }

fn extension(b: &mut Reader) -> R<()> {
    let n = b.ue(256)?;
    b.skip(8*n as usize)
}

fn collocated(b: &mut Reader, entries: [usize;2]) -> R<(usize,usize)> {
    let list = (entries[1] != 0 && !b.flag()?) as usize;
    let n = entries[list];
    let index = if n > 1 { b.ue(n as u32-1)? as usize } else { 0 };
    Ok((list,index))
}

fn qp(b: &mut Reader, s: &Sequence, p: &Picture) -> R<i32> {
    Ok(p.qp+b.se(-6*(s.depth as i32-8)-p.qp,63-p.qp)?)
}

pub(super) struct Header {
    pub pps: usize, pub access: bool, pub non_ref: bool, pub gdr: bool,
    pub inter: bool, pub intra: bool, pub lsb: u32, pub cycle: Option<u32>, pub recovery: u32,
    pub alf: Alf, pub lmcs: Option<usize>, pub scale_chroma: bool, pub scaling: Option<usize>,
    pub edges: [Vec<u32>;2], pub output: bool, pub lists: References,
    pub partition: [Partition;3], pub subdiv: [[u32;2];2], pub tmvp: bool, pub coloc: (usize,usize),
    pub fullpel: bool, pub zero: bool, pub bdof: bool, pub dmvr: bool, pub prof: bool,
    pub weights: Weights, pub qp: i32, pub negative: bool, pub sao: [bool;2], pub deblock: Deblock,
}

impl Header {
    pub fn read(b: &mut Reader, sequences: &[Option<Sequence>;16], pictures: &[Option<Picture>;64]) -> R<Self> {
        let access = b.flag()?;
        let non_ref = b.flag()?;
        let gdr = access && b.flag()?;
        let inter = b.flag()?;
        let intra = !inter || b.flag()?;
        let pps = b.ue(63)? as usize;
        let p = pictures[pps].as_ref().ok_or_else(|| bad("missing VVC PPS at picture header"))?;
        let s = sequences[p.sps].as_ref().ok_or_else(|| bad("missing VVC SPS at picture header"))?;
        let (t,c) = (&s.tools,&p.control);
        check(!gdr || s.gdr,"VVC gradual refresh disabled by SPS")?;
        let lsb = b.u(s.lists.bits)?;
        let recovery = if gdr { b.ue((1<<s.lists.bits)-1)? } else { 0 };
        b.skip(s.extra[0])?;
        let cycle = if s.cycle > 0 && b.flag()? { Some(b.u(s.cycle)?) } else { None };
        let alf = if t.alf && c.alf_ph { Alf::read(b,s)? } else { Alf::default() };
        let lmcs = if t.lmcs && b.flag()? { Some(b.u(2)? as usize) } else { None };
        let scale_chroma = lmcs.is_some() && s.format != 0 && b.flag()?;
        let scaling = if t.scaling && b.flag()? { Some(b.u(3)? as usize) } else { None };
        let edges = if let Some(edges) = &t.edges { edges.clone() }
            else if t.virtual_enabled && b.flag()? { sequence::boundaries(b,p.w,p.h)? }
            else { Default::default() };
        let output = !p.output || non_ref || b.flag()?;
        let lists = if c.rpl_ph { references(b,s,p)? } else { References::default() };
        let changed = t.override_partition && b.flag()?;
        let mut partition = t.partition;
        let mut subdiv = [[0;2];2];
        for (i,enabled) in [intra,inter].into_iter().enumerate() {
            if !enabled { continue; }
            if changed {
                partition[2*i] = Partition::read(b,s.min,s.ctu,false)?;
                if i == 0 {
                    partition[1] = if t.dual { Partition::read(b,s.min,s.ctu,true)? } else { partition[0] };
                }
            }
            let part = partition[2*i];
            let max = 2*(s.ctu-part.qt+part.depth);
            if p.delta { subdiv[i][0] = b.ue(max)?; }
            if !c.list.is_empty() { subdiv[i][1] = b.ue(max)?; }
        }
        let tmvp = inter && t.tmvp && b.flag()?;
        let coloc = if tmvp && c.rpl_ph { collocated(b,counts(&lists))? } else { (0,0) };
        let fullpel = inter && t.fullpel && b.flag()?;
        let signal = inter && (!c.rpl_ph || !lists[1].is_empty());
        let zero = !signal || b.flag()?;
        let bdof = t.bdof && (!t.bdof_ph || signal && !b.flag()?);
        let dmvr = t.dmvr && (!t.dmvr_ph || signal && !b.flag()?);
        let prof = t.prof && !(inter && t.prof_ph && b.flag()?);
        let weights = if inter && c.wp_ph { Weights::read(b,s,p,counts(&lists))? } else { Weights::default() };
        let qp = if c.qp_ph { qp(b,s,p)? } else { p.qp };
        let negative = t.joint && b.flag()?;
        let sao = if t.sao && c.sao_ph { sao(b,s)? } else { [false;2] };
        let deblock = if c.dbf_ph { filter(b,c,c.deblock)? } else { c.deblock };
        if c.ph_extension { extension(b)?; }
        Ok(Self { pps,access,non_ref,gdr,inter,intra,lsb,cycle,recovery,alf,lmcs,scale_chroma,scaling,
            edges,output,lists,partition,subdiv,tmvp,coloc,fullpel,zero,bdof,dmvr,prof,weights,qp,negative,sao,deblock })
    }
}

// Offsets include escape bytes, whereas the arithmetic decoder takes
// unescaped byte ranges. Header alignment ends with a nonzero byte.
fn subsets(b: &mut Reader, n: &Nal, count: usize) -> R<Vec<usize>> {
    let mut offsets = Vec::new();
    if count > 0 {
        let bits = b.ue(31)?+1;
        for _ in 0..count { offsets.push(b.u(bits)? as u64+1); }
    }
    check(b.flag()?,"missing VVC slice alignment bit")?;
    b.align()?;
    let start = b.pos()/8;
    let mut starts = vec![start];
    let mut escaped = start as u64;
    for &at in &n.escapes {
        if at as u64 >= escaped { break; }
        escaped += 1;
    }
    for offset in offsets {
        escaped += offset;
        check(escaped < (n.data.len()+n.escapes.len()) as u64,"VVC entry point beyond end of NAL")?;
        let end = escaped as usize;
        let next = end-n.escapes.partition_point(|&x| x < end);
        check(next > *starts.last().unwrap(),"empty VVC slice subset")?;
        starts.push(next);
    }
    check(*starts.last().unwrap() < n.data.len(),"missing VVC slice data")?;
    Ok(starts)
}

fn addresses(b: &mut Reader, s: &Sequence, layout: &Layout) -> R<(usize,Vec<u32>)> {
    let id = b.u(s.sub.bits)?;
    let sub = layout.ids.iter().position(|&v| v == id).ok_or_else(|| bad("unknown VVC subpicture id"))?;
    let n = if layout.rect { layout.slices[sub].len() as u32 } else { layout.count() };
    let index = b.u(width(n))?;
    check(index < n,"invalid VVC slice address")?;
    b.skip(s.extra[1])?;
    let addrs = if layout.rect { layout.slices[sub][index as usize].clone() }
        else {
            let left = n-index;
            let count = if left > 1 { b.ue(left-1)?+1 } else { 1 };
            layout.raster(index,count)
        };
    Ok((sub,addrs))
}

fn active(b: &mut Reader, kind: u32, sizes: [usize;2], default: [usize;2]) -> R<[usize;2]> {
    let mut result = [0;2];
    let n = 2-kind as usize;
    let changed = sizes[..n].iter().any(|&v| v > 1) && b.flag()?;
    for i in 0..n {
        check(sizes[i] != 0,"empty active VVC reference list")?;
        result[i] = if changed && sizes[i] > 1 { b.ue(14.min(sizes[i] as u32-1))? as usize+1 }
            else { sizes[i].min(default[i]) };
    }
    Ok(result)
}

pub(super) struct Slice {
    pub nal: u8, pub sub: usize, pub addrs: Vec<u32>, pub kind: u32, pub discard: bool,
    pub alf: Alf, pub lmcs: bool, pub scaling: bool,
    pub lists: References, pub active: [usize;2], pub swap: bool,
    pub refs: [Vec<Option<i32>>;2],
    pub coloc: (usize,usize), pub weights: Weights, pub qp: i32, pub chroma: [i32;3],
    pub cu_offset: bool, pub sao: [bool;2], pub deblock: Deblock,
    pub dep: bool, pub sign: bool, pub disable_ts: bool, pub rice: u32, pub reverse: bool,
    pub starts: Vec<usize>,
}

impl Slice {
    pub fn read(b: &mut Reader, n: &Nal, inline: bool, h: &Header, s: &Sequence, p: &Picture) -> R<Self> {
        let (c,t) = (&p.control,&s.tools);
        let (sub,addrs) = addresses(b,s,&p.layout)?;
        let kind = if h.inter { b.ue(2)? } else { 2 };
        check(kind != 2 || h.intra,"intra slice forbidden by VVC picture header")?;
        let discard = matches!(n.kind,7..=10) && b.flag()?;
        let alf = if t.alf && !c.alf_ph { Alf::read(b,s)? } else { h.alf.clone() };
        let lmcs = h.lmcs.is_some() && (inline || b.flag()?);
        let scaling = h.scaling.is_some() && (inline || b.flag()?);
        let lists = if c.rpl_ph { h.lists.clone() }
            else if !matches!(n.kind,7|8) || s.lists.idr { references(b,s,p)? }
            else { References::default() };
        let active = active(b,kind,counts(&lists),p.active)?;
        let swap = kind != 2 && p.cabac && b.flag()?;
        let mut coloc = h.coloc;
        if kind != 2 && h.tmvp {
            if !c.rpl_ph { coloc = collocated(b,active)?; }
            if kind == 1 { coloc.0 = 0; }
            check(coloc.1 < active[coloc.0],"inactive VVC collocated reference")?;
        }
        let mut weights = Weights::default();
        if kind == 1 && p.wp || kind == 0 && p.bipred {
            weights = if c.wp_ph { h.weights.clone() } else { Weights::read(b,s,p,active)? };
            let mut total = 0;
            for (list,n) in weights.0.iter().zip(active) {
                check(list.len() >= n,"missing VVC prediction weights")?;
                total += list[..n].iter().flatten().filter(|w| w.coded).count();
            }
            check(total <= 24,"too many VVC prediction weights")?;
        }
        let qp = if c.qp_ph { h.qp } else { qp(b,s,p)? };
        let mut chroma = c.qp;
        if c.slice_offsets {
            for (v,x) in chroma.iter_mut().zip(picture::qp_offsets(b,t.joint)?) {
                *v += x;
                check((-12..=12).contains(v),"VVC combined chroma QP offset out of range")?;
            }
        }
        let cu_offset = !c.list.is_empty() && b.flag()?;
        let sao = if t.sao && !c.sao_ph { sao(b,s)? } else { h.sao };
        let deblock = if c.override_filter && !c.dbf_ph { filter(b,c,h.deblock)? } else { h.deblock };
        let dep = t.dep && b.flag()?;
        let sign = t.sign && !dep && b.flag()?;
        let disable_ts = t.skip > 0 && !dep && !sign && b.flag()?;
        let rice = if !disable_ts && t.rice_sh { b.u(3)?+1 } else { 1 };
        let reverse = t.reverse && b.flag()?;
        if c.sh_extension { extension(b)?; }
        let l = &p.layout;
        let points = if s.offsets { addrs.windows(2).filter(|a| l.tile(a[0]) != l.tile(a[1])
            || s.sync && a[0]/l.stride != a[1]/l.stride).count() } else { 0 };
        let starts = subsets(b,n,points)?;
        Ok(Self { nal:n.kind,sub,addrs,kind,discard,alf,lmcs,scaling,lists,active,refs:Default::default(),swap,coloc,weights,qp,
            chroma,cu_offset,sao,deblock,dep,sign,disable_ts,rice,reverse,starts })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_offsets_count_escape_bytes() {
        // ue(2), u(3)=4, alignment one. Five escaped bytes occupy four bytes of RBSP.
        let n = Nal::read(&[0,1,0b01110010,0,0,3,2,255,128]).unwrap().unwrap();
        assert_eq!(subsets(&mut n.bits(),&n,1).unwrap(),[1,5]);
        let n = Nal::read(&[0,1,0b01110010,0,0,3,2,255]).unwrap().unwrap();
        assert!(subsets(&mut n.bits(),&n,1).is_err());
    }

    #[test]
    fn active_reference_defaults_and_override() {
        let mut b = Reader::new(&[0b01010000]);
        assert_eq!(active(&mut b,0,[2,5],[4,3]).unwrap(),[2,3]);
        assert_eq!(active(&mut b,1,[4,1],[1,1]).unwrap(),[2,0]);
        assert!(active(&mut b,0,[2,0],[1,1]).is_err());
        assert_eq!(active(&mut b,2,[2,2],[1,1]).unwrap(),[0,0]);
    }
}
