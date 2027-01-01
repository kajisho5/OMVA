//! Sequence geometry and coding tools (§§7.3.2.4, 7.4.3.4).
use super::*;
use params::{Buffer,Limits,Timing};
use crate::h264::ColorInfo;

pub(super) fn width(n: u32) -> u32 { 32-n.saturating_sub(1).leading_zeros() }

pub(super) fn subsampling(format: u32) -> (u32,u32) {
    (if matches!(format,1|2) { 2 } else { 1 },if format == 1 { 2 } else { 1 })
}

pub(super) fn window(b: &mut Reader, format: u32, w: u32, h: u32) -> R<[u32;4]> {
    let (x,y) = subsampling(format);
    let offsets = [b.ue(w/x)?*x,b.ue(w/x)?*x,b.ue(h/y)?*y,b.ue(h/y)?*y];
    check(offsets[0]+offsets[1] < w && offsets[2]+offsets[3] < h,"empty VVC conformance window")?;
    Ok(offsets)
}

#[derive(Clone,Copy,Debug)]
pub(super) struct Area {
    pub x: u32, pub y: u32, pub w: u32, pub h: u32,
    pub separate: bool, pub filter: bool,
}

impl Area {
    pub fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x && y >= self.y && x < self.x+self.w && y < self.y+self.h
    }
}

pub(super) struct Subpictures {
    pub areas: Vec<Area>, pub bits: u32, pub ids: Vec<u32>,
}

pub(super) fn read_ids(b: &mut Reader, bits: u32, count: usize) -> R<Vec<u32>> {
    let ids = (0..count).map(|_| b.u(bits)).collect::<R<Vec<_>>>()?;
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    check(sorted.len() == count,"duplicate VVC subpicture id")?;
    Ok(ids)
}

impl Subpictures {
    fn read(b: &mut Reader, w: u32, h: u32, limit: u32, resize: bool) -> R<Self> {
        let whole = Area { x:0,y:0,w,h,separate:true,filter:false };
        if !b.flag()? { return Ok(Self { areas:vec![whole],bits:0,ids:vec![0] }); }
        check(!resize,"VVC subpictures with resolution changes")?;
        let n = b.ue(limit.min(w*h).min(65536)-1)?+1;
        if n > 1000 { return Err(missing("more than 1000 VVC subpictures")); }
        let independent = n == 1 || b.flag()?;
        let same = n > 1 && b.flag()?;
        let mut areas: Vec<Area> = Vec::new();
        let mut covered = vec![false;(w*h) as usize];
        for i in 0..n {
            let mut a = whole;
            if i != 0 && same {
                let first = areas[0];
                let cols = w/first.w;
                a.w = first.w;
                a.h = first.h;
                a.x = i%cols*a.w;
                a.y = i/cols*a.h;
            } else {
                if i > 0 { a.x = b.u(width(w))?; a.y = b.u(width(h))?; }
                check(a.x < w && a.y < h,"VVC subpicture origin outside frame")?;
                a.w = if i+1 < n { b.u(width(w))?+1 } else { w-a.x };
                a.h = if i+1 < n { b.u(width(h))?+1 } else { h-a.y };
            }
            check(a.x+a.w <= w && a.y+a.h <= h,"VVC subpicture exceeds frame")?;
            if !independent { a.separate = b.flag()?; a.filter = b.flag()?; }
            for y in a.y..a.y+a.h {
                for x in a.x..a.x+a.w {
                    let k = (y*w+x) as usize;
                    check(!covered[k] && (x == 0 || covered[k-1]) && (y == 0 || covered[k-w as usize]),
                        "overlapping or out-of-order VVC subpicture")?;
                    covered[k] = true;
                }
            }
            areas.push(a);
        }
        check(!covered.contains(&false),"incomplete VVC subpicture coverage")?;
        let bits = b.ue(15)?+1;
        check(bits >= width(n),"too few VVC subpicture id bits")?;
        let ids = if !b.flag()? { (0..n).collect() }
            else if b.flag()? { read_ids(b,bits,n as usize)? } else { Vec::new() };
        Ok(Self { areas,bits,ids })
    }
}

#[derive(Clone,Copy,Default)]
pub(super) struct Partition {
    pub qt: u32, pub depth: u32, pub bt: u32, pub tt: u32,
}

impl Partition {
    pub fn read(b: &mut Reader, min: u32, ctu: u32, chroma: bool) -> R<Self> {
        let qt = min+b.ue(ctu.min(6)-min)?;
        let depth = b.ue(2*(ctu-min))?;
        let (mut bt,mut tt) = (qt,qt);
        if depth != 0 {
            bt += b.ue(if chroma { ctu.min(6) } else { ctu }-qt)?;
            tt += b.ue(ctu.min(6)-qt)?;
        }
        Ok(Self { qt,depth,bt,tt })
    }
}

#[derive(Clone,Copy,Debug,PartialEq)]
pub(super) enum Reference {
    Short(i32),
    Long(Option<u32>,Option<u32>),
    Layer(u32),
}

#[derive(Default)]
pub(super) struct Lists {
    pub long: bool, pub inter_layer: bool, pub weighted: bool, pub idr: bool,
    pub max: u32, pub bits: u32, pub sets: [Vec<Vec<Reference>>;2],
}

impl Lists {
    pub fn entries(&self, b: &mut Reader, inline: bool) -> R<Vec<Reference>> {
        let n = b.ue(self.max+13)?;
        let later = self.long && n > 0 && (inline || b.flag()?);
        let mut entries = Vec::new();
        for i in 0..n {
            entries.push(if self.inter_layer && b.flag()? {
                Reference::Layer(b.ue(54)?)
            } else if !self.long || b.flag()? {
                let d = b.ue(32767)? as i32 + (i == 0 || !self.weighted) as i32;
                Reference::Short(if d != 0 && b.flag()? { -d } else { d })
            } else {
                Reference::Long(if later { None } else { Some(b.u(self.bits)?) },None)
            });
        }
        Ok(entries)
    }

    fn read(&mut self, b: &mut Reader, vps: usize) -> R<()> {
        self.long = b.flag()?;
        self.inter_layer = vps != 0 && b.flag()?;
        self.idr = b.flag()?;
        let same = b.flag()?;
        for i in 0..if same { 1 } else { 2 } {
            for _ in 0..b.ue(64)? {
                let list = self.entries(b,false)?;
                self.sets[i].push(list);
            }
        }
        if same { self.sets[1] = self.sets[0].clone(); }
        Ok(())
    }
}

// Eq. 57. Indices include the bit depth offset, values do not.
fn qp_table(b: &mut Reader, offset: i32) -> R<Vec<i32>> {
    let mut x = 26+b.se(-26-offset,36)?;
    let mut y = x;
    let mut t: Vec<_> = (-offset..=x).collect();
    for _ in 0..=b.ue((62-x) as u32)? {
        let dx = b.ue(110)? as i32+1;
        let dy = (dx-1)^b.ue(127)? as i32;
        check(x+dx <= 63 && y+dy <= 63,"VVC chroma QP pivot out of range")?;
        for i in 1..=dx { t.push(y+(dy*i+dx/2)/dx); }
        x += dx;
        y += dy;
    }
    for i in x+1..=63 { t.push((y+i-x).min(63)); }
    Ok(t)
}

pub(super) fn boundaries(b: &mut Reader, w: u32, h: u32) -> R<[Vec<u32>;2]> {
    let mut result = [Vec::new(),Vec::new()];
    for (list,n) in result.iter_mut().zip([w,h]) {
        for _ in 0..b.ue(if n > 8 { 3 } else { 0 })? {
            let pos = (b.ue(n.div_ceil(8)-2)?+1)*8;
            check(!list.contains(&pos),"duplicate VVC virtual boundary")?;
            list.push(pos);
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct Tools {
    pub override_partition: bool, pub dual: bool, pub partition: [Partition;3],
    pub large: bool, pub skip: u32, pub bdpcm: bool, pub mts: bool, pub explicit: [bool;2],
    pub lfnst: bool, pub joint: bool, pub tables: Vec<Vec<i32>>,
    pub sao: bool, pub alf: bool, pub ccalf: bool, pub lmcs: bool,
    pub wp: bool, pub bipred: bool, pub wrap: bool, pub tmvp: bool, pub sbtmvp: bool,
    pub amvr: bool, pub bdof: bool, pub bdof_ph: bool, pub smvd: bool,
    pub dmvr: bool, pub dmvr_ph: bool, pub mmvd: bool, pub fullpel: bool,
    pub merge: u32, pub sbt: bool, pub affine: bool, pub subblock: u32, pub six: bool,
    pub affine_amvr: bool, pub prof: bool, pub prof_ph: bool,
    pub bcw: bool, pub ciip: bool, pub gpm: u32, pub parallel: u32,
    pub isp: bool, pub mrl: bool, pub mip: bool, pub cclm: bool, pub collocated: [bool;2],
    pub palette: bool, pub act: bool, pub min_ts: u32, pub ibc: u32,
    pub ladf: Vec<(u32,i32)>, pub scaling: bool, pub no_lfnst: bool, pub space: Option<bool>,
    pub dep: bool, pub sign: bool, pub virtual_enabled: bool, pub edges: Option<[Vec<u32>;2]>,
    pub precision: bool, pub rice_sh: bool, pub rice_ext: bool, pub persistent: bool, pub reverse: bool,
}

impl Tools {
    fn partition(&mut self, b: &mut Reader, min: u32, ctu: u32, chroma: bool, depth: u32) -> R<()> {
        self.override_partition = b.flag()?;
        self.partition[0] = Partition::read(b,min,ctu,false)?;
        self.dual = chroma && b.flag()?;
        self.partition[1] = if self.dual { Partition::read(b,min,ctu,true)? } else { self.partition[0] };
        self.partition[2] = Partition::read(b,min,ctu,false)?;
        self.large = ctu > 5 && b.flag()?;
        if b.flag()? {
            self.skip = 1 << (b.ue(3)?+2);
            self.bdpcm = b.flag()?;
        }
        self.mts = b.flag()?;
        if self.mts { self.explicit = [b.flag()?,b.flag()?]; }
        self.lfnst = b.flag()?;
        if chroma {
            self.joint = b.flag()?;
            let n = if b.flag()? { 1 } else { 2+self.joint as usize };
            for _ in 0..n { self.tables.push(qp_table(b,6*(depth as i32-8))?); }
        }
        self.sao = b.flag()?;
        self.alf = b.flag()?;
        self.ccalf = chroma && self.alf && b.flag()?;
        self.lmcs = b.flag()?;
        self.wp = b.flag()?;
        self.bipred = b.flag()?;
        Ok(())
    }

    fn motion(&mut self, b: &mut Reader, ctu: u32) -> R<()> {
        self.wrap = b.flag()?;
        self.tmvp = b.flag()?;
        self.sbtmvp = self.tmvp && b.flag()?;
        self.amvr = b.flag()?;
        self.bdof = b.flag()?;
        self.bdof_ph = self.bdof && b.flag()?;
        self.smvd = b.flag()?;
        self.dmvr = b.flag()?;
        self.dmvr_ph = self.dmvr && b.flag()?;
        self.mmvd = b.flag()?;
        self.fullpel = self.mmvd && b.flag()?;
        self.merge = 6-b.ue(5)?;
        self.sbt = b.flag()?;
        self.affine = b.flag()?;
        self.subblock = self.sbtmvp as u32;
        if self.affine {
            self.subblock = 5-b.ue(5-self.subblock)?;
            self.six = b.flag()?;
            self.affine_amvr = self.amvr && b.flag()?;
            self.prof = b.flag()?;
            self.prof_ph = self.prof && b.flag()?;
        }
        self.bcw = b.flag()?;
        self.ciip = b.flag()?;
        if self.merge >= 2 && b.flag()? {
            self.gpm = if self.merge >= 3 { self.merge-b.ue(self.merge-2)? } else { 2 };
        }
        self.parallel = b.ue(ctu-2)?+2;
        Ok(())
    }

    fn remaining(&mut self, b: &mut Reader, format: u32, depth: u32, w: u32, h: u32) -> R<()> {
        self.isp = b.flag()?;
        self.mrl = b.flag()?;
        self.mip = b.flag()?;
        self.cclm = format != 0 && b.flag()?;
        self.collocated = if format == 1 { [b.flag()?,b.flag()?] } else { [true;2] };
        self.palette = b.flag()?;
        self.act = format == 3 && !self.large && b.flag()?;
        if self.skip > 0 || self.palette { self.min_ts = 4+6*b.ue(8)?; }
        if b.flag()? { self.ibc = 6-b.ue(5)?; }
        if b.flag()? {
            let n = b.u(2)?+1;
            self.ladf.push((0,b.se(-63,63)?));
            let mut start = 0;
            for _ in 0..n {
                let qp = b.se(-63,63)?;
                start += b.ue((1<<depth)-3)?+1;
                self.ladf.push((start,qp));
            }
        }
        self.scaling = b.flag()?;
        self.no_lfnst = self.scaling && self.lfnst && b.flag()?;
        if self.scaling && self.act && b.flag()? { self.space = Some(b.flag()?); }
        self.dep = b.flag()?;
        self.sign = b.flag()?;
        self.virtual_enabled = b.flag()?;
        if self.virtual_enabled && b.flag()? {
            let edges = boundaries(b,w,h)?;
            check(edges.iter().any(|v| !v.is_empty()),"empty VVC sequence virtual boundary set")?;
            self.edges = Some(edges);
        }
        Ok(())
    }

    fn extension(&mut self, b: &mut Reader, depth: u32) -> R<()> {
        if b.flag()? {
            let range = b.flag()?;
            let extra = b.u(7)?;
            if range {
                check(depth > 10,"VVC range extension at 10 bits or less")?;
                self.precision = b.flag()?;
                self.rice_sh = self.skip != 0 && b.flag()?;
                self.rice_ext = b.flag()?;
                self.persistent = b.flag()?;
                self.reverse = b.flag()?;
            }
            if extra != 0 { return b.tail(); }
        }
        b.end()
    }
}

#[derive(Default)]
pub(super) struct Display {
    pub color: ColorInfo,
    pub locations: Option<[u8;2]>,
    pub aspect: Option<(u16,u16)>,
}

impl Display {
    // H.274 §7.2 and H.273 Table 7.
    fn read(b: &mut Reader, format: u32) -> R<Self> {
        let len = b.ue(1023)?+1;
        b.align()?;
        let mut b = b.part(len as usize*8)?;
        let progressive = b.u(2)? == 2;
        b.skip(2)?;
        let mut result = Self::default();
        if b.flag()? {
            b.skip(1)?;
            let id = b.u(8)?;
            let (w,h) = match id {
                1..=16 => [(1,1),(12,11),(10,11),(16,11),(40,33),(24,11),(20,11),(32,11),
                    (80,33),(18,11),(15,11),(64,33),(160,99),(4,3),(3,2),(2,1)][id as usize-1],
                255 => (b.u(16)? as u16,b.u(16)? as u16),
                _ => (0,0),
            };
            if w != 0 && h != 0 { result.aspect = Some((w,h)); }
        }
        if b.flag()? { b.skip(1)?; }
        if b.flag()? {
            let (p,t,m) = (b.u(8)? as u8,b.u(8)? as u8,b.u(8)? as u8);
            result.color.colour_primaries = Some(if matches!(p,1|4..=12|22) { p } else { 2 });
            result.color.transfer_characteristics = Some(if matches!(t,1|4..=18) { t } else { 2 });
            result.color.matrix_coefficients = Some(if matches!(m,0|1|4..=17) { m } else { 2 });
            result.color.full_range = b.flag()?;
        }
        if b.flag()? {
            let top = b.ue(5)?;
            let bottom = if progressive { top } else { b.ue(5)? };
            if format == 1 {
                if top == bottom { result.color.chroma_location = Some(top as u8); }
                else { result.locations = Some([top as u8,bottom as u8]); }
            }
        }
        if b.left() > 0 { b.tail()?; }
        Ok(result)
    }
}

pub(super) struct Sequence {
    pub id: usize, pub vps: usize, pub max: u32, pub limits: Limits, pub buffer: Buffer,
    pub format: u32, pub depth: u32, pub ctu: u32, pub min: u32,
    pub gdr: bool, pub resample: bool, pub resize: bool,
    pub w: u32, pub h: u32, pub crop: [u32;4], pub sub: Subpictures,
    pub sync: bool, pub offsets: bool, pub cycle: u32, pub extra: [usize;2],
    pub lists: Lists, pub tools: Tools, pub fields: bool, pub display: Display,
}

impl Sequence {
    pub fn read(b: &mut Reader) -> R<Self> {
        let id = b.u(4)? as usize;
        let vps = b.u(4)? as usize;
        let max = b.u(3)?;
        let format = b.u(2)?;
        let ctu = b.u(2)?+5;
        check(max <= 6 && ctu <= 7,"invalid VVC SPS sublayer count or CTU size")?;
        if !b.flag()? {
            check(vps != 0,"missing VVC level without a VPS")?;
            return Err(missing("VVC dependent layer sequence without its own profile"));
        }
        let limits = Limits::read(b,true,max)?;
        let gdr = b.flag()?;
        let resample = b.flag()?;
        let resize = resample && b.flag()?;
        let (w,h) = (b.ue(u32::MAX)?,b.ue(u32::MAX)?);
        let capacity = limits.capacity(w,h)?;
        let crop = if b.flag()? { window(b,format,w,h)? } else { [0;4] };
        let sub = Subpictures::read(b,w.div_ceil(1<<ctu),h.div_ceil(1<<ctu),limits.slices,resize)?;
        let depth = b.ue(8)?+8;
        let sync = b.flag()?;
        let offsets = b.flag()?;
        let bits = b.u(4)?+4;
        check(bits <= 16,"VVC POC LSB wider than 16 bits")?;
        let cycle = if b.flag()? { b.ue(31-bits)?+1 } else { 0 };
        let mut extra = [0;2];
        for len in &mut extra {
            let n = b.u(2)?;
            check(n <= 2,"reserved VVC header extension length")?;
            *len = b.u(n*8)?.count_ones() as usize;
        }
        let each = max > 0 && b.flag()?;
        let buffer = Buffer::read(b,max,each,capacity)?;
        let min = b.ue(ctu.min(6)-2)?+2;
        let unit = 1 << min.max(3);
        check(w%unit == 0 && h%unit == 0,"unaligned VVC sequence dimensions")?;
        let mut tools = Tools::default();
        tools.partition(b,min,ctu,format != 0,depth)?;
        let mut lists = Lists { max:capacity,bits,weighted:tools.wp || tools.bipred,..Lists::default() };
        lists.read(b,vps)?;
        tools.motion(b,ctu)?;
        tools.remaining(b,format,depth,w,h)?;
        check(!resize || tools.edges.is_none(),"fixed VVC boundaries with resolution changes")?;
        if b.flag()? {
            let timing = Timing::read(b)?;
            let each = max > 0 && b.flag()?;
            timing.sublayers(b,max,each)?;
        }
        let fields = b.flag()?;
        let display = if b.flag()? { Display::read(b,format)? } else { Display::default() };
        tools.extension(b,depth)?;
        Ok(Self { id,vps,max,limits,buffer,format,depth,ctu,min,gdr,resample,resize,w,h,crop,sub,
            sync,offsets,cycle,extra,lists,tools,fields,display })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chroma_pivots_round_and_extrapolate() {
        // Start at 26. Delta input 4, delta output 3 XOR 1 = 2.
        let t = qp_table(&mut Reader::new(&[0b11001000,0b10000000]),12).unwrap();
        assert_eq!(t.len(),76);
        assert_eq!(&t[37..44],&[25,26,27,27,28,28,29]);
        assert_eq!(t[75],61);
    }

    #[test]
    fn weighted_repeated_reference_and_inline_long_term() {
        let l = Lists { long:true,weighted:true,bits:8,max:8,..Lists::default() };
        let mut b = Reader::new(&[0b00100111,0b11000000]);
        let entries = l.entries(&mut b,true).unwrap();
        assert_eq!(entries,[Reference::Short(-1),Reference::Short(0),Reference::Long(None,None)]);
        assert_eq!(b.pos(),11);
    }

    #[test]
    fn inferred_subpicture_grid() {
        // Four equal regions, 2 by 1 CTUs each, 2-bit ids in raster order.
        let mut b = Reader::new(&[0b10010011,0b01001000]);
        let s = Subpictures::read(&mut b,4,2,4,false).unwrap();
        assert_eq!(s.ids,[0,1,2,3]);
        assert!(s.areas[3].contains(3,1));
        assert!(!s.areas[3].contains(1,1));
    }
}
