//! Frame and field prediction (H.262 section 7.6).
use super::video::{Frame,Patch,Plane,Shape};

#[derive(Clone,Copy,Default,Debug,PartialEq,Eq)]
pub(super) struct Vector {
    pub x:i32, pub y:i32, pub bottom:bool,
}

pub(super) type Pair = [Vector;2];

#[derive(Default,Clone,Copy,PartialEq,Eq)]
pub(super) struct Mode {
    pub forward:Option<Pair>,
    pub backward:Option<Pair>,
    pub fields:bool,
}

impl Mode {
    pub fn intra(self) -> bool { self.forward.is_none() && self.backward.is_none() }
    pub fn still(self) -> bool {
        if self.backward.is_some() { return false; }
        self.forward.is_some_and(|v| v[0]==Vector::default() && (!self.fields ||
            v[1]==Vector { bottom:true,..Vector::default() }))
    }
}

fn read(p:&Plane,x:usize,y:usize,v:Vector,fields:bool) -> u8 {
    let dy = p.width<<usize::from(fields);
    let base = if fields { usize::from(v.bottom)*p.width } else { 0 };
    let idx = base+(y as i32+(v.y>>1)) as usize*dy+(x as i32+(v.x>>1)) as usize;
    let at = |i| u16::from(p.data[idx+i]);
    match (v.x&1,v.y&1) {
        (0,0) => p.data[idx],
        (1,0) => ((at(0)+at(1)+1)>>1) as u8,
        (0,1) => ((at(0)+at(dy)+1)>>1) as u8,
        _ => ((at(0)+at(1)+at(dy)+at(dy+1)+2)>>2) as u8,
    }
}

pub(super) struct Site<'a> {
    pub x:usize, pub y:usize, pub shape:Shape,
    pub src:&'a Patch, pub q:i32,
}

impl Site<'_> {
    fn search(&self,reference:&Plane,seed:Vector,field:Option<usize>) -> Vector {
        let rows = if field.is_some() { 8 } else { 16 };
        let x = self.x*16;
        let y = self.y*rows;
        let parity = field.unwrap_or(0);
        let step = 16<<usize::from(field.is_some());
        let mut best = (i32::MAX,Vector::default());
        let zero = Vector { bottom:parity!=0,..Vector::default() };
        let test = |v:Vector,best:&mut (i32,Vector)| {
            let (a,b) = (v.x,v.y);
            if !(-64..64).contains(&a) || !(-(rows as i32)*4..rows as i32*4).contains(&b) { return; }
            let px = x as i32*2+a;
            let py = y as i32*2+b;
            if px<0 || py<0 || px as usize+32>reference.width*2 ||
                py as usize+2*rows>(reference.height*2>>usize::from(field.is_some())) { return; }
            let motion = (a-seed.x).abs()+(b-seed.y).abs();
            let mut score = if v==zero || v==seed { 0 } else { self.q*(4+(motion+1).ilog2() as i32) };
            for j in 0..rows {
                let start = j*step+16*parity;
                if (a|b)&1==0 {
                    let r = ((py as usize/2+j)*(16/rows)+usize::from(v.bottom))*reference.width+px as usize/2;
                    score+=sad(&self.src[start..start+16],&reference.data[r..r+16]);
                } else {
                    for i in 0..16 {
                        let p = read(reference,x+i,y+j,v,field.is_some());
                        score+=i32::from(self.src[start+i].abs_diff(p));
                    }
                }
                if score>=best.0 { return; }
            }
            *best = (score,v);
        };
        test(zero,&mut best);
        if best.0<=self.q*rows as i32*3 { return best.1; }
        test(seed,&mut best);
        if field.is_some() { test(Vector { bottom:!zero.bottom,..zero },&mut best); }
        for d in [16,8,4,2,1] {
            for _ in 0..3 {
                let v = best.1;
                for (dx,dy) in [(0,d),(0,-d),(d,0),(-d,0)] {
                    test(Vector { x:v.x+dx,y:v.y+dy,..v },&mut best);
                }
                if field.is_some() { test(Vector { bottom:!v.bottom,..v },&mut best); }
                if best.1==v { break; }
            }
        }
        best.1
    }

    fn prediction(&self,frame:&Frame,fields:bool,seeds:Pair) -> (Pair,Patch) {
        let vectors = if fields {
            [0,1].map(|i| self.search(&frame[0],seeds[i],Some(i)))
        } else {
            [self.search(&frame[0],Vector { bottom:false,..seeds[0] },None);2]
        };
        let mut pred = [0;512];
        for (c,(start,w,h)) in self.shape.planes().into_iter().enumerate() {
            for j in 0..h {
                let mut v = vectors[if fields { j%2 } else { 0 }];
                if c!=0 { v.x/=2; }
                if h==8 { v.y/=2; }
                let y = (self.y*h+j)>>usize::from(fields);
                for i in 0..w { pred[start+j*w+i] = read(&frame[c],self.x*w+i,y,v,fields); }
            }
        }
        (vectors,pred)
    }

    pub fn choose(&self,refs:[Option<&Frame>;2],prev:[Pair;2]) -> (Mode,Patch) {
        let mut best = (i32::MAX,Mode::default(),[0;512]);
        let trial = |best:&mut (i32,Mode,Patch),mode:Mode,pred:Patch| {
            let price = (i32::from(mode.fields)*6+i32::from(mode.forward.is_some() && mode.backward.is_some())*4)*self.q;
            let score = sad(self.src,&pred)+price;
            if score<best.0 { *best = (score,mode,pred); }
        };
        if let Some(past) = refs[0] {
            for fields in [false,true] {
                if fields && (!self.shape.interlaced || best.0<=self.q*40) { break; }
                let seeds = prev.map(|pair| pair.map(|mut v| {
                    if fields { v.y>>=1; }
                    v
                }));
                let (f,p) = self.prediction(past,fields,seeds[0]);
                trial(&mut best,Mode { forward:Some(f),backward:None,fields },p);
                if let Some(future) = refs[1] {
                    let (b,r) = self.prediction(future,fields,seeds[1]);
                    trial(&mut best,Mode { forward:None,backward:Some(b),fields },r);
                    let avg = std::array::from_fn(|i| ((u16::from(p[i])+u16::from(r[i])+1)>>1) as u8);
                    trial(&mut best,Mode { forward:Some(f),backward:Some(b),fields },avg);
                }
            }
            if best.0>self.q*96 {
                let mut cost = self.q*40;
                for (start,w,h) in self.shape.planes() {
                    let pixels = &self.src[start..start+w*h];
                    let avg = pixels.iter().map(|&p| i32::from(p)).sum::<i32>()/(w*h) as i32;
                    cost+=pixels.iter().map(|&p| (i32::from(p)-avg).abs()).sum::<i32>();
                }
                if cost<best.0 { return (Mode::default(),[0;512]); }
            }
        }
        (best.1,best.2)
    }
}

fn sad(a:&[u8],b:&[u8]) -> i32 {
    a.iter().zip(b).map(|(&x,&y)| i32::from(x.abs_diff(y))).sum()
}
