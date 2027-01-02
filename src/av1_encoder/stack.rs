//! AV1 §7.10.2 for aligned 8×8 and 16×16 blocks. Global motion is
//! identity, order hints and temporal candidates are disabled.
use super::motion::Mv;

#[derive(Clone,Copy,Default)]
pub(super) struct Entry {
    pub n:usize, pub refs:[usize;2], pub mv:[Mv;2], pub new:bool,
}

pub(super) struct Stack {
    pub pred:Mv, pub count:usize, pub new_ctx:usize, pub ref_ctx:usize, pub drl:usize,
}

#[derive(Default)]
struct Candidates {
    pairs:[[Mv;2];8], weights:[u8;8], count:usize, new:bool,
}

impl Candidates {
    fn add(&mut self, pair:[Mv;2], weight:u8) {
        if let Some(i)=self.pairs[..self.count].iter().position(|&p| p==pair) {
            self.weights[i]+=weight;
        } else if self.count<8 {
            self.pairs[self.count]=pair;
            self.weights[self.count]=weight;
            self.count+=1;
        }
    }

    fn scan(&mut self, e:Entry, refs:[usize;2]) -> bool {
        if e.n==0 {return false;}
        let mut pair=if refs[1]!=0 {
            if e.refs!=refs {return false;}
            e.mv
        } else {
            let Some(i)=e.refs.iter().position(|&r| r==refs[0]) else {return false};
            [e.mv[i],Mv(0,0)]
        };
        for v in &mut pair { *v=Mv(v.0/2*2,v.1/2*2); }
        self.new|=e.new;
        self.add(pair,4);
        true
    }

    fn extra(&mut self,e:Entry) {
        if self.count>=2 || e.n==0 {return;}
        // All reference sign biases are zero. Extra candidates have no
        // influence on match contexts or the ordering of earlier entries.
        for (r,v) in e.refs.into_iter().zip(e.mv) {
            let pair=[v,Mv(0,0)];
            if r!=0 && !self.pairs[..self.count].contains(&pair) { self.add(pair,2); }
        }
    }
}

/// The grid contains one cell per 8×8, with n=0 for undecoded locations.
/// Only index zero is signaled. Compound prediction uses GLOBAL_GLOBALMV.
pub(super) fn derive(grid:&[Entry],cols:usize,x:usize,y:usize,n:usize,refs:[usize;2]) -> Stack {
    let rows=grid.len()/cols;
    let side=(n/8) as isize;
    let at=|dx:isize,dy:isize| {
        let i=(x as isize/8+dx) as usize;
        let j=(y as isize/8+dy) as usize;
        if i<cols && j<rows {grid[j*cols+i]} else {Entry::default()}
    };
    let mut c=Candidates::default();
    // A 16-wide neighbor contributes two cells of weight four in place
    // of one weight eight. Only the presence of NEWMV matters.
    let mut row=false;
    let mut col=false;
    for i in 0..side { row|=c.scan(at(i,-1),refs); }
    for i in 0..side { col|=c.scan(at(-1,i),refs); }
    row|=c.scan(at(side,-1),refs);
    let close=row as usize+col as usize;
    let nearest=c.count;
    let new=c.new as usize;

    row|=c.scan(at(-1,-1),refs);
    // Offsets -3 and -5 in 4×4 units address cells -2 and -3. The
    // perpendicular offset of one still lands in the same 8×8 cell.
    for d in [-2,-3] {
        for i in 0..side { row|=c.scan(at(i,d),refs); }
        for i in 0..side { col|=c.scan(at(d,i),refs); }
    }
    let total=row as usize+col as usize;
    let (new_ctx,ref_ctx)=match close {
        0=>(total.min(1),total),
        1=>(3-new,2+total),
        _=>(5-new,5),
    };

    // The two groups are sorted separately. The first maximum in the
    // first nonempty group wins a stable descending sort.
    let mut best=0;
    for i in 1..if nearest!=0 {nearest} else {c.count} {
        if c.weights[i]>c.weights[best] {best=i;}
    }
    if refs[1]!=0 {
        // Compound extra search always fills two positions. Neither
        // vector is read for global motion.
        c.count=c.count.max(2);
    } else if c.count<2 {
        for i in 0..side { c.extra(at(i,-1)); }
        for i in 0..side { c.extra(at(-1,i)); }
    }
    // The 640-point bonus exceeds all other weights combined. For DRL
    // context zero's decision, only group membership matters.
    let drl=if c.count<2 || nearest>=2 {0} else if nearest==1 {1} else {2};
    let clamp=|v:i32,pos:usize,cells:usize| {
        let min= -128-8*(pos+n) as i32;
        let max=128+8*(cells*8-pos) as i32;
        v.clamp(min,max)
    };
    let Mv(dx,dy)=c.pairs[best][0];
    let pred=if refs[1]==0 {Mv(clamp(dx,x,cols),clamp(dy,y,rows))} else {Mv(0,0)};
    Stack {pred,count:c.count,new_ctx,ref_ctx,drl}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single(r:usize,x:i32) -> Entry {
        Entry {n:8,refs:[r,0],mv:[Mv(x,0),Mv(0,0)],new:x!=0}
    }

    fn check(s:Stack,xy:(i32,i32),contexts:[usize;4]) {
        assert_eq!((s.pred.0,s.pred.1),xy);
        assert_eq!([s.count,s.new_ctx,s.ref_ctx,s.drl],contexts);
    }

    #[test]
    fn identity_and_compound_matches() {
        let mut g=[Entry::default();16];
        check(derive(&g,4,0,0,8,[1,0]),(0,0),[0,0,0,0]);
        check(derive(&g,4,0,0,8,[1,5]),(0,0),[2,0,0,2]);
        g[1]=Entry {n:8,refs:[1,5],..Entry::default()};
        g[4]=single(1,2);
        // Single BWDREF can use list one of the compound above.
        check(derive(&g,4,8,8,8,[5,0]),(0,0),[2,3,3,1]);
        check(derive(&g,4,8,8,8,[1,5]),(0,0),[2,3,3,1]);
        g[4]=g[1];
        check(derive(&g,4,8,8,8,[1,5]),(0,0),[2,5,5,1]);
    }

    #[test]
    fn nearest_tie_and_repeated_vector() {
        let mut g=[Entry::default();64];
        g[2*8+3]=single(1,4);
        g[3*8+2]=single(1,8);
        g[2*8+4]=Entry {n:0,..single(1,8)};
        check(derive(&g,8,24,24,8,[1,0]),(4,0),[2,4,5,0]);
        g[3*8+1]=single(1,8);
        check(derive(&g,8,24,24,8,[1,0]),(8,0),[2,4,5,0]);
        g[2*8+4]=single(1,4);
        check(derive(&g,8,24,24,8,[1,0]),(4,0),[2,4,5,0]);
    }

    #[test]
    fn distant_groups_and_drl() {
        let mut g=[Entry::default();64];
        g[2*8+2]=single(2,16);
        g[3*8]=single(2,18);
        g[8+3]=single(2,18);
        check(derive(&g,8,24,24,8,[2,0]),(18,0),[2,1,2,2]);
        g[2*8+4]=single(2,0);
        check(derive(&g,8,24,24,8,[2,0]),(0,0),[3,3,4,1]);
    }

    #[test]
    fn full_edge_weight_and_capacity() {
        let mut g=[Entry::default();64];
        g[3*8+4]=single(1,4);
        g[3*8+5]=single(1,6);
        for y in [4,5] { g[y*8+3]=Entry {n:16,..single(1,8)}; }
        check(derive(&g,8,32,32,16,[1,0]),(8,0),[3,4,5,0]);
        for (i,pos) in [30,27,20,21,34,42,12,13,33,41].into_iter().enumerate() {
            g[pos]=single(1,10+2*i as i32);
        }
        check(derive(&g,8,32,32,16,[1,0]),(8,0),[8,4,5,0]);
    }

    #[test]
    fn extra_candidates_and_clamping() {
        let mut g=[Entry::default();4];
        g[0]=single(1,-16);
        check(derive(&g,2,8,0,8,[5,0]),(-16,0),[1,0,0,0]);
        g[0].mv[0]=Mv(-512,512);
        check(derive(&g,2,8,0,8,[1,0]),(-256,256),[1,2,3,0]);
        g[1]=Entry {mv:[Mv(15,-15),Mv(0,0)],..single(1,14)};
        g[0]=Entry::default();
        check(derive(&g,2,0,8,8,[1,0]),(14,-14),[1,2,3,0]);
    }
}
