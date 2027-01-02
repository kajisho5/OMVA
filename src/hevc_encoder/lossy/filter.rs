//! Sample adaptive offset, band mode (§§7.3.8.3 and 8.7.3).
use super::{Area,Cabac,Picture,State};

#[derive(Default,Clone,Copy)]
pub(super) struct Bands { start:usize, offset:[i32;4] }

impl Bands {
    pub fn fit(src:&Picture,rec:&Picture,a:Area,lambda:u64) -> Self {
        let shift=src.depth-5;
        let max=(1<<shift)-1;
        let mut count=[0i64;32];
        let mut error=[0i64;32];
        for y in a.y..a.y+a.n {
            let at=y*src.width+a.x;
            for i in at..at+a.n {
                let band=(rec.planes[0][i]>>shift) as usize;
                count[band]+=1;
                error[band]+=i64::from(src.planes[0][i]-rec.planes[0][i]);
            }
        }
        let mut gain=[0;32];
        let mut delta=[0;32];
        for i in 0..32 {
            if count[i]==0 { continue; }
            for v in 1..=max {
                let saving=2*error[i].abs()*v-count[i]*v*v-lambda as i64*(v+i64::from(v<max));
                if saving<=gain[i] { break; }
                gain[i]=saving;
                delta[i]=(v*error[i].signum()) as i32;
            }
        }
        let mut best=Self::default();
        let mut score=11*lambda as i64;
        for start in 0..32 {
            let saving=(0..4).map(|k| gain[(start+k)&31]).sum();
            if saving>score {
                best=Self {start,offset:std::array::from_fn(|k| delta[(start+k)&31])};
                score=saving;
            }
        }
        best
    }

    pub fn apply(self,rec:&mut Picture,a:Area) {
        if self.offset==[0;4] { return; }
        for y in a.y..a.y+a.n {
            let i=y*rec.width+a.x;
            for x in &mut rec.planes[0][i..i+a.n] {
                let band=((*x>>(rec.depth-5)) as usize+32-self.start)&31;
                if band<4 { *x=(*x+self.offset[band]).clamp(0,(1<<rec.depth)-1); }
            }
        }
    }

    pub fn write(self,c:&mut Cabac,ctx:&mut [State;2],a:Area,depth:u32) {
        if a.x>0 { c.decision(&mut ctx[0],false); }
        if a.y>0 { c.decision(&mut ctx[0],false); }
        let on=self.offset!=[0;4];
        c.decision(&mut ctx[1],on);
        if !on { return; }
        c.bypass(false);
        for v in self.offset {
            for _ in 0..v.abs() { c.bypass(true); }
            if v.abs()<(1<<(depth-5))-1 { c.bypass(false); }
        }
        for v in self.offset {
            if v!=0 { c.bypass(v<0); }
        }
        c.fixed(5,self.start as u32);
    }
}

#[test]
fn wrap_and_clip() {
    use crate::hevc_encoder::Format;
    let f=Format {width:32,height:32,depth:8,chroma_format:1};
    let a=Area { x:0,y:0,n:32 };
    let mut r=Picture::new(f);
    let mut src=Picture::new(f);
    r.planes[0][..512].fill(253);
    src.planes[0][..512].fill(255);
    r.planes[0][512..].fill(4);
    src.planes[0][512..].fill(1);
    let b=Bands::fit(&src,&r,a,2);
    b.apply(&mut r,a);
    assert_eq!(r.planes,src.planes);
    b.apply(&mut r,a);
    assert_eq!(r.planes[0][0],255);
    assert_eq!(r.planes[0][512],0);
}
