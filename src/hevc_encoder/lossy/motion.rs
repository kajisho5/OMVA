//! Spatial predictors (§8.5.3.2.7) and separable interpolation (§8.5.3.3).
use super::{Area,Canvas,Picture,State,Cabac};

#[derive(Clone,Copy,Default,PartialEq,Debug)]
pub(super) struct Vector(pub i32,pub i32);

impl Vector {
    fn scaled(self, td:i32, tb:i32) -> Self {
        let tx=(16384+td.abs()/2)/td;
        let factor=((tb*tx+32)>>6).clamp(-4096,4095);
        let scale=|v:i32| ((v*factor).signum()*(((v*factor).abs()+127)>>8)).clamp(-32768,32767);
        Self(scale(self.0),scale(self.1))
    }
}

pub(super) type Motion=[Option<Vector>;2];

#[derive(Clone,Copy,Default)]
pub(super) struct References<'a> {
    pub pictures:[Option<&'a Picture>;2],
    pub distance:[i32;2],
}

impl References<'_> {
    pub fn kind(&self) -> usize {
        if self.distance[0]==0 {0} else if self.distance[1]<0 {2} else {1}
    }

    pub fn predictor(&self,canvas:&Canvas,a:Area,id:usize) -> Vector {
        let (x,y,n)=(a.x as isize,a.y as isize,a.n as isize);
        let at=|i,j| canvas.neighbour(i,j).and_then(|c| c.motion);
        let left=[at(x-1,y+n),at(x-1,y+n-1)];
        let top=[at(x+n,y-1),at(x+n-1,y-1),at(x-1,y-1)];
        // Only candidate zero is coded. Exhaust the left neighbours,
        // including scaled candidates, before moving above the PU.
        for list in [&left[..],&top[..]] {
            for pair in list.iter().flatten() {
                if let Some(v)=pair[id] { return v; }
            }
            for pair in list.iter().flatten() {
                if let Some(v)=pair[1-id] {
                    return v.scaled(self.distance[1-id],self.distance[id]);
                }
            }
        }
        Vector::default()
    }

    pub fn merge(&self,canvas:&Canvas,a:Area) -> Motion {
        let (x,y,n)=(a.x as isize,a.y as isize,a.n as isize);
        for (i,j) in [(x-1,y+n-1),(x+n-1,y-1),(x+n,y-1),(x-1,y+n),(x-1,y-1)] {
            if let Some(m)=canvas.neighbour(i,j).and_then(|c| c.motion) { return m; }
        }
        [Some(Vector(0,0)),(self.kind()==2).then_some(Vector(0,0))]
    }

    pub fn predict(&self,a:Area,k:usize,m:Motion) -> Vec<i32> {
        let mut out=Vec::new();
        let mut shift=14-self.pictures[0].unwrap().depth;
        for (id,&v) in m.iter().enumerate() {
            let Some(mv)=v else {continue};
            let pred=interpolate(self.pictures[id].unwrap(),a,k,mv);
            if out.is_empty() { out=pred; } else {
                for (p,x) in out.iter_mut().zip(pred) { *p+=x; }
                shift+=1;
            }
        }
        let max=(1<<self.pictures[0].unwrap().depth)-1;
        for v in &mut out { *v=((*v+(1<<(shift-1)))>>shift).clamp(0,max); }
        out
    }
}

const LUMA:[[i32;8];4]=[
    [0,0,0,64,0,0,0,0],[-1,4,-10,58,17,-5,1,0],
    [-1,4,-11,40,40,-11,4,-1],[0,1,-5,17,58,-10,4,-1],
];
const CHROMA:[[i32;4];8]=[
    [0,64,0,0],[-2,58,10,-2],[-4,54,16,-2],[-6,46,28,-4],
    [-4,36,36,-4],[-4,28,46,-6],[-2,16,54,-4],[-2,10,58,-2],
];

fn interpolate(pic:&Picture,a:Area,k:usize,v:Vector) -> Vec<i32> {
    let Area {x,y,n}=a.plane(k);
    let sub=if k==0 {2} else {3};
    let phase=|t:i32| if k==0 { &LUMA[(t&3) as usize][..] } else { &CHROMA[(t&7) as usize][..] };
    let hx=phase(v.0);
    let hy=phase(v.1);
    let off=hx.len() as i32/2-1;
    let x=x as i32+(v.0>>sub);
    let y=y as i32+(v.1>>sub);
    let w=pic.stride(k);
    let h=pic.planes[k].len()/w;
    let mut tmp=[0;39*32];
    let mut dst=vec![0;n*n];
    let shift=pic.depth-8;
    for j in 0..n+hy.len()-1 {
        let row=(y+j as i32-off).clamp(0,h as i32-1) as usize*w;
        let line=&pic.planes[k][row..row+w];
        for i in 0..n {
            let mut sum=0;
            for (t,&c) in hx.iter().enumerate() {
                let at=(x+(i+t) as i32-off).clamp(0,w as i32-1) as usize;
                sum+=line[at]*c;
            }
            tmp[j*n+i]=sum>>shift;
        }
    }
    for j in 0..n {
        for (t,&c) in hy.iter().enumerate() {
            for i in 0..n { dst[j*n+i]+=tmp[(j+t)*n+i]*c; }
        }
    }
    for v in &mut dst { *v>>=6; }
    dst
}

fn magnitude(v:i32) -> u32 {
    if v==0 {0} else { 2*v.unsigned_abs().ilog2()+2 }
}

// A coarse diamond search followed by half- and quarter-sample refinement.
pub(super) fn search(target:&[i32],pic:&Picture,a:Area,pred:Vector,lambda:u64) -> Vector {
    let n=a.n;
    let mut best=(u64::MAX,Vector(0,0));
    let evaluate=|v:Vector,best:&mut (u64,Vector)| {
        if v.0.abs()>128 || v.1.abs()>128 { return; }
        let rate=magnitude(v.0-pred.0)+magnitude(v.1-pred.1);
        let mut cost=u64::from(rate)*lambda;
        if v.0&3==0 && v.1&3==0 {
            let x=a.x as i32+v.0/4;
            let y=a.y as i32+v.1/4;
            for j in 0..n {
                let row=(y+j as i32).clamp(0,pic.height as i32-1) as usize*pic.width;
                for i in 0..n {
                    let t=(x+i as i32).clamp(0,pic.width as i32-1) as usize;
                    cost+=u64::from(target[j*n+i].abs_diff(pic.planes[0][row+t]));
                }
                if cost>=best.0 { return; }
            }
        } else {
            let shift=14-pic.depth;
            for (&p,q) in target.iter().zip(interpolate(pic,a,0,v)) {
                cost+=u64::from(p.abs_diff((q+(1<<(shift-1)))>>shift));
            }
        }
        if cost<best.0 { *best=(cost,v); }
    };
    evaluate(Vector(0,0),&mut best);
    if best.0==0 { return best.1; }
    evaluate(Vector(pred.0&!3,pred.1&!3),&mut best);
    for step in [32,16,8,4,2,1] {
        let Vector(x,y)=best.1;
        for (dx,dy) in [(0,1),(0,-1),(1,0),(-1,0),(1,1),(-1,1),(1,-1),(-1,-1)] {
            evaluate(Vector(x+dx*step,y+dy*step),&mut best);
        }
    }
    evaluate(pred,&mut best);
    best.1
}

#[derive(Clone)]
pub(super) struct Syntax {
    pub merge:State,pub root:State, pub direction:[State;5], pub reference:State,
    pub mvp:State, mvd:[State;2],
}

impl Syntax {
    pub fn new(kind:usize,qp:i32) -> Self {
        let s=|v| State::new(v,qp);
        Self { merge:s(if kind==2 {154} else {110}),root:s(79),direction:[95,79,63,31,31].map(s),
            reference:s(153),mvp:s(168),mvd:[if kind==2 {169} else {140},198].map(s) }
    }

    pub fn difference(&mut self,c:&mut Cabac,v:Vector,pred:Vector) {
        let d=[v.0-pred.0,v.1-pred.1];
        for x in d { c.decision(&mut self.mvd[0],x!=0); }
        for x in d { if x!=0 { c.decision(&mut self.mvd[1],x.abs()>1); } }
        for x in d {
            if x==0 { continue; }
            if x.abs()>1 {
                let mut value=x.unsigned_abs()-2;
                let mut k=1;
                while value>=1<<k { c.bypass(true); value-=1<<k; k+=1; }
                c.bypass(false);
                c.fixed(k,value);
            }
            c.bypass(x<0);
        }
        c.decision(&mut self.mvp,false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hevc_encoder::Format;

    fn picture() -> Picture {
        Picture::new(Format { width:64,height:64,depth:8,chroma_format:1 })
    }

    #[test]
    fn filters() {
        for row in LUMA { assert_eq!(row.iter().sum::<i32>(),64); }
        for row in CHROMA { assert_eq!(row.iter().sum::<i32>(),64); }
        let mut pic=picture();
        pic.planes[0][8*64+8]=64;
        pic.planes[1][4*32+4]=64;
        let a=Area { x:8,y:8,n:16 };
        for i in 0..4 {
            let v=Vector(i,i);
            let f=LUMA[i as usize][3];
            assert_eq!(interpolate(&pic,a,0,v)[0],f*f);
        }
        for i in 0..8 {
            assert_eq!(interpolate(&pic,a,1,Vector(i,0))[0],CHROMA[i as usize][1]*64);
        }
        pic.planes[0].fill(177);
        assert_eq!(interpolate(&pic,a,0,Vector(-65,-33)),[177*64;256]);
    }

    #[test]
    fn quarter_motion() {
        let mut p=picture();
        for (i,x) in p.planes[0].iter_mut().enumerate() {
            *x=((i%64)*4) as i32;
        }
        let r=References {pictures:[Some(&p),None],distance:[1,0]};
        let a=Area {x:16,y:16,n:16};
        let target=r.predict(a,0,[Some(Vector(1,0)),None]);
        let v=search(&target,&p,a,Vector(0,0),1);
        assert_eq!(v,Vector(1,0));
        assert_eq!(Vector(-4,6).scaled(2,-1),Vector(2,-3));
    }
}
