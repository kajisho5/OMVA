//! Sections 9, 11, 13, 16 and 17 of RFC 6386.
use super::{Interval,UPDATE,tables::DEFAULT,motion::{Mode,Vector,Neighbors},stream::Macroblock};
use crate::math;

const BAND:[usize;16] = [0,1,2,3,6,4,5,6,6,6,6,6,6,6,6,7];
const EXTRA:[&[u8];6] = [
    &[159],&[165,145],&[173,148,140],&[176,155,140,135],&[180,157,141,134,130],
    &[254,254,243,230,196,177,153,140,133,130,129],
];
type Prob = [[u8;11];96];

fn walk(blocks:&[Macroblock],cols:usize,mut bit:impl FnMut(usize,usize,bool)) {
    // Store Y2 separately. A split block must preserve its Y2 neighbors.
    let mut above = vec![[0usize;9];cols];
    for row in blocks.chunks_exact(cols) {
        let mut left = [0;9];
        for (mb,top) in row.iter().zip(&mut above) {
            let split = mb.mode.split();
            for (id,values) in mb.levels.iter().enumerate().skip(usize::from(split)) {
                let (plane,base,n,j) = match id {
                    0 => (1,0,1,0),
                    1..=16 => (if split { 3 } else { 0 },1,4,id-1),
                    17..=20 => (2,5,2,id-17),
                    _ => (2,7,2,id-21),
                };
                let (a,l) = (&mut top[base+j%n],&mut left[base+j/n]);
                let mut ctx = *a+*l;
                let end = if mb.skip { 0 } else { values.iter().rposition(|&v| v!=0).map_or(0,|i| i+1) };
                *a = usize::from(end!=0);
                *l = *a;
                if mb.skip { continue; }
                let first = usize::from(plane==0);
                for k in first..16 {
                    let r = plane*24+BAND[k]*3+ctx;
                    if k==first || ctx!=0 { bit(r,0,k<end); }
                    if k>=end { break; }
                    let v = values[k];
                    let m = v.unsigned_abs() as usize;
                    ctx = m.min(2);
                    bit(r,1,m!=0);
                    if m==0 { continue; }
                    bit(r,2,m!=1);
                    if m>1 {
                        bit(r,3,m>4);
                        if m<=4 {
                            bit(r,4,m!=2);
                            if m>2 { bit(r,5,m==4); }
                        } else {
                            let bases = [5,7,11,19,35,67];
                            let cat = bases.partition_point(|&b| b<=m)-1;
                            bit(r,6,cat>=2);
                            if cat>=2 { bit(r,8,cat>=4); }
                            bit(r,[7,9,10][cat/2],cat%2==1);
                            let extra = EXTRA[cat];
                            for (i,&p) in extra.iter().enumerate() {
                                bit(96,p as usize,(m-bases[cat])&(1<<(extra.len()-1-i))!=0);
                            }
                        }
                    }
                    bit(96,128,v<0);
                }
            }
        }
    }
}

fn ratio(n:usize,total:usize) -> u8 {
    ((n*256+total/2)/total.max(1)).clamp(1,255) as u8
}

fn adapt(h:&mut Interval,blocks:&[Macroblock],cols:usize) -> Prob {
    let mut counts = [[[0usize;2];11];96];
    walk(blocks,cols,|r,i,v| if r<96 { counts[r][i][v as usize]+=1 });
    let mut probs = DEFAULT;
    for r in 0..96 {
        for i in 0..11 {
            let [zero,one] = counts[r][i];
            let old = probs[r][i];
            let new = ratio(zero,zero+one);
            let p = UPDATE[r][i];
            // Include the price of replacing the prior in the first partition.
            let worth = || {
                let gain = |a:u8,b:u8| math::log10(f64::from(a)/f64::from(b));
                zero as f64*gain(new,old)+one as f64*gain(0u8.wrapping_sub(new),0u8.wrapping_sub(old))
                    > math::log10(256.0)+gain(p,0u8.wrapping_sub(p))
            };
            let replace = zero+one>0 && old!=new && worth();
            h.write(replace,p);
            if replace { h.literal(new.into(),8); probs[r][i] = new; }
        }
    }
    probs
}

const MV_UPDATE:[[u8;19];2] = [
    [237,246,253,253,254,254,254,254,254,254,254,254,254,254,250,250,252,254,254],
    [231,243,245,253,254,254,254,254,254,254,254,254,254,254,251,251,254,254,254],
];
const MV:[[u8;19];2] = [
    [162,128,225,146,172,147,214,39,156,128,129,132,75,145,178,206,239,254,254],
    [164,128,204,170,119,235,140,230,228,128,130,130,74,148,180,203,236,254,254],
];

fn delta(h:&mut Interval,v:Vector,base:Vector) {
    for (d,p) in [v[1]-base[1],v[0]-base[0]].into_iter().zip(MV) {
        let a = d.unsigned_abs() as usize;
        h.write(a>=8,p[0]);
        if a<8 {
            h.write(a>=4,p[2]);
            h.write(a&2!=0,p[3+3*(a>>2)]);
            h.write(a&1!=0,p[4+3*(a>>2)+(a>>1&1)]);
        } else {
            for i in [0,1,2,9,8,7,6,5,4] { h.write(a&(1<<i)!=0,p[9+i]); }
            if a>=16 { h.write(a&8!=0,p[12]); }
        }
        if a!=0 { h.write(d<0,p[1]); }
    }
}

fn unary(h:&mut Interval,value:usize,probs:&[u8]) {
    for (i,&p) in probs.iter().enumerate() {
        h.write(value>i,p);
        if value==i { break; }
    }
}

fn prediction(h:&mut Interval,mode:Mode,n:Neighbors,key:bool,bounds:[i32;4]) {
    if let Mode::Intra(y,uv) = mode {
        if key {
            h.write(true,145);
            h.write(y>=2,156);
            h.write(y%2!=0,if y<2 { 163 } else { 128 });
            unary(h,uv,&[142,114,183]);
        } else {
            h.write(y!=0,112);
            if y!=0 {
                h.write(y==3,86);
                h.write(y==2,if y==3 { 37 } else { 140 });
            }
            unary(h,uv,&[162,101,204]);
        }
        return;
    }
    h.write(false,255); // Last frame.
    let mut ctx = n.context();
    // Clamp after the weighted census, before forming explicit deltas.
    // Keep the original subblock neighbors for section 16.4 contexts.
    ctx.base[0] = ctx.base[0].clamp(bounds[0],bounds[1]);
    ctx.base[1] = ctx.base[1].clamp(bounds[2],bounds[3]);
    let census = [[7,1,1,143],[14,18,14,107],[135,64,57,68],
                  [60,56,128,65],[159,134,128,34],[234,188,128,28]];
    let probs = [0,1,2,3].map(|i| census[ctx.counts[i]][i]);
    let v = mode.mv(0);
    if !mode.split() {
        let k = [[0,0],ctx.first,ctx.next].iter().position(|&m| v==m).unwrap_or(3);
        unary(h,k,&probs);
        if k==3 { delta(h,v,ctx.base); }
        return;
    }
    unary(h,4,&probs);
    h.write(true,110);
    h.write(false,111);
    for i in 0..4 {
        let l = if i%2==1 { mode.mv(i-1) } else { n.left.map_or([0;2],|m| m.mv(i+1)) };
        let a = if i>=2 { mode.mv(i-2) } else { n.top.map_or([0;2],|m| m.mv(i+2)) };
        let p = match (l==a,l==[0,0],a==[0,0]) {
            (true,true,_) => [208,1,1], (true,_,_) => [223,1,34],
            (_,true,_) => [106,145,1], (_,_,true) => [179,121,1],
            _ => [147,136,18],
        };
        let sub = mode.mv(i);
        let k = [l,a,[0,0]].iter().position(|&m| m==sub).unwrap_or(3);
        unary(h,k,&p);
        if k==3 { delta(h,sub,ctx.base); }
    }
}

pub(super) fn partitions(blocks:&[Macroblock],cols:usize,key:bool,q:u8,level:u8) -> (Vec<u8>,Vec<u8>) {
    let mut h = Interval::new();
    if key { h.literal(0,2); }
    h.literal(1,2); // No segmentation, simple loop filter.
    h.literal(level.into(),6);
    h.literal(0,6); // Zero sharpness, no adjustments, one partition.
    h.literal(q.into(),7);
    h.literal(0,5);
    if !key { h.literal(0,8); }
    h.write(false,128); // Keep the default entropy context for the next frame.
    if !key { h.write(true,128); }
    let probs = adapt(&mut h,blocks,cols);
    let nonempty = ratio(blocks.iter().filter(|b| !b.skip).count(),blocks.len());
    let intra = ratio(blocks.iter().filter(|b| matches!(b.mode,Mode::Intra(..))).count(),blocks.len());
    h.write(true,128);
    h.literal(nonempty.into(),8);
    if !key {
        h.literal(intra.into(),8);
        h.literal(255,8);
        h.literal(128,8);
        h.literal(0,2);
        for p in MV_UPDATE.into_iter().flatten() { h.write(false,p); }
    }
    for (i,mb) in blocks.iter().enumerate() {
        h.write(mb.skip,nonempty);
        if !key { h.write(!matches!(mb.mode,Mode::Intra(..)),intra); }
        let (x,y) = ((i%cols) as i32,(i/cols) as i32);
        let bounds = [-1-x,cols as i32-x,-1-y,(blocks.len()/cols) as i32-y].map(|b| b*64);
        prediction(&mut h,mb.mode,super::stream::neighbors(blocks,i,cols),key,bounds);
    }
    let mut t = Interval::new();
    walk(blocks,cols,|r,i,v| t.write(v,if r==96 { i as u8 } else { probs[r][i] }));
    (h.finish(),t.finish())
}
