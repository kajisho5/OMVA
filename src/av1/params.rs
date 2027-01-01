//! Frame parameters following tile_info (§5.9).

use super::*;
use header::References;

const IDENTITY: [i32;6] = [0,0,65536,0,0,65536];
const DELTAS: [i32;10] = [1,0,0,0,-1,0,-1,-1,0,0];

#[derive(Default,Clone)]
pub(super) struct Params {
    pub q: i32,
    pub offsets: [[i32;2];3],
    pub qm: [u32;3],
    pub enabled: bool,
    pub update_map: bool,
    pub temporal: bool,
    pub features: [[Option<i32>;8];8],
    pub pre_skip: bool,
    pub last: usize,
    pub delta_q: Option<u32>,
    pub delta_lf: Option<u32>,
    pub multi: bool,
    pub lossless: [bool;8],
    pub level: [i32;4],
    pub sharpness: u32,
    pub lf_enabled: bool,
    pub deltas: [i32;10],
    pub cdef_bits: u32,
    pub damping: u32,
    pub strengths: [[u32;2];8],
    pub restoration: [u32;3],
    pub unit: [u32;3],
    pub select_tx: bool,
    pub select_ref: bool,
    pub skip: Option<[usize;2]>,
    pub warp: bool,
    pub reduced_tx: bool,
    pub motion: [[i32;6];7],
    pub types: [u32;7],
    pub grain: Option<Grain>,
}

fn signed(b: &mut Bits, n: u32) -> R<i32> {
    Ok((b.read(n)? << (32-n)) as i32 >> (32-n))
}

fn offset(b: &mut Bits) -> R<i32> {
    if b.flag()? { signed(b,7) } else { Ok(0) }
}

impl Params {
    pub fn read(b: &mut Bits, s: &Sequence, h: &Header, refs: &References) -> R<Self> {
        let prev = h.primary.map(|i| refs.get(i)).transpose()?.map(|r| &r.params);
        let mut p = Self { q: b.read(8)? as i32, qm: [15;3], ..Self::default() };
        p.offsets[0][0] = offset(b)?;
        if !s.format.mono {
            let diff = s.separate_uv && b.flag()?;
            p.offsets[1] = [offset(b)?,offset(b)?];
            p.offsets[2] = if diff { [offset(b)?,offset(b)?] } else { p.offsets[1] };
        }
        if b.flag()? {
            p.qm[0] = b.read(4)?;
            p.qm[1] = b.read(4)?;
            p.qm[2] = if s.separate_uv { b.read(4)? } else { p.qm[1] };
        }
        p.segmentation(b,prev)?;
        if p.q != 0 && b.flag()? {
            p.delta_q = Some(b.read(2)?);
            if !h.intrabc && b.flag()? {
                p.delta_lf = Some(b.read(2)?);
                p.multi = b.flag()?;
            }
        }
        for i in 0..8 {
            p.lossless[i] = p.index(i,p.q) == 0 && p.offsets == [[0;2];3];
        }
        let lossless = p.lossless == [true;8];
        p.deltas = DELTAS;
        if !lossless && !h.intrabc { p.filters(b,s,prev)?; }
        if (!lossless || h.up != h.width) && !h.intrabc && s.restoration {
            p.restoration(b,s)?;
        }
        p.select_tx = !lossless && b.flag()?;
        p.select_ref = !h.intra() && b.flag()?;
        if p.select_ref {
            if let Some(pair) = h.skip_pair(s) {
                if b.flag()? { p.skip = Some(pair); }
            }
        }
        p.warp = !h.intra() && !h.resilient && s.warped && b.flag()?;
        p.reduced_tx = b.flag()?;
        p.motion = [IDENTITY;7];
        if !h.intra() { p.global(b,h,prev)?; }
        if s.grain && (h.show || h.showable) && b.flag()? {
            p.grain = Some(Grain::read(b,s,h,refs)?);
        }
        Ok(p)
    }

    pub fn index(&self, segment: usize, q: i32) -> i32 {
        (q+self.features[segment][0].unwrap_or(0)).clamp(0,255)
    }

    fn segmentation(&mut self, b: &mut Bits, prev: Option<&Self>) -> R<()> {
        self.enabled = b.flag()?;
        if !self.enabled { return Ok(()); }
        self.update_map = prev.is_none() || b.flag()?;
        self.temporal = prev.is_some() && self.update_map && b.flag()?;
        if let Some(r) = prev {
            if !b.flag()? {
                self.features = r.features;
                self.pre_skip = r.pre_skip;
                self.last = r.last;
                return Ok(());
            }
        }
        for (i,features) in self.features.iter_mut().enumerate() {
            for (j,value) in features.iter_mut().enumerate() {
                if !b.flag()? { continue; }
                self.last = i;
                self.pre_skip |= j >= 5;
                *value = Some(match j {
                    0 => signed(b,9)?.max(-255),
                    1..=4 => signed(b,7)?.max(-63),
                    5 => b.read(3)? as i32,
                    _ => 0,
                });
            }
        }
        Ok(())
    }

    fn filters(&mut self, b: &mut Bits, s: &Sequence, prev: Option<&Self>) -> R<()> {
        self.level[0] = b.read(6)? as i32;
        self.level[1] = b.read(6)? as i32;
        if !s.format.mono && self.level != [0;4] {
            self.level[2] = b.read(6)? as i32;
            self.level[3] = b.read(6)? as i32;
        }
        self.sharpness = b.read(3)?;
        if let Some(r) = prev { self.deltas = r.deltas; }
        self.lf_enabled = b.flag()?;
        if self.lf_enabled && b.flag()? {
            for d in &mut self.deltas {
                if b.flag()? { *d = signed(b,7)?; }
            }
        }
        if s.cdef {
            self.damping = b.read(2)?+3;
            self.cdef_bits = b.read(2)?;
            for pair in &mut self.strengths[..1 << self.cdef_bits] {
                pair[0] = b.read(6)?;
                if !s.format.mono { pair[1] = b.read(6)?; }
            }
        }
        Ok(())
    }

    fn restoration(&mut self, b: &mut Bits, s: &Sequence) -> R<()> {
        for kind in &mut self.restoration[..if s.format.mono { 1 } else { 3 }] { *kind = b.read(2)?; }
        if self.restoration != [0;3] {
            let shift = if s.sb == 128 || b.flag()? { 1+b.read(1)? } else { 0 };
            let sub = s.format.sub == (1,1) && self.restoration[1..] != [0,0] && b.flag()?;
            self.unit = [64 << shift;3];
            if sub { self.unit[1] /= 2; self.unit[2] /= 2; }
        }
        Ok(())
    }

    fn global(&mut self, b: &mut Bits, h: &Header, prev: Option<&Self>) -> R<()> {
        for i in 0..7 {
            if !b.flag()? { continue; }
            let kind = if b.flag()? { 2 } else if b.flag()? { 1 } else { 3 };
            self.types[i] = kind;
            let old = prev.map_or(IDENTITY,|p| p.motion[i]);
            let m = &mut self.motion[i];
            let n = match kind { 1 => 2, 2 => 4, _ => 6 };
            for j in (2..n).chain(0..2) {
                let (bits,prec) = if j >= 2 { (12,15) }
                    else if kind != 1 { (12,6) }
                    else if h.high_precision { (9,3) } else { (8,2) };
                let limit = 1 << bits;
                let shift = 16-prec;
                let r = (old[j]-IDENTITY[j]) >> shift;
                let v = subexp(b,2*limit+1)? as i32;
                let diff = if r <= 0 { recenter(limit as i32+r,v)-limit as i32 }
                    else { limit as i32-recenter(limit as i32-r,v) };
                m[j] = (diff << shift)+IDENTITY[j];
            }
            if kind == 2 { m[4] = -m[3]; m[5] = m[2]; }
        }
        Ok(())
    }
}

fn subexp(b: &mut Bits, n: u32) -> R<u32> {
    let mut base = 0;
    for i in 0..=12 {
        let k = (2+i).max(3);
        if n <= base + (3 << k) { return Ok(base+ns(b,n-base)?); }
        if !b.flag()? { return Ok(base+b.read(k)?); }
        base += 1 << k;
    }
    Err(invalid("invalid AV1 global motion subexponential code"))
}

pub(super) fn recenter(r: i32, v: i32) -> i32 {
    if v > 2*r { v } else if v & 1 == 1 { r-(v+1)/2 } else { r+v/2 }
}

#[derive(Clone,Default)]
pub(super) struct Grain {
    pub seed: u32,
    pub points: [Vec<(i32,i32)>;3],
    pub from_y: bool,
    pub scaling: u32,
    pub lag: u32,
    pub ar: [Vec<i32>;3],
    pub shift: u32,
    pub scale: u32,
    pub mult: [[i32;3];2],
    pub overlap: bool,
    pub clip: bool,
}

impl Grain {
    fn read(b: &mut Bits, s: &Sequence, h: &Header, refs: &References) -> R<Self> {
        let seed = b.read(16)?;
        if h.kind == 1 && !b.flag()? {
            let i = b.read(3)? as usize;
            require(h.refs.contains(&i), "AV1 grain slot outside reference list")?;
            let mut g = refs.get(i)?.params.grain.clone().ok_or_else(|| invalid("missing AV1 grain parameters"))?;
            g.seed = seed;
            return Ok(g);
        }
        let mut g = Grain { seed, ..Self::default() };
        for i in 0..3 {
            if i == 1 {
                g.from_y = !s.format.mono && b.flag()?;
                if s.format.mono || g.from_y || (s.format.sub == (1,1) && g.points[0].is_empty()) { break; }
            }
            let n = b.read(4)?;
            require(n <= if i == 0 { 14 } else { 10 }, "too many AV1 grain points")?;
            for _ in 0..n {
                let x = b.read(8)? as i32;
                require(g.points[i].last().is_none_or(|p| p.0 < x), "unordered AV1 grain points")?;
                g.points[i].push((x,b.read(8)? as i32));
            }
        }
        if s.format.sub == (1,1) {
            require(g.points[1].is_empty() == g.points[2].is_empty(), "inconsistent AV1 chroma grain curves")?;
        }
        g.scaling = b.read(2)?+8;
        g.lag = b.read(2)?;
        let n = 2*g.lag*(g.lag+1);
        for i in 0..3 {
            if !g.points[i].is_empty() || (i > 0 && g.from_y) {
                for _ in 0..n+(i > 0 && !g.points[0].is_empty()) as u32 {
                    g.ar[i].push(b.read(8)? as i32-128);
                }
            }
        }
        g.shift = b.read(2)?+6;
        g.scale = b.read(2)?;
        for i in 0..2 {
            if !g.points[i+1].is_empty() {
                g.mult[i] = [b.read(8)? as i32-128,b.read(8)? as i32-128,b.read(9)? as i32-256];
            }
        }
        g.overlap = b.flag()?;
        g.clip = b.flag()?;
        Ok(g)
    }
}
