//! Prediction and motion search. A vector stores (x,y) in quarter luma samples.
use super::stream::{Picture,Plane};

pub(super) type Vector = [i32;2];

#[derive(Clone,Copy,Debug)]
pub(super) enum Mode {
    Intra(usize,usize),
    Whole(Vector),
    Quarters([Vector;4]),
}

impl Mode {
    pub(super) fn mv(self,i:usize) -> Vector {
        match self { Self::Whole(v) => v,Self::Quarters(v) => v[i],Self::Intra(..) => [0,0] }
    }
    pub(super) fn split(self) -> bool { matches!(self,Self::Quarters(_)) }
}

#[derive(Default)]
pub(super) struct Neighbors {
    pub top:Option<Mode>,
    pub left:Option<Mode>,
    pub corner:Option<Mode>,
}

pub(super) struct Context {
    pub first:Vector,
    pub next:Vector,
    pub base:Vector,
    pub counts:[usize;4],
}

impl Neighbors {
    pub fn context(&self) -> Context {
        let mut pairs = [([0;2],0);3];
        let mut empty = 0;
        let mut split = 0;
        for (neighbor,weight) in [(self.top,2),(self.left,2),(self.corner,1)] {
            let Some(mode) = neighbor else { continue };
            if matches!(mode,Mode::Intra(..)) { continue; }
            if mode.split() { split+=weight; }
            let v = mode.mv(3);
            if v==[0,0] { empty+=weight; }
            else if let Some(slot) = pairs.iter_mut().find(|(p,n)| *p==v || *n==0) {
                *slot = (v,slot.1+weight);
            }
        }
        if pairs[1].1>pairs[0].1 { pairs.swap(0,1); }
        let [(first,a),(next,b),_] = pairs;
        Context { first,next,base:if a>=empty { first } else { [0,0] },counts:[empty,a,b,split] }
    }
}

// Raster order within Y, U and V.
pub(super) type Patch = [u8;384];
pub(super) const PLANES:[(usize,usize);3] = [(0,16),(256,8),(320,8)];

pub(super) fn extract(pic:&Picture,x:usize,y:usize) -> Patch {
    let mut out = [0;384];
    for (plane,(start,n)) in pic.iter().zip(PLANES) {
        for j in 0..n {
            let p = (y*n+j)*plane.stride+x*n;
            out[start+j*n..start+j*n+n].copy_from_slice(&plane.data[p..p+n]);
        }
    }
    out
}

fn spatial(pic:&Picture,x:usize,y:usize,mode:usize) -> Patch {
    let mut out = [0;384];
    for (plane,(start,n)) in pic.iter().zip(PLANES) {
        let s = plane.stride;
        let pos = y*n*s+x*n;
        let mut left = [129;16];
        let mut top = [127;16];
        if x>0 {
            for (j,l) in left[..n].iter_mut().enumerate() { *l = plane.data[pos+j*s-1]; }
        }
        if y>0 { top[..n].copy_from_slice(&plane.data[pos-s..pos-s+n]); }
        let corner = if y==0 { 127 } else if x==0 { 129 } else { plane.data[pos-s-1] };
        let mut total = 0;
        if x>0 { total+=left[..n].iter().map(|&a| a as usize).sum::<usize>(); }
        if y>0 { total+=top[..n].iter().map(|&a| a as usize).sum::<usize>(); }
        let count = n*(usize::from(x>0)+usize::from(y>0));
        let dc = (total+count/2).checked_div(count).unwrap_or(128) as u8;
        for j in 0..n {
            for i in 0..n {
                out[start+j*n+i] = match mode {
                    0 => dc, 1 => top[i], 2 => left[j],
                    _ => (top[i] as i32+left[j] as i32-corner as i32).clamp(0,255) as u8,
                };
            }
        }
    }
    out
}

fn sad(src:&[u8],pred:&[u8]) -> i32 {
    src.iter().zip(pred).map(|(&a,&b)| i32::from(a.abs_diff(b))).sum()
}

fn intra(src:&Patch,pic:&Picture,x:usize,y:usize) -> (i32,Mode,Patch) {
    let mut best = [i32::MAX;2];
    let mut modes = [0;2];
    let mut pred = [0;384];
    for m in 0..4 {
        let trial = spatial(pic,x,y,m);
        for (i,r) in [0..256,256..384].into_iter().enumerate() {
            let cost = sad(&src[r.clone()],&trial[r.clone()]);
            if cost<best[i] {
                best[i] = cost;
                modes[i] = m;
                pred[r.clone()].copy_from_slice(&trial[r]);
            }
        }
    }
    (best[0]+best[1],Mode::Intra(modes[0],modes[1]),pred)
}

fn sample(pic:&Plane,x:usize,y:usize,[vx,vy]:Vector,unit:i32) -> u8 {
    let px = x as i32+vx.div_euclid(unit);
    let py = y as i32+vy.div_euclid(unit);
    let fx = vx.rem_euclid(unit);
    let fy = vy.rem_euclid(unit);
    let lerp = |a,b,w| (a*(unit-w)+b*w+unit/2)/unit;
    let row = |y:i32| {
        let r = y.clamp(0,pic.height as i32-1) as usize*pic.stride;
        let get = |i:i32| i32::from(pic.data[r+i.clamp(0,pic.stride as i32-1) as usize]);
        if fx==0 { get(px) } else { lerp(get(px),get(px+1),fx) }
    };
    if fy==0 { row(py) as u8 } else { lerp(row(py),row(py+1),fy) as u8 }
}

fn predict(pic:&Picture,x:usize,y:usize,mode:Mode) -> Patch {
    let mut pred = [0;384];
    for (plane,(start,n)) in pic.iter().zip(PLANES) {
        for j in 0..n {
            for i in 0..n {
                let mv = mode.mv(j*2/n*2+i*2/n);
                pred[start+j*n+i] = sample(plane,x*n+i,y*n+j,mv,64/n as i32);
            }
        }
    }
    pred
}

struct Search<'a> {
    src:&'a Patch, pic:&'a Plane,
    x:usize, y:usize, lambda:i32, ctx:Context,
}

impl Search<'_> {
    fn find(&self,part:Option<usize>,seed:Vector) -> (i32,Vector) {
        let (ox,oy,size) = match part { Some(i) => (i%2*8,i/2*8,8),None => (0,0,16) };
        let (x,y) = (16*self.x+ox,16*self.y+oy);
        let (w,h) = (self.pic.stride,self.pic.height);
        let mut best = (i32::MAX,[0,0]);
        let attempt = |v:Vector,best:&mut (i32,Vector)| {
            let [a,b] = v;
            if a.abs()>192 || b.abs()>192 { return; }
            let d = (a-self.ctx.base[0]).abs()+(b-self.ctx.base[1]).abs();
            let bits = if v==[0,0] || v==seed || v==self.ctx.first { 0 }
                       else if v==self.ctx.next { 2 } else { 5+(1+d).ilog2() as i32 };
            let mut cost = bits*self.lambda;
            let px = x as i32+(a>>2);
            let py = y as i32+(b>>2);
            if px<0 || py<0 || px as usize+size>w || py as usize+size>h { return; }
            let whole = (a|b)&3==0;
            for j in 0..size {
                let k = (oy+j)*16+ox;
                if whole {
                    let pos = (py as usize+j)*w+px as usize;
                    cost+=sad(&self.src[k..k+size],&self.pic.data[pos..pos+size]);
                } else {
                    for i in 0..size {
                        cost+=i32::from(self.src[k+i].abs_diff(sample(self.pic,x+i,y+j,v,4)));
                    }
                }
                if cost>=best.0 { return; }
            }
            *best = (cost,v);
        };
        for v in [[0,0],seed,self.ctx.first,self.ctx.next] {
            if best.0<=self.lambda*8 { break; }
            attempt(v,&mut best);
        }
        if best.0>self.lambda*size as i32*2 {
            for step in [32,16,8,4,2,1] {
                for _ in 0..3 {
                    let [a,b] = best.1;
                    for v in [[a-step,b],[a+step,b],[a,b-step],[a,b+step]] { attempt(v,&mut best); }
                    if best.1==[a,b] { break; }
                }
            }
        }
        best
    }
}

pub(super) fn choose(src:&Patch,current:&Picture,last:Option<&Picture>,x:usize,y:usize,
                     neighbors:&Neighbors,step:i32) -> (Mode,Patch) {
    let Some(prev) = last else {
        let (_,m,p) = intra(src,current,x,y);
        return (m,p);
    };
    let search = Search { src,pic:&prev[0],x,y,lambda:(step/3).max(1),ctx:neighbors.context() };
    let (cost,v) = search.find(None,[0,0]);
    let mut mode = Mode::Whole(v);
    if cost>step*24 {
        let parts = [0,1,2,3].map(|k| search.find(Some(k),v));
        if parts.iter().map(|p| p.0).sum::<i32>()+step*10<cost {
            mode = Mode::Quarters(parts.map(|p| p.1));
        }
    }
    let pred = predict(prev,x,y,mode);
    let penalty = if mode.split() { step*5 } else { 0 };
    let difference = sad(src,&pred)+penalty;
    if difference>step*24 {
        let (other,m,p) = intra(src,current,x,y);
        if other+step*4<difference { return (m,p); }
    }
    (mode,pred)
}
