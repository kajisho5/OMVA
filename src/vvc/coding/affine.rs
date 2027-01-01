//! Affine control points and their predictors (§8.5.5).
use super::*;
use motion::Vector;

type Points = [Vector;3];

#[derive(Clone,Copy,Default)]
pub(super) struct Affine {
    pub r: Rect, pub m: Motion, pub six: bool, pub cp: [Points;2],
}

#[derive(Clone,Copy)]
pub(super) struct Model {
    origin: Vector, pub dx: Vector, pub dy: Vector,
}

fn reduce(x: i64) -> i32 {
    ((x+64-(x>=0) as i64)>>7).clamp(-131072,131071) as i32
}

impl Model {
    pub fn new(r: Rect, cp: Points, six: bool) -> Self {
        let dx = [0,1].map(|i| (cp[1][i]-cp[0][i])<<(7-r.w.ilog2()));
        let dy = if six { [0,1].map(|i| (cp[2][i]-cp[0][i])<<(7-r.h.ilog2())) }
            else { [-dx[1],dx[0]] };
        Self { origin:cp[0],dx,dy }
    }

    pub fn at(self, x: i32, y: i32) -> Vector {
        [0,1].map(|i| reduce(((self.origin[i] as i64)<<7)
            +self.dx[i] as i64*x as i64+self.dy[i] as i64*y as i64))
    }

    pub fn fallback(self, bi: bool) -> bool {
        // The extent of a parallelogram along an axis is the sum of
        // the absolute projections of its two sides (858–867).
        let [a,b] = [(2048+self.dx[0]).abs(),self.dx[1].abs()];
        let [c,d] = [self.dy[0].abs(),(2048+self.dy[1]).abs()];
        let area = |x:i32,y:i32| ((x>>9)+9)*((y>>9)+9);
        if bi { area(a+c,b+d) > 225 } else { area(a,b) > 165 || area(c,d) > 165 }
    }
}

fn locations(r: Rect) -> [(usize,usize);7] {
    let (x,y) = (r.x.wrapping_sub(1),r.y.wrapping_sub(1));
    let (right,bottom) = (r.x+r.w,r.y+r.h);
    [(x,bottom),(x,bottom-1),(right,y),(right-1,y),(x,y),(r.x,y),(x,r.y)]
}

const CORNERS: [&[usize];3] = [&[4,5,6],&[3,2],&[1,0]];

fn construct(r: Rect, corners: [Motion;4], which: usize) -> Option<Affine> {
    let indices: &[usize] = match which {
        0 => &[0,1,2], 1 => &[0,1,3], 2 => &[0,2,3], 3 => &[1,2,3], 4 => &[0,1], _ => &[0,2],
    };
    let first = corners[indices[0]];
    let mut out = Affine { r,six:which < 4,..Affine::default() };
    for i in 0..2 {
        let id = first.refs[i];
        if id == 0 || indices.iter().any(|&k| corners[k].refs[i] != id) { continue; }
        out.m.refs[i] = id;
        let [a,b,c,d] = corners.map(|m| m.mv[i]);
        let complete = |x:Vector,y:Vector,z:Vector| [0,1].map(|j| (x[j]+y[j]-z[j]).clamp(-131072,131071));
        out.cp[i] = match which {
            0 => [a,b,c],
            1 => [a,b,complete(d,a,b)],
            2 => [a,complete(d,a,c),c],
            3 => [complete(b,c,d),b,c],
            4 => [a,b,[0;2]],
            _ => {
                let shift = 7+r.w.ilog2()-r.h.ilog2();
                let mv = [c[1]-a[1],a[0]-c[0]];
                [a,[0,1].map(|j| reduce(((a[j] as i64)<<7)+((mv[j] as i64)<<shift))),[0;2]]
            }
        };
    }
    if !out.m.refs.contains(&0) { out.m.bcw = first.bcw; }
    (out.m.refs != [0;2]).then_some(out)
}

impl Coding<'_,'_> {
    fn inherit(&self, r: Rect, a: Affine, i: usize) -> Points {
        let n = a.r;
        let boundary = r.y.is_multiple_of(self.ctu) && n.y+n.h == r.y;
        let (model,y) = if boundary {
            let at = |x:usize| self.canvas.vectors[(r.y/4-1)*self.canvas.grid[0].stride+x/4].mv[i];
            (Model::new(n,[at(n.x),at(n.x+n.w-1),[0;2]],false),0)
        } else { (Model::new(n,a.cp[i],a.six),r.y as i32-n.y as i32) };
        let x = r.x as i32-n.x as i32;
        [model.at(x,y),model.at(x+r.w as i32,y),model.at(x,y+r.h as i32)]
    }

    fn model_at(&self, x: usize, y: usize) -> Option<Affine> {
        let id = self.neighbour(0,x,y)?.affine.checked_sub(1)?;
        self.canvas.affine.get(id as usize).copied()
    }

    pub(super) fn affine_merge(&self, r: Rect, mut index: usize) -> R<Affine> {
        let bi = self.sh.kind == 0;
        let pos = locations(r);
        let log = self.s.tools.parallel;
        let allowed = |(x,y):(usize,usize)| x>>log != r.x>>log || y>>log != r.y>>log;
        if self.s.tools.affine {
            for side in [&pos[..2],&pos[2..5]] {
                if let Some(a) = side.iter().copied().filter(|&v| allowed(v)).find_map(|(x,y)| self.model_at(x,y)) {
                    if index == 0 { return Ok(Affine { r,cp:[0,1].map(|i| self.inherit(r,a,i)),..a }); }
                    index -= 1;
                }
            }
            let mut corners = [Motion::default();4];
            for (k,order) in CORNERS.iter().enumerate() {
                corners[k] = order.iter().map(|&j| pos[j]).filter(|&v| allowed(v))
                    .find_map(|(x,y)| self.motion_at(x,y)).unwrap_or_default();
            }
            for i in 0..if bi { 2 } else { 1 } {
                if let Some(v) = self.temporal(r,i,0,true)? {
                    corners[3].refs[i] = 1;
                    corners[3].mv[i] = v;
                }
            }
            for which in if self.s.tools.six { 0..6 } else { 4..6 } {
                if let Some(a) = construct(r,corners,which) {
                    if index == 0 { return Ok(a); }
                    index -= 1;
                }
            }
        }
        let m = Motion { refs:[1,bi as u8],..Motion::default() };
        Ok(Affine { r,m,..Affine::default() })
    }

    pub(super) fn affine_predictor(&self, r: Rect, list: usize, id: usize, six: bool, shift: u32, index: usize) -> R<Points> {
        let pos = locations(r);
        let round = |v:Vector| v.map(|x| ibc::rounded(x,shift));
        let matching = |m:Motion| [list,1-list].into_iter().find(|&i| m.refs[i] > 0
            && self.sh.refs[i].get(m.refs[i] as usize-1) == self.sh.refs[list].get(id));
        let mut candidates = Vec::new();
        for side in [&pos[..2],&pos[2..5]] {
            if let Some(c) = side.iter().find_map(|&(x,y)| {
                let a = self.model_at(x,y)?;
                Some(self.inherit(r,a,matching(a.m)?).map(round))
            }) { candidates.push(c); }
        }
        let corners = CORNERS.map(|order| order.iter().find_map(|&j| {
            let (x,y) = pos[j];
            let m = self.motion_at(x,y)?;
            Some(round(m.mv[matching(m)?]))
        }));
        if corners[..2+six as usize].iter().all(Option::is_some) {
            candidates.push(corners.map(Option::unwrap_or_default));
        }
        for v in corners.into_iter().rev().flatten() { candidates.push([v;3]); }
        if candidates.len() <= index {
            if let Some(v) = self.temporal(r,list,id,false)? { candidates.push([round(v);3]); }
        }
        Ok(candidates.get(index).copied().unwrap_or_default())
    }
}

#[test]
fn control_points_and_fallback() {
    let r = Rect { w:16,h:8,..Rect::default() };
    let m = Model::new(r,[[0,2],[16,34],[0,0]],false);
    assert_eq!(m.at(0,8),[-16,10]);
    assert!(!m.fallback(false));
    assert!(Model::new(r,[[0,0],[512,0],[0,0]],false).fallback(false));
    assert!(!m.fallback(true));
    let corners = [[0,2],[16,34],[-16,10],[0,42]].map(|v| Motion { refs:[1,0],mv:[v,[0;2]],..Motion::default() });
    for k in 0..6 {
        let a = construct(r,corners,k).unwrap();
        assert_eq!(a.cp[0][..2],[[0,2],[16,34]]);
        assert_eq!(Model::new(r,a.cp[0],a.six).at(0,8),[-16,10]);
    }
}
