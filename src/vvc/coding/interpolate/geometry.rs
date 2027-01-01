//! Geometric merge prediction and the associated 4×4 motion field (§8.5.7).
use super::*;

// Tables 36 and 37. Zeros at unused directions are never selected.
const ANGLES: [usize;64] = [
    0,0,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,8,8,11,11,11,11,12,12,12,12,13,13,13,13,
    14,14,14,14,16,16,18,18,18,19,19,19,20,20,20,21,21,21,24,24,27,27,27,28,28,28,29,29,29,30,30,30,
];
const DISTANCES: [i32;64] = [
    1,3,0,1,2,3,0,1,2,3,0,1,2,3,0,1,2,3,1,3,0,1,2,3,0,1,2,3,0,1,2,3,
    0,1,2,3,1,3,1,2,3,1,2,3,1,2,3,1,2,3,1,3,1,2,3,1,2,3,1,2,3,1,2,3,
];
const D: [i32;32] = [8,0,8,8,4,4,2,0,0,0,-2,-4,-4,-8,-8,0,-8,0,-8,-8,-4,-4,-2,0,0,0,2,4,4,8,8,0];

struct Boundary { x: i32, y: i32, base: i32 }

impl Boundary {
    fn new(r: Rect, split: usize) -> Self {
        let (w,h) = (r.w as i32,r.h as i32);
        let angle = ANGLES[split];
        let mut u = -w/2;
        let mut v = -h/2;
        let sign = if angle < 16 { 1 } else { -1 };
        let d = DISTANCES[split];
        if angle%16 == 8 || !angle.is_multiple_of(16) && h >= w { v += sign*(d*h/8); }
        else { u += sign*(d*w/8); }
        let flip = if (13..=27).contains(&angle) { -1 } else { 1 };
        let x = D[angle]*flip;
        let y = D[(angle+8)%32]*flip;
        Self { x:2*x,y:2*y,base:(2*u+1)*x+(2*v+1)*y }
    }

    fn at(&self, x: usize, y: usize) -> i32 { self.base+self.x*x as i32+self.y*y as i32 }
}

impl Coding<'_,'_> {
    pub(in crate::vvc::coding) fn geometric(&mut self, r: Rect, chroma: bool, split: usize, indices: [usize;2]) -> R<Vec<Vec<i32>>> {
        let merge = self.merge_list(r)?;
        let [(i,a),(j,b)] = indices.map(|id| {
            let m = merge[id];
            let list = if m.refs[id&1] > 0 { id&1 } else { 1-(id&1) };
            let mut single = Motion::default();
            single.refs[list] = m.refs[list];
            single.mv[list] = m.mv[list];
            (list,single)
        });
        let line = Boundary::new(r,split);
        let shift = 9-(self.s.depth-8).min(4);
        let mut result = Vec::new();
        for k in 0..if chroma { 3 } else { 1 } {
            let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
            let (w,h) = (r.w/sx,r.h/sy);
            let mut data = self.source(r,a,i,k,false)?.interpolate(w,h);
            let other = self.source(r,b,j,k,false)?.interpolate(w,h);
            for (pos,(p,q)) in data.iter_mut().zip(other).enumerate() {
                let weight = ((36+line.at(pos%w*sx,pos/w*sy))>>3).clamp(0,8);
                *p = ((*p*weight+q*(8-weight)+(1<<(shift-1)))>>shift).clamp(0,(1<<self.s.depth)-1);
                if k == 0 && self.sh.lmcs {
                    if let Some(curve) = self.curve { *p = curve.forward(*p,self.s.depth); }
                }
            }
            result.push(data);
        }
        for y in (0..r.h).step_by(4) {
            for x in (0..r.w).step_by(4) {
                let t = line.at(x+2,y+2);
                let m = if t >= 32 { a } else if t <= -32 || i == j { b } else {
                    let mut mix = a;
                    mix.refs[j] = b.refs[j];
                    mix.mv[j] = b.mv[j];
                    mix
                };
                self.mark_motion(Rect { x:r.x+x,y:r.y+y,w:4,h:4 },m);
            }
        }
        Ok(result)
    }
}

#[test]
fn geometric_distance_and_orientation() {
    let r = Rect { w:16,h:16,..Rect::default() };
    let a = Boundary::new(r,0);
    let b = Boundary::new(r,18);
    assert_eq!(a.at(5,0),-8);
    assert_eq!(a.at(6,0),8);
    assert_eq!(b.at(0,5),8);
    assert_eq!(b.at(0,6),-8);
}
