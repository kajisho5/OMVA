//! VP9 §§6.4.16–20, 6.5 and 9.3. One tile, no previous-frame motion
//! candidates, fixed interpolation and quarter-sample precision.
use super::{Writer,motion::Mv};
#[path="inter_tables.rs"]
mod tables;

#[derive(Clone,Copy,Debug,Default)]
pub(super) struct Entry {
    pub n:usize, pub refs:[usize;2], pub mv:[Mv;2], pub new:bool,
}

impl Entry {
    fn kind(self) -> usize {
        if self.n==0 {0}
        else if self.refs[1]!=0 {4+self.refs[0]}
        else {1+self.refs[0]}
    }

    fn counter(self) -> usize {
        if self.n==0 {0}
        else if self.refs[0]==0 {9}
        else if self.new {1}
        else {3}
    }
}

fn contexts(above:Entry,left:Entry) -> [usize;4] {
    let (a,b)=(above.kind(),left.kind());
    let row=a.max(b);
    tables::CONTEXTS[row*(row+1)/2+a.min(b)]
}

fn mode_context(above:Entry,left:Entry) -> usize {
    match above.counter()+left.counter() {
        0=>2, 1|4=>3, 2=>4, 3=>1, 6=>0, 18=>6, _=>5,
    }
}

/// Coordinates and grid dimensions are in 8×8 cells. NEWMV uses the
/// first entry only, so a different reference is needed only if no exact
/// match exists among all eight candidates.
pub(super) fn predictor(grid:&[Entry],cols:usize,x:usize,y:usize,n:usize,reference:usize,paired:bool) -> Mv {
    let rows=grid.len()/cols;
    let mut fallback=None;
    let mut best=None;
    for (dy,dx) in tables::SEARCH[usize::from(n==16)] {
        let col=(x as isize+dx) as usize;
        let row=(y as isize+dy) as usize;
        if col>=cols || row>=rows {continue;}
        let e=grid[row*cols+col];
        if e.n==0 || e.refs[0]==0 {continue;}
        if let Some(i)=e.refs.iter().position(|&v| v==reference) {
            best=Some(e.mv[i]);
            break;
        }
        // With a different reference, list zero is always tried first.
        // Only ALTREF in a paired frame has positive sign bias.
        if fallback.is_none() {
            let Mv(r,c)=e.mv[0];
            fallback=Some(if paired && (e.refs[0]==3)!=(reference==3) {Mv(-r,-c)} else {e.mv[0]});
        }
    }
    let Mv(r,c)=best.or(fallback).unwrap_or_default();
    // MV_BORDER (128 eighths) is tighter than the second clamp in §6.5.12.
    let clip=|v:i32,pos:usize,size:usize| {
        let min= -(pos as i32)*64-128;
        let max=(size as i32-pos as i32)*64-n as i32*8+128;
        v.clamp(min,max)/2*2
    };
    Mv(clip(r,y,rows),clip(c,x,cols))
}

fn four(out:&mut Writer,probs:[u8;3],value:usize) {
    for (i,p) in probs.into_iter().enumerate() {
        out.bit(p,value>i);
        if value==i {break;}
    }
}

fn class(out:&mut Writer,p:&[u8;10],k:usize) {
    out.bit(p[0],k!=0);
    if k==0 {return;}
    out.bit(p[1],k>1);
    if k==1 {return;}
    out.bit(p[2],k>=4);
    if k<4 {out.bit(p[3],k==3);return;}
    out.bit(p[4],k>=6);
    if k<6 {out.bit(p[5],k==5);return;}
    out.bit(p[6],k>6);
    if k==6 {return;}
    out.bit(p[7],k>=9);
    if k<9 {out.bit(p[8],k==8);}
    else {out.bit(p[9],k==10);}
}

fn component(out:&mut Writer,comp:usize,value:i32) {
    out.bit(128,value<0);
    let mag=value.unsigned_abs()-1;
    let k=mag.ilog2().saturating_sub(3) as usize;
    class(out,&tables::CLASS[comp],k);
    // With UseHp false, the low bit of magnitude minus one is implicit.
    let fraction=((mag>>1)&3) as usize;
    if k==0 {
        let bit=(mag>>3) as usize;
        out.bit(tables::CLASS0[comp],bit!=0);
        four(out,tables::CLASS0_FR[bit],fraction);
    } else {
        for i in 0..k { out.bit(tables::BITS[i],(mag>>(3+i))&1!=0); }
        four(out,tables::FR,fraction);
    }
}

fn difference(out:&mut Writer,mv:Mv,pred:Mv) {
    let (r,c)=(mv.0-pred.0,mv.1-pred.1);
    four(out,tables::JOINT,2*(r!=0) as usize+(c!=0) as usize);
    if r!=0 {component(out,0,r);}
    if c!=0 {component(out,1,c);}
}

pub(super) fn write(out:&mut Writer,grid:&[Entry],cols:usize,x:usize,y:usize,b:Entry,paired:bool) {
    let i=y*cols+x;
    let above=if y==0 {Entry::default()} else {grid[i-cols]};
    let left=if x==0 {Entry::default()} else {grid[i-1]};
    let [mode,var,p1,p2]=contexts(above,left);
    let compound=b.refs[1]!=0;
    if paired {out.bit(tables::COMPOUND[mode],compound);}
    if compound {
        out.bit(tables::VARIABLE[var],b.refs[0]==2);
    } else {
        out.bit(tables::SINGLE[p1][0],b.refs[0]!=1);
        if b.refs[0]!=1 {out.bit(tables::SINGLE[p2][1],b.refs[0]==3);}
    }
    // ZEROMV takes the first branch. NEWMV takes the last leaf.
    let p=tables::MODE[mode_context(above,left)];
    out.bit(p[0],b.new);
    if !b.new {return;}
    out.bit(p[1],true);
    out.bit(p[2],true);
    for j in 0..=compound as usize {
        let pred=predictor(grid,cols,x,y,b.n,b.refs[j],paired);
        difference(out,b.mv[j],pred);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single(reference:usize,v:Mv) -> Entry {
        Entry {n:8,refs:[reference,0],mv:[v,Mv(0,0)],new:v!=Mv(0,0)}
    }

    #[test]
    fn reference_contexts() {
        let missing=Entry::default();
        let intra=Entry {n:8,..missing};
        let last=single(1,Mv(0,0));
        let golden=single(2,Mv(0,0));
        let alt=single(3,Mv(0,0));
        let pair=Entry {refs:[1,3],..last};
        let other=Entry {refs:[2,3],..last};
        // In single_ref_p2 an unavailable edge and an intra edge have
        // different effects on a LAST neighbor.
        for (a,b,expected) in [
            (missing,missing,[1,2,2,2]), (missing,last,[0,3,4,2]),
            (intra,last,[0,3,4,3]), (last,alt,[1,4,2,0]),
            (intra,other,[3,1,1,3]), (golden,pair,[2,2,1,3]),
            (last,other,[2,1,3,3]), (pair,other,[4,2,2,2]),
        ] {
            assert_eq!(contexts(a,b),expected);
            assert_eq!(contexts(b,a),expected);
        }
    }

    #[test]
    fn inter_mode_counters() {
        let m=Entry::default();
        let i=Entry {n:16,..m};
        let z=single(1,Mv(0,0));
        let v=single(1,Mv(-4,0));
        for (ctx,(a,b)) in [(z,z),(m,z),(m,m),(z,v),(v,v),(v,i),(i,i)].into_iter().enumerate() {
            assert_eq!(mode_context(a,b),ctx);
        }
    }

    #[test]
    fn reference_priority_and_sign_bias() {
        let mut g=[Entry::default();36];
        g[2*6+3]=single(3,Mv(-8,10));
        assert_eq!(predictor(&g,6,3,3,8,1,true),Mv(8,-10));
        assert_eq!(predictor(&g,6,3,3,8,1,false),Mv(-8,10));
        g[6+1]=single(1,Mv(4,6));
        assert_eq!(predictor(&g,6,3,3,8,1,true),Mv(4,6));
        g[2*6+4]=Entry {n:8,refs:[2,3],mv:[Mv(2,6),Mv(4,-4)],new:true};
        g[2*6+3]=single(1,Mv(6,2));
        g[4*6+2]=single(2,Mv(8,10));
        assert_eq!(predictor(&g,6,3,3,16,2,true),Mv(2,6));
        assert_eq!(predictor(&g,6,3,3,16,3,true),Mv(4,-4));
    }

    #[test]
    fn borders_and_precision() {
        let mut g=[Entry::default();16];
        g[1]=single(1,Mv(-512,512));
        assert_eq!(predictor(&g,4,1,1,8,1,false),Mv(-192,256));
        assert_eq!(predictor(&g,4,1,1,16,1,false),Mv(-192,192));
        g[1]=single(1,Mv(-7,5));
        assert_eq!(predictor(&g,4,1,1,8,1,false),Mv(-6,4));
        assert_eq!(predictor(&g,4,0,0,8,1,false),Mv(0,0));
    }

    #[test]
    fn compound_class_boundary() {
        let mut out=Writer::new();
        let b=Entry {n:8,refs:[2,3],mv:[Mv(-16,0),Mv(0,18)],new:true};
        write(&mut out,&[Entry::default()],1,0,0,b,true);
        let mut expected=Writer::new();
        for (p,bit) in [
            // Compound, GOLDEN, NEWMV.
            (183,1),(123,1),(7,1),(166,1),(63,1),
            // Row only, negative, class zero, integer one, fraction three.
            (32,1),(64,1),(96,0),(128,1),(224,0),(216,1),(96,1),(112,1),(64,1),
            // Column only, positive, class one, offset zero, fraction zero.
            (32,1),(64,0),(128,0),(216,1),(128,0),(136,0),(64,0),
        ] {
            expected.bit(p,bit!=0);
        }
        assert_eq!(out.finish(),expected.finish());
    }
}
