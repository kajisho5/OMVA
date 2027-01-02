//! Unscaled AV1 inter prediction, 4:2:0 at 8 or 10 bits (§7.11.3).
use super::lossy::{Area,Picture};

/// Horizontal and vertical displacement in eighths of a luma sample.
/// With high precision disabled both components are even.
#[derive(Clone,Copy,Default,Debug,PartialEq,Eq)]
pub(super) struct Mv(pub i32,pub i32);

// Subpel_Filters[0] in §7.11.3.4. The two outside taps are zero.
// Even chroma phases cover all the displacements we can signal.
const REGULAR: [[i32;6];8] = [
    [0,0,128,0,0,0],
    [2,-10,122,18,-4,0],
    [2,-14,110,38,-10,2],
    [2,-16,94,58,-12,2],
    [2,-14,76,76,-14,2],
    [2,-12,58,94,-16,2],
    [2,-10,38,110,-14,2],
    [0,-4,18,122,-10,2],
];

fn filter(phase:i32,n:usize)->[i8;6] {
    let [a,b,c,d,e,f]=REGULAR[(phase as usize&15)>>1];
    // Subpel_Filters[4] folds each outer weight into its neighbour.
    let taps=if n==4 { [0,a+b,c,d,e+f,0] } else { [a,b,c,d,e,f] };
    // All taps are even. Halve them and reduce both rounding shifts
    // by one so each product fits in i32 for any i16 operand.
    taps.map(|x| (x/2) as i8)
}

fn sample(pic:&Picture,mv:Mv,area:Area,k:usize,compound:bool,out:&mut [i32]) {
    // Fixed row lengths let the compiler process adjacent samples together.
    match area.n>>(k!=0) as usize {
        4=>block::<4>(pic,mv,area,k,compound,out),
        8=>block::<8>(pic,mv,area,k,compound,out),
        16=>block::<16>(pic,mv,area,k,compound,out),
        _=>unreachable!(),
    }
}

fn block<const N:usize>(pic:&Picture,mv:Mv,area:Area,k:usize,compound:bool,out:&mut [i32]) {
    let sub=(k!=0) as usize;
    let (w,h)=(pic.w>>sub,pic.h>>sub);
    let plane=&pic.planes[k];
    let (dx,dy)=(mv.0<<(1-sub),mv.1<<(1-sub));
    let x=(area.x>>sub) as i32+(dx>>4);
    let y=(area.y>>sub) as i32+(dy>>4);
    let max=(1<<pic.depth)-1;
    let inside=x>=0 && y>=0 && x+N as i32<=w as i32 && y+N as i32<=h as i32;
    if inside && (dx|dy)&15==0 {
        for (i,row) in out.as_chunks_mut::<N>().0.iter_mut().enumerate() {
            let p=(y as usize+i)*w+x as usize;
            row.copy_from_slice(&plane[p..p+N]);
        }
        if compound { for v in out { *v<<=4; } }
        return;
    }

    // Filtered samples retain four fractional bits. The sum of positive
    // taps is at most 156 before halving, so 10-bit input fits in i16
    // after rounding. Do not clip before the second pass or blend.
    let fx=filter(dx,N);
    let fy=filter(dy,N);
    let mut tmp=[[0i16;N];21];
    let vertical=dy&15!=0;
    let (first,rows)=if vertical { (y-2,N+5) } else { (y,N) };
    let mut columns=[0;21];
    for (i,col) in columns[..N+5].iter_mut().enumerate() {
        *col=(x+i as i32-2).clamp(0,w as i32-1) as usize;
    }
    for (r,dst) in tmp[..rows].iter_mut().enumerate() {
        let base=(first+r as i32).clamp(0,h as i32-1) as usize*w;
        let row=&plane[base..base+w];
        if dx&15==0 {
            for j in 0..N { dst[j]=(row[columns[j+2]]<<4) as i16; }
        } else {
            let mut buf=[0;21];
            for j in 0..N+5 { buf[j]=row[columns[j]] as i16; }
            for j in 0..N {
                let mut sum=0;
                for t in 0..6 { sum+=i32::from(fx[t])*i32::from(buf[j+t]); }
                dst[j]=((sum+2)>>2) as i16;
            }
        }
    }
    for (i,row) in out.as_chunks_mut::<N>().0.iter_mut().enumerate() {
        if !vertical {
            for j in 0..N {
                let v=i32::from(tmp[i][j]);
                row[j]=if compound { v } else { ((v+8)>>4).clamp(0,max) };
            }
            continue;
        }
        for j in 0..N {
            let mut sum=0;
            for t in 0..6 { sum+=i32::from(fy[t])*i32::from(tmp[i+t][j]); }
            row[j]=if compound { (sum+32)>>6 } else { ((sum+512)>>10).clamp(0,max) };
        }
    }
}

pub(super) fn predict(refs:[Option<(&Picture,Mv)>;2],area:Area,k:usize)->Vec<i32> {
    let mut refs=refs.into_iter().flatten();
    let (pic,mv)=refs.next().expect("inter prediction needs a reference");
    let other=refs.next();
    let n=area.n>>(k!=0) as usize;
    let mut out=vec![0;n*n];
    sample(pic,mv,area,k,other.is_some(),&mut out);
    if let Some((second,offset))=other {
        let mut b=[0;16*16];
        sample(second,offset,area,k,true,&mut b[..n*n]);
        for (a,&v) in out.iter_mut().zip(&b) {
            *a=((*a+v+16)>>5).clamp(0,(1<<pic.depth)-1);
        }
    }
    out
}

fn error(a:&[i32],b:&[i32])->u64 {
    // Luma rows contain 8 or 16 samples. Each difference fits in 10
    // bits, so the square fits in u32 and eight squares fit in u64.
    a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0).map(|(x,y)| {
        let mut sum=0;
        for i in 0..8 {
            let d=u32::from(x[i].abs_diff(y[i]) as u16);
            sum+=u64::from(d*d);
        }
        sum
    }).sum()
}

fn distortion(target:&[i32],pic:&Picture,area:Area,mv:Mv,limit:u64)->u64 {
    let n=area.n;
    let x=area.x as i32+(mv.0>>3);
    let y=area.y as i32+(mv.1>>3);
    if (mv.0|mv.1)&7==0 && x>=0 && y>=0 && x as usize+n<=pic.w && y as usize+n<=pic.h {
        let mut sum=0;
        for (i,row) in target.chunks_exact(n).enumerate() {
            let p=(y as usize+i)*pic.w+x as usize;
            sum+=error(row,&pic.planes[0][p..p+n]);
            if sum>=limit { break; }
        }
        sum
    } else {
        let mut buf=[0;16*16];
        sample(pic,mv,area,0,false,&mut buf[..n*n]);
        error(target,&buf[..n*n])
    }
}

fn bits(delta:i32)->u64 {
    // Estimate the cost of sign, class and offset before entropy coding.
    if delta==0 { 0 } else { 4+((delta.unsigned_abs()-1)/8+1).ilog2() as u64 }
}

// A local diamond can lock on the wrong copy of a repeated glyph or
// stripe. Search a small uniform grid of interior points for one common
// translation. Cap each point's vote so moving foreground has less sway.
// The result is only a proposal. Never substitute it for the decoder's
// motion vector predictor (AV1 §7.10.2).
pub(super) fn translation(src:&Picture,reference:&Picture) -> Mv {
    let (w,h)=(src.w,src.h);
    let r=32.min(w.min(h)/4);
    let mut points=Vec::new();
    for y in (r..h-r).step_by((h-2*r).div_ceil(14)) {
        for x in (r..w-r).step_by((w-2*r).div_ceil(18)) {
            points.push((y*w+x,src.planes[0][y*w+x]));
        }
    }
    let mut best=(u32::MAX,usize::MAX,0,0);
    let radius=r as i32;
    for y in -radius..=radius {
        for x in -radius..=radius {
            let delta=y as isize*w as isize+x as isize;
            let mut sad=0;
            for &(at,sample) in &points {
                let p=reference.planes[0][at.wrapping_add_signed(delta)];
                sad+=p.abs_diff(sample).min(32<<(src.depth-8));
                if sad>best.0 { break; }
            }
            best=best.min((sad,(x.abs()+y.abs()) as usize,x,y));
        }
    }
    Mv(best.2*8,best.3*8)
}

pub(super) fn search(target:&[i32],pic:&Picture,area:Area,pred:Mv,lambda:u64)->Mv {
    let score=|v:Mv,limit:u64| {
        if v.0.abs()>=16384 || v.1.abs()>=16384 { return u64::MAX; }
        let rate=bits(v.0-pred.0)+bits(v.1-pred.1);
        let cost=lambda.saturating_mul(rate);
        if cost>=limit { return u64::MAX; }
        cost.saturating_add(distortion(target,pic,area,v,limit-cost))
    };
    let mut best=pred;
    let mut min=score(pred,u64::MAX);
    let floor=lambda.saturating_mul(4);
    if min<=floor { return best; }
    let mut consider=|v:Mv,best:&mut Mv| {
        let value=score(v,min);
        if value<min { *best=v; min=value; }
        min<=floor
    };
    if pred!=Mv::default() && consider(Mv::default(),&mut best) { return best; }
    let round=|v:i32| (v+4)&!7;
    let mut centre=Mv(round(best.0),round(best.1));
    if centre!=best && consider(centre,&mut best) { return best; }
    // Small translations of text or noise may be invisible at a coarse
    // scale. Check common offsets before moving the search centre.
    for distance in [8,16,24,32] {
        for (dx,dy) in [(-distance,0),(distance,0),(0,-distance),(0,distance)] {
            if consider(Mv(centre.0+dx,centre.1+dy),&mut best) { return best; }
        }
    }
    centre=Mv(round(best.0),round(best.1));
    // Follow the best whole-pixel direction, then refine down to a
    // quarter pixel. Bound the work even for long monotone ramps.
    for step in [64,16,8,4,2] {
        for _ in 0..if step>=8 { 3 } else { 1 } {
            let Mv(x,y)=centre;
            let old=best;
            for (dx,dy) in [(-step,0),(step,0),(0,-step),(0,step)] {
                if consider(Mv(x+dx,y+dy),&mut best) { return best; }
            }
            if step<=8 || best==old {
                for dx in [-step,step] {
                    for dy in [-step,step] { if consider(Mv(x+dx,y+dy),&mut best) { return best; } }
                }
            }
            if best==old { break; }
            centre=best;
        }
        if step==8 { centre=best; }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(depth:usize,v:i32)->Picture {
        Picture { w:32, h:32, depth, planes:[1024,256,256].map(|n| vec![v;n]) }
    }

    #[test]
    fn regular_impulses_and_compound_rounding() {
        let mut p=picture(8,0);
        let other=picture(8,128);
        let a=Area { x:8,y:8,n:8 };
        p.planes[0][8*32+10]=128;
        p.planes[1][4*16+4]=128;
        let first=Some((&p,Mv(4,0)));
        assert_eq!(&predict([first,None],a,0)[..8],&[0,76,76,0,2,0,0,0]);
        // The first prediction is -14 before clipping. Clipping before
        // the blend would give 64 at the first sample.
        let avg=predict([first,Some((&other,Mv(0,0)))],a,0);
        assert_eq!(&avg[..5],&[57,102,102,57,65]);
        let chroma=predict([Some((&p,Mv(8,0))),None],a,1);
        assert_eq!(&chroma[..4],&[76,0,0,0]);
    }

    #[test]
    fn two_pass_rounding() {
        let mut p=picture(8,0);
        let a=Area { x:8,y:8,n:8 };
        let mv=Mv(2,2);
        // The phase-four centre tap is 110. Rounding 220/8 gives 28,
        // then 3080/2048 rounds to 2. One division would give 1.
        p.planes[0][8*32+8]=2;
        assert_eq!(predict([Some((&p,mv)),None],a,0)[0],2);
        // The same taps give 316 then 272 for a compound prediction.
        // A zero second reference puts the blend exactly at 8.5.
        p.planes[0][8*32+8]=23;
        let other=picture(8,0);
        assert_eq!(predict([Some((&p,mv)),Some((&other,mv))],a,0)[0],9);
    }

    #[test]
    fn common_translation() {
        let mut a=picture(8,0);
        let mut b=picture(8,0);
        let mut seed=1234u32;
        for v in &mut a.planes[0] {
            seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v=(seed>>24) as i32;
        }
        for y in 3..32 {
            for x in 0..25 { b.planes[0][y*32+x]=a.planes[0][(y-3)*32+x+7]; }
        }
        assert_eq!(translation(&b,&a),Mv(56,-24));
        assert_eq!(translation(&a,&b),Mv(-56,24));
        assert_eq!(translation(&picture(8,0),&picture(8,0)),Mv(0,0));
    }

    #[test]
    fn negative_motion_extends_first_column() {
        let mut p=picture(10,0);
        p.planes[0][0]=512;
        let a=Area { x:0,y:0,n:16 };
        let v=predict([Some((&p,Mv(-4,0))),None],a,0);
        assert_eq!(&v[..4],&[560,256,0,8]);
    }

    #[test]
    fn search_finds_quarter_sample_motion() {
        let mut p=picture(10,0);
        for (i,v) in p.planes[0].iter_mut().enumerate() { *v=(i%32) as i32*24; }
        let a=Area { x:8,y:8,n:16 };
        let want=Mv(-2,0);
        let target=predict([Some((&p,want)),None],a,0);
        assert_eq!(search(&target,&p,a,Mv(0,0),1),want);
        assert_eq!(search(&target,&p,a,Mv(0,0),u64::MAX),Mv(0,0));
    }
}
