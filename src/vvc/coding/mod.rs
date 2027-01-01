//! Slice data (§7.3.11). All block positions here use the luma grid.
use super::*;
use adaptation::Adaptation;
use cabac::{Cabac,Models};

mod tree;
mod filter;
mod deblock;
mod unit;
mod residual;
mod transform;
mod matrices;
mod weights;
mod predict;
mod ibc;
mod mapping;
mod palette;
mod motion;
mod affine;
use affine::Affine;
mod inter;
mod interpolate;
mod taps;
use motion::Motion;
pub(super) use motion::MotionField;

#[derive(Clone,Copy,Default,Debug)]
struct Rect { x: usize, y: usize, w: usize, h: usize }

impl Rect {
    fn plane(self, (sx,sy): (usize,usize)) -> Self {
        Self { x:self.x/sx,y:self.y/sy,w:self.w/sx,h:self.h/sy }
    }
}

#[derive(Clone,Copy,Default)]
struct Cell {
    w: u8, h: u8, qt: u8, affine: u32, subblock: bool, mip: bool, isp: bool, skip: bool,
    tb: deblock::Block, pos: [u8;2], bdpcm: bool, ciip: bool, palette: bool,
    intra: bool, ibc: bool, bv: [i16;2], mode: u8, qp: i8,
}

struct Grid {
    stride: usize, data: Vec<Cell>,
}

impl Grid {
    fn new(w: usize, h: usize) -> Self {
        Self { stride:w/4,data:vec![Cell::default();w/4*(h/4)] }
    }

    fn at(&self, x: usize, y: usize) -> Cell { self.data[y/4*self.stride+x/4] }

    fn mark(&mut self, r: Rect, cell: Cell) {
        for y in r.y/4..(r.y+r.h)/4 {
            let start = y*self.stride+r.x/4;
            for c in &mut self.data[start..start+r.w/4] {
                *c = Cell { pos:[r.x as u8,r.y as u8],tb:c.tb,..cell };
            }
        }
    }
}

#[derive(Clone,Copy,Default)]
struct Sao {
    kind: u32, class: u32, offset: [i32;4],
}

#[derive(Clone,Copy,Default)]
struct Ctb {
    slice: usize, tile: usize, sao: [Sao;3], alf: [Option<usize>;3], cc: [usize;2],
}

struct Surface {
    affine: Vec<Affine>,
    vectors: Vec<Motion>,
    refined: Vec<Option<[[i32;2];2]>>,
    grid: [Grid;2], units: Vec<Ctb>, planes: Vec<Vec<u16>>,
}

struct Coding<'a,'b> {
    s: &'a Sequence, p: &'a Picture, h: &'a Header, sh: &'a Slice,
    poc: i32, dpb: &'a Dpb<Stored>, history: Vec<Motion>,
    aps: &'a Adaptation, canvas: &'b mut Surface,
    c: Cabac<'a>, ctu: usize, max_tb: usize, sub: (usize,usize),
    addr: usize, slice: usize, tile: usize,
    ibc: ibc::Buffer, curve: Option<&'a adaptation::Curve>,
    palettes: [Vec<[u16;3]>;2],
    prev_qp: i32, qpred: Option<i32>, stat: [u32;3], qg: (usize,usize), delta: Option<i32>, offsets: Option<[i32;3]>,
}

// With wavefront synchronization the next column of the preceding row
// might not have been decoded yet (§6.4.4).
fn reachable(addr: usize, other: usize, stride: usize, sync: bool) -> bool {
    other <= addr && (!sync || other%stride <= addr%stride)
}

#[test]
fn wavefront_excludes_above_right_ctu() {
    assert!(reachable(5,2,4,false));
    assert!(!reachable(5,2,4,true));
    assert!(reachable(5,1,4,true));
    assert!(reachable(5,4,4,true));
    assert!(!reachable(5,6,4,false));
}

impl Coding<'_,'_> {
    fn available(&self, addr: usize) -> bool {
        let ctb = &self.canvas.units[addr];
        ctb.slice == self.slice && ctb.tile == self.tile
    }

    fn neighbour(&self, plane: usize, x: usize, y: usize) -> Option<Cell> {
        if x >= self.p.w as usize || y >= self.p.h as usize { return None; }
        let addr = y/self.ctu*self.p.layout.stride as usize+x/self.ctu;
        if addr != self.addr && (!self.available(addr)
            || !reachable(self.addr,addr,self.p.layout.stride as usize,self.s.sync)) { return None; }
        let cell = self.canvas.grid[plane].at(x,y);
        (cell.w != 0).then_some(cell)
    }

    fn neighbours(&self, plane: usize, r: Rect) -> [Option<Cell>;2] {
        [self.neighbour(plane,r.x.wrapping_sub(1),r.y),self.neighbour(plane,r.x,r.y.wrapping_sub(1))]
    }

    fn ctb(&mut self, addr: u32) -> R<()> {
        self.addr = addr as usize;
        let stride = self.p.layout.stride;
        if addr.is_multiple_of(stride) || self.p.layout.tile(addr-1) != self.tile { self.ibc.reset(); self.history.clear(); }
        let x = (addr%stride) as usize*self.ctu;
        let y = (addr/stride) as usize*self.ctu;
        self.canvas.units[self.addr] = self.filters()?;
        let r = Rect { x,y,w:self.ctu,h:self.ctu };
        self.root(r,0).map_err(|mut e| {
            e.message = format!("VVC CTU ({x},{y}) at CABAC bit {}: {}",self.c.pos(),e.message);
            e
        })
    }
}

pub(super) fn decode(a: &Access, s: &Sequence, p: &Picture, aps: &Adaptation, poc: i32, dpb: &Dpb<Stored>) -> R<(Vec<Vec<u16>>,MotionField)> {
    let h = a.header.as_ref().ok_or_else(|| bad("missing VVC picture header"))?;
    let (w,height) = (p.w as usize,p.h as usize);
    let (sx,sy) = sequence::subsampling(s.format);
    let sub = (sx as usize,sy as usize);
    let mut planes = vec![vec![0;w*height]];
    if s.format != 0 { planes.resize(3,vec![0;w*height/sub.0/sub.1]); }
    let curve = if let Some(i) = h.lmcs {
        Some(aps.maps[i].as_ref().ok_or_else(|| bad("VVC missing LMCS APS"))?.derive(s.depth)?)
    } else { None };
    let l = &p.layout;
    let mut canvas = Surface { affine:Vec::new(),refined:vec![None;w/8*(height/8)],vectors:vec![Motion::default();w/4*(height/4)],grid:[Grid::new(w,height),Grid::new(w,height)],
        units:vec![Ctb::default();(l.stride*l.height) as usize],planes };
    for (i,(sh,n)) in a.slices.iter().zip(&a.nals).enumerate() {
        let init = Models::new(sh.kind,sh.swap,sh.qp);
        let mut synced = None;
        let mut palette_sync = Default::default();
        let mut next = sh.starts[0];
        let mut point = 0;
        let mut at = 0;
        while at < sh.addrs.len() {
            let addr = sh.addrs[at];
            let tile = l.tile(addr);
            let mut palettes = Default::default();
            let model = if at > 0 && tile == l.tile(sh.addrs[at-1]) {
                palettes = std::mem::take(&mut palette_sync);
                synced.take().ok_or_else(|| bad("VVC wavefront state unavailable"))?
            } else { init.clone() };
            let end = sh.starts.get(point+1).copied().unwrap_or(n.data.len());
            check(next < end,"empty VVC CABAC stream")?;
            let c = Cabac::new(&n.data[next..end],model)?;
            let mut dec = Coding { s,p,h,sh,aps,poc,dpb,history:Vec::new(),canvas:&mut canvas,c,ctu:1<<s.ctu,
                max_tb:if s.tools.large { 64 } else { 32 },sub,addr:0,slice:i+1,tile,
                ibc:ibc::Buffer::new(s),palettes,curve:curve.as_ref(),
                prev_qp:sh.qp,qpred:None,stat:[if s.tools.persistent { 2*(s.depth-10).ilog2() } else { 0 };3],qg:(0,0),delta:None,offsets:None };
            loop {
                let a = sh.addrs[at];
                dec.ctb(a)?;
                if s.sync && a == addr { synced = Some(dec.c.models.clone()); palette_sync = dec.palettes.clone(); }
                at += 1;
                if at == sh.addrs.len() || l.tile(sh.addrs[at]) != tile
                    || s.sync && sh.addrs[at]/l.stride != addr/l.stride { break; }
            }
            next += dec.c.terminate()?;
            point += 1;
            if s.offsets && at < sh.addrs.len() {
                check(next == end,"VVC entry offset disagrees with CABAC termination")?;
            }
        }
        let pad = &n.data[next..];
        check(pad.len().is_multiple_of(2) && pad.iter().all(|&v| v == 0),"invalid VVC CABAC padding")?;
    }
    if let Some(curve) = curve { mapping::inverse(&mut canvas,&curve,a,p,s); }
    let bounds = filter::Boundaries { a,s,p,h,units:&canvas.units };
    if a.slices.iter().any(|sh| !sh.deblock.off) {
        bounds.deblock(&mut canvas.planes,sub,&canvas.grid,&canvas.vectors);
    }
    bounds.sao(&mut canvas.planes,sub);
    if canvas.units.iter().any(|ctb| ctb.alf != [None;3] || ctb.cc != [0;2]) {
        return Err(missing("VVC adaptive loop filter"));
    }
    let field = MotionField::store(&canvas,a,p,s,poc);
    Ok((canvas.planes,field))
}
