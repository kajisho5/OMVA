//! Inter mode and vector syntax, §§5.11 and 8.3. Select LAST,
//! LAST2, BWDREF or the average of LAST and BWDREF.
use super::{stack::{self,Entry},motion::Mv,Writer,inter_tables::*};

struct Component {
    sign:[u16;3], class:[u16;12], small:[u16;3], small_fr:[[u16;5];2],
    bit:[[u16;3];10], fraction:[u16;5],
}

impl Component {
    fn write(&mut self,out:&mut Writer,d:i32) {
        if d==0 {return;}
        out.symbol(&mut self.sign,(d<0) as usize);
        let v=d.unsigned_abs() as usize-1;
        let class=if v<16 {0} else {v.ilog2() as usize-3};
        out.symbol(&mut self.class,class);
        if class==0 {
            out.symbol(&mut self.small,v>>3);
            out.symbol(&mut self.small_fr[v>>3],(v>>1)&3);
        } else {
            for i in 0..class {out.symbol(&mut self.bit[i],(v>>(i+3))&1);}
            out.symbol(&mut self.fraction,(v>>1)&3);
        }
    }
}

pub(super) struct Inter {
    pub grid:Vec<Entry>,
    cols:usize, is_inter:[[u16;3];4], select:[[u16;3];5],
    kind:[[u16;3];5], pair:[[[u16;3];3];3], back:[[[u16;3];2];3],
    single:[[[u16;3];6];3], compound:[[u16;9];8],
    new_mv:[[u16;3];6], zero:[u16;3], drl:[[u16;3];3], joint:[u16;5], mv:[Component;2],
}

impl Inter {
    pub fn new(cols:usize,rows:usize) -> Self {
        Self {grid:vec![Entry::default();cols*rows],cols,is_inter:IS_INTER,select:COMP_MODE,
            kind:COMP_REF_TYPE,pair:COMP_REF,back:COMP_BWD_REF,single:SINGLE_REF,compound:COMPOUND_MODE,
            new_mv:NEW_MV,zero:ZERO_MV[0],drl:DRL_MODE,joint:MV_JOINT,
            mv:std::array::from_fn(|i| Component {sign:MV_SIGN,class:MV_CLASS[i],small:MV_CLASS0_BIT,
                small_fr:MV_CLASS0_FR[i],bit:MV_BIT,fraction:MV_FR[i]})}
    }

    pub fn write(&mut self,out:&mut Writer,x:usize,y:usize,e:Entry,select:bool) {
        let i=y*self.cols+x;
        let above=if y==0 {Entry::default()} else {self.grid[i-self.cols]};
        let left=if x==0 {Entry::default()} else {self.grid[i-1]};
        let intra=|v:Entry| v.refs[0]==0;
        let compound=|v:Entry| v.refs[1]!=0;
        let back=|v:Entry| v.refs[0]==5;
        let context=if x>0 && y>0 {
            if intra(above) && intra(left) {3} else {(intra(above)||intra(left)) as usize}
        } else {2*((x>0 && intra(left)) || (y>0 && intra(above))) as usize};
        out.symbol(&mut self.is_inter[context],(!intra(e)) as usize);
        if !intra(e) {
            if select {
                let ctx=if x>0 && y>0 {
                    match (compound(above),compound(left)) {
                        (true,true)=>4,
                        (true,false)=>2+(intra(left)||back(left)) as usize,
                        (false,true)=>2+(intra(above)||back(above)) as usize,
                        _=>(back(above)!=back(left)) as usize,
                    }
                } else if x+y>0 {
                    let a=if y>0 {above} else {left};
                    if compound(a) {3} else {back(a) as usize}
                } else {1};
                out.symbol(&mut self.select[ctx],compound(e) as usize);
            }
            let count=|r| above.refs.iter().chain(&left.refs).filter(|&&a| a==r).count();
            let cmp=|a,b| (a>=b) as usize+(a>b) as usize;
            let f=count(1)+count(2);
            let b=count(5);
            let stack=stack::derive(&self.grid,self.cols,x*8,y*8,e.n,e.refs);
            if compound(e) {
                // All compound neighbours use opposite directions.
                let kind=if x>0 && y>0 {
                    if compound(above) && compound(left) {0}
                    else if compound(above)||compound(left) {1}
                    else if intra(above)||intra(left) {2}
                    else {1+2*(back(above)==back(left)) as usize}
                } else if compound(above)||compound(left) {0} else {2};
                out.symbol(&mut self.kind[kind],1);
                out.symbol(&mut self.pair[cmp(f,0)][0],0);
                out.symbol(&mut self.pair[cmp(count(1),count(2))][1],0);
                out.symbol(&mut self.back[cmp(b,0)][0],0);
                out.symbol(&mut self.back[cmp(b,0)][1],0);
                let ctx=[[0,1,1,1,1],[1,2,3,4,4],[4,4,5,6,7]][stack.ref_ctx>>1][stack.new_ctx.min(4)];
                out.symbol(&mut self.compound[ctx],6);
            } else {
                out.symbol(&mut self.single[cmp(f,b)][0],back(e) as usize);
                if back(e) {
                    out.symbol(&mut self.single[cmp(b,0)][1],0);
                    out.symbol(&mut self.single[cmp(b,0)][5],0);
                } else {
                    out.symbol(&mut self.single[cmp(f,0)][2],0);
                    out.symbol(&mut self.single[cmp(count(1),count(2))][3],(e.refs[0]==2) as usize);
                }
                out.symbol(&mut self.new_mv[stack.new_ctx],(!e.new) as usize);
                if e.new {
                    if stack.count>1 {out.symbol(&mut self.drl[stack.drl],0);}
                    let Mv(dx,dy)=Mv(e.mv[0].0-stack.pred.0,e.mv[0].1-stack.pred.1);
                    out.symbol(&mut self.joint,(dx!=0) as usize+2*(dy!=0) as usize);
                    self.mv[0].write(out,dy);
                    self.mv[1].write(out,dx);
                } else {out.symbol(&mut self.zero,0);}
            }
        }
        for j in y..y+e.n/8 {self.grid[j*self.cols+x..][..e.n/8].fill(e);}
    }
}
