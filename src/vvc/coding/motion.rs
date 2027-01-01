//! Spatial, temporal and history-based motion prediction (§8.5.2).
use super::*;
use sequence::Reference;

pub(super) type Vector = [i32;2];

#[derive(Clone,Copy,Default,Debug)]
pub(super) struct Motion {
    // One-based indices leave zero for an unused list.
    pub refs: [u8;2], pub mv: [Vector;2], pub half: bool, pub bcw: usize,
}

impl Motion {
    pub fn same(&self, other: &Self) -> bool { self.refs == other.refs && self.mv == other.mv }

    fn pair(a: Self, b: Self) -> Self {
        let mut c = Self { half:a.half && b.half,..Self::default() };
        for i in 0..2 {
            if a.refs[i] == 0 { c.refs[i] = b.refs[i]; c.mv[i] = b.mv[i]; }
            else {
                c.refs[i] = a.refs[i];
                c.mv[i] = if b.refs[i] == 0 { a.mv[i] }
                    else { [0,1].map(|j| (a.mv[i][j]+b.mv[i][j])/2) };
            }
        }
        c
    }
}

#[derive(Clone,Copy,Default)]
struct Temporal {
    mv: [Vector;2], delta: [i32;2], long: [bool;2],
}

#[derive(Default)]
pub(in crate::vvc) struct MotionField {
    stride: usize, data: Vec<Temporal>,
}

fn compress(v: i32) -> i32 {
    let f = ((v^(v>>17))|31).ilog2()-4;
    (v+((1<<f)>>2))&((-1<<f)>>1)
}

pub(super) fn scale_mv(mv: Vector, src: i32, dst: i32) -> Vector {
    let td = src.clamp(-128,127);
    let tb = dst.clamp(-128,127);
    let tx = (16384+td.abs()/2)/td;
    let factor = ((tb*tx+32)>>6).clamp(-4096,4095);
    mv.map(|v| {
        let d = factor*v;
        ((d+128-(d>=0) as i32)>>8).clamp(-131072,131071)
    })
}

impl MotionField {
    pub(super) fn store(canvas: &Surface, a: &Access, p: &Picture, s: &Sequence, poc: i32) -> Self {
        let stride = p.w as usize/8;
        let mut data = Vec::new();
        if s.tools.tmvp && a.slices.iter().any(|sh| sh.kind != 2) {
            data.reserve(stride*(p.h as usize/8));
            for y in (0..p.h as usize).step_by(8) {
                for x in (0..p.w as usize).step_by(8) {
                    let m = canvas.vectors[y/4*canvas.grid[0].stride+x/4];
                    let addr = (y>>s.ctu)*p.layout.stride as usize+(x>>s.ctu);
                    let sh = &a.slices[canvas.units[addr].slice-1];
                    let mut c = Temporal::default();
                    for i in 0..2 {
                        if let Some(id) = m.refs[i].checked_sub(1) {
                            let j = id as usize;
                            if let Some(&Some(ref_poc)) = sh.refs[i].get(j) {
                                c.delta[i] = poc.saturating_sub(ref_poc);
                                let mv = canvas.refined[y/8*stride+x/8].unwrap_or(m.mv);
                                c.mv[i] = mv[i].map(compress);
                                c.long[i] = matches!(sh.lists[i][j],Reference::Long(..));
                            }
                        }
                    }
                    data.push(c);
                }
            }
        }
        Self { stride,data }
    }
}

impl Coding<'_,'_> {
    pub(super) fn reference(&self, i: usize, id: usize) -> R<&Stored> {
        let poc = self.sh.refs[i].get(id).copied().flatten()
            .ok_or_else(|| bad("VVC unavailable motion reference"))?;
        self.dpb.get(poc)
    }

    pub(super) fn low_delay(&self) -> bool {
        self.sh.refs.iter().flatten().flatten().all(|&p| p <= self.poc)
    }

    pub(super) fn motion_at(&self, x: usize, y: usize) -> Option<Motion> {
        self.neighbour(0,x,y)?;
        let m = self.canvas.vectors[y/4*self.canvas.grid[0].stride+x/4];
        (m.refs != [0;2]).then_some(m)
    }

    pub(super) fn mark_motion(&mut self, r: Rect, m: Motion) {
        for y in r.y/4..(r.y+r.h)/4 {
            let start = y*self.canvas.grid[0].stride+r.x/4;
            self.canvas.vectors[start..start+r.w/4].fill(m);
        }
    }

    pub(super) fn remember(&mut self, r: Rect, m: Motion) {
        let log = self.s.tools.parallel;
        if (r.x+r.w)>>log > r.x>>log && (r.y+r.h)>>log > r.y>>log {
            self.history.retain(|c| !c.same(&m));
            if self.history.len() == 5 { self.history.remove(0); }
            self.history.push(m);
        }
    }

    fn spatial(&self, r: Rect, merge: bool) -> [Option<Motion>;5] {
        let (x,y) = (r.x.wrapping_sub(1),r.y.wrapping_sub(1));
        let (right,bottom) = (r.x+r.w,r.y+r.h);
        let log = self.s.tools.parallel;
        [(x,bottom),(x,bottom-1),(right,y),(right-1,y),(x,y)].map(|(i,j)| {
            if merge && i>>log == r.x>>log && j>>log == r.y>>log { None }
            else { self.motion_at(i,j) }
        })
    }

    pub(super) fn temporal(&self, r: Rect, list: usize, id: usize, corner: bool) -> R<Option<Vector>> {
        if !self.h.tmvp || r.w*r.h <= 32 { return Ok(None); }
        let (l,index) = self.sh.coloc;
        let col = self.reference(l,index)?;
        if col.frame.width != self.p.w || col.frame.height != self.p.h {
            return Err(bad("VVC collocated picture size differs"));
        }
        let field = &col.motion;
        let Some(target) = self.sh.refs[list].get(id).copied().flatten() else { return Ok(None) };
        let long = matches!(self.sh.lists[list][id],Reference::Long(..));
        let area = self.s.sub.areas[self.sh.sub];
        let points = [(r.x+r.w,r.y+r.h),(r.x+r.w/2,r.y+r.h/2)];
        for (x,y) in points.into_iter().take(if corner { 1 } else { 2 }) {
            if y/self.ctu != r.y/self.ctu || x >= self.p.w as usize || y >= self.p.h as usize { continue; }
            if area.separate && !area.contains((x/self.ctu) as u32,(y/self.ctu) as u32) { continue; }
            let Some(c) = field.data.get(y/8*field.stride+x/8) else { continue };
            let i = match c.delta {
                [0,0] => continue, [0,_] => 1, [_,0] => 0,
                _ if self.low_delay() => list, _ => 1-l,
            };
            if long != c.long[i] { continue; }
            let delta = self.poc.saturating_sub(target);
            return Ok(Some(if long || c.delta[i] == delta { c.mv[i].map(|v| v.clamp(-131072,131071)) }
                else { scale_mv(c.mv[i],c.delta[i],delta) }));
        }
        Ok(None)
    }

    pub(super) fn predictor(&self, r: Rect, list: usize, id: usize, shift: u32, index: usize) -> R<Vector> {
        let target = self.sh.refs[list].get(id).copied().flatten();
        let spatial = self.spatial(r,false);
        let rounded = |v:Vector| v.map(|x| ibc::rounded(x,shift));
        let matching = |m:&Motion,i:usize| {
            let j = m.refs[i].checked_sub(1)?;
            (self.sh.refs[i].get(j as usize).copied().flatten() == target).then(|| rounded(m.mv[i]))
        };
        let mut list_mv = Vec::with_capacity(2);
        for set in [&spatial[..2],&spatial[2..]] {
            if let Some(v) = set.iter().flatten().find_map(|m| matching(m,list).or_else(|| matching(m,1-list))) {
                if !list_mv.contains(&v) { list_mv.push(v); }
            }
        }
        if list_mv.len() < 2 {
            if let Some(v) = self.temporal(r,list,id,false)? { list_mv.push(rounded(v)); }
        }
        for m in self.history.iter().take(4) {
            for i in [list,1-list] {
                if list_mv.len() >= 2 { break; }
                if let Some(v) = matching(m,i) { list_mv.push(v); }
            }
        }
        Ok(list_mv.get(index).copied().unwrap_or_default())
    }

    pub(super) fn merge_list(&self, r: Rect) -> R<Vec<Motion>> {
        let max = self.s.tools.merge as usize;
        let [a0,a1,b0,b1,b2] = self.spatial(r,true);
        let mut list = Vec::with_capacity(6);
        for (candidate,compare) in [(b1,[None,None]),(a1,[b1,None]),(b0,[b1,None]),(a0,[a1,None]),(b2,[a1,b1])] {
            if let Some(m) = candidate {
                if list.len() < 4 && !compare.into_iter().flatten().any(|v| v.same(&m)) { list.push(m); }
            }
        }
        if list.len() < max {
            let mut col = Motion::default();
            for i in 0..if self.sh.kind == 0 { 2 } else { 1 } {
                if let Some(v) = self.temporal(r,i,0,false)? { col.refs[i] = 1; col.mv[i] = v; }
            }
            if col.refs != [0;2] { list.push(col); }
        }
        for (j,&m) in self.history.iter().rev().enumerate() {
            if list.len()+1 >= max { break; }
            if j >= 2 || ![a1,b1].into_iter().flatten().any(|c| m.same(&c)) { list.push(m); }
        }
        if list.len() >= 2 && list.len() < max { list.push(Motion::pair(list[0],list[1])); }
        let bi = self.sh.kind == 0;
        let [n0,n1] = self.sh.active;
        let count = if bi { n0.min(n1) } else { n0 };
        for i in 0..max.saturating_sub(list.len()) {
            let idx = if i < count { i as u8+1 } else { 1 };
            list.push(Motion { refs:[idx,if bi { idx } else { 0 }],..Motion::default() });
        }
        list.truncate(max);
        Ok(list)
    }
}

#[test]
fn temporal_compression_and_signed_scaling() {
    assert_eq!([0,63,65,-65,127,131071].map(compress),[0,63,66,-64,128,131072]);
    assert_eq!(scale_mv([15,-17],2,1),[7,-8]);
    assert_eq!(scale_mv([15,-17],2,-1),[-7,8]);
    assert_eq!(scale_mv([-100000,100000],1,2),[-131072,131071]);
}

#[test]
fn pair_rounds_both_directions_toward_zero() {
    let a = Motion { refs:[1,0],mv:[[4,-5],[0,0]],..Motion::default() };
    let b = Motion { refs:[2,1],mv:[[5,-4],[9,0]],..Motion::default() };
    let c = Motion::pair(a,b);
    assert_eq!(c.refs,[1,1]);
    assert_eq!(c.mv,[[4,-4],[9,0]]);
}

impl Coding<'_,'_> {
    pub(super) fn sub_context(&self, r: Rect) -> usize {
        self.neighbours(0,r).into_iter().flatten().filter(|v| v.subblock).count()
    }

    // §§8.5.5.3–4. Unlike ordinary temporal prediction, a missing list
    // can use the other direction only for a low-delay picture.
    pub(super) fn temporal_blocks(&self, r: Rect) -> R<Option<Vec<Motion>>> {
        if !self.h.tmvp || !self.s.tools.sbtmvp { return Ok(None); }
        let (list,index) = self.sh.coloc;
        let pic = self.reference(list,index)?;
        let field = &pic.motion;
        if field.data.is_empty() { return Ok(None); }
        let col = self.sh.refs[list][index];
        let mut temp = [0;2];
        if let Some(a) = self.spatial(r,true)[1] {
            for i in 0..2 {
                if a.refs[i] > 0 && self.sh.refs[i].get(a.refs[i] as usize-1) == Some(&col) {
                    temp = a.mv[i].map(|v| ibc::rounded(v,4)>>4);
                    break;
                }
            }
        }
        let left = r.x/self.ctu*self.ctu;
        let top = r.y/self.ctu*self.ctu;
        let area = self.s.sub.areas[self.sh.sub];
        let mut right = (left+self.ctu+4).min(self.p.w as usize);
        if area.separate { right = right.min((area.x+area.w) as usize*self.ctu); }
        let bottom = (top+self.ctu).min(self.p.h as usize);
        check(left < right && top < bottom,"empty VVC collocated subpicture")?;
        let low = self.low_delay();
        let at = |x:usize,y:usize| {
            let mut m = Motion::default();
            let i = x.saturating_add_signed(temp[0] as isize).clamp(left,right-1);
            let j = y.saturating_add_signed(temp[1] as isize).clamp(top,bottom-1);
            let Some(c) = field.data.get(j/8*field.stride+i/8) else { return m };
            for k in 0..if self.sh.kind == 0 { 2 } else { 1 } {
                let src = if c.delta[k] == 0 && low { 1-k } else { k };
                let Some(&Some(poc)) = self.sh.refs[k].first() else { continue };
                let long = matches!(self.sh.lists[k][0],Reference::Long(..));
                if c.delta[src] == 0 || c.long[src] != long { continue; }
                let d = self.poc.saturating_sub(poc);
                m.refs[k] = 1;
                m.mv[k] = if long || d == c.delta[src] { c.mv[src].map(|v| v.clamp(-131072,131071)) }
                    else { scale_mv(c.mv[src],c.delta[src],d) };
            }
            m
        };
        let center = at(r.x+r.w/2,r.y+r.h/2);
        if center.refs == [0;2] { return Ok(None); }
        let mut blocks = Vec::with_capacity(r.w*r.h/64);
        for y in (r.y..r.y+r.h).step_by(8) {
            for x in (r.x..r.x+r.w).step_by(8) {
                let m = at(x+4,y+4);
                blocks.push(if m.refs == [0;2] { center } else { m });
            }
        }
        Ok(Some(blocks))
    }
}
