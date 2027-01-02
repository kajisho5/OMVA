//! Unscaled VP9 inter prediction on 4:2:0 references (§8.5.2).
use super::lossy::{Area,Picture};

/// Row and column in eighths of a luma sample. With high precision
/// disabled the smallest displacement is two units.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub(super) struct Mv(pub i32,pub i32);

// Even phases of subpel_filters[EIGHTTAP], §8.5.2.4. Chroma uses all
// eight rows at quarter-luma precision, luma uses every other row.
const TAPS:[[i32;8];8]=[
    [0,0,0,128,0,0,0,0],
    [-1,3,-10,122,18,-6,2,0],
    [-1,4,-16,112,37,-11,4,-1],
    [-1,5,-19,97,58,-16,5,-1],
    [-1,6,-19,78,78,-19,6,-1],
    [-1,5,-16,58,97,-19,5,-1],
    [-1,4,-11,37,112,-16,4,-1],
    [0,2,-6,18,122,-10,3,-1],
];

// With equal frame sizes the scaling step is 16. Adding the block
// origin to the limits in §8.5.2.2 gives these bounds in sixteenths.
fn start(pos:usize,delta:i32,sub:usize,n:usize,length:usize)->i32 {
    let base=((pos>>sub) as i32)*16;
    (base+((2*delta)>>sub)).clamp(-16*(n as i32+4),16*(length as i32+3))
}

fn sample(pic:&Picture,mv:Mv,a:Area,k:usize,out:&mut [i32]) {
    let sub=(k!=0) as usize;
    let (w,h,n)=(pic.w>>sub,pic.h>>sub,a.n>>sub);
    let x=start(a.x,mv.1,sub,n,w);
    let y=start(a.y,mv.0,sub,n,h);
    let fx=TAPS[((x&15)>>1) as usize];
    let fy=TAPS[((y&15)>>1) as usize];
    let (left,top)=(x>>4,y>>4);
    let max=(1<<pic.depth)-1;
    let plane=&pic.planes[k];

    // The reference padding repeats the last visible row and column.
    // Every horizontal result must be rounded and clipped before the
    // vertical pass, even when a second reference will be blended.
    let mut tmp=[0;16*23];
    let rows=if y&15==0 {3..n+3} else {0..n+7};
    for r in rows {
        let sy=(top+r as i32-3).clamp(0,h as i32-1) as usize;
        let row=&plane[sy*w..(sy+1)*w];
        let dst=&mut tmp[r*n..][..n];
        if x&15==0 && left>=0 && left as usize+n<=w {
            dst.copy_from_slice(&row[left as usize..][..n]);
            continue;
        }
        if left>=3 && left as usize+n+4<=w {
            let slice=&row[left as usize-3..];
            for (v,window) in dst.iter_mut().zip(slice.windows(8)) {
                let mut sum=0;
                for i in 0..8 {sum+=fx[i]*window[i];}
                *v=((sum+64)>>7).clamp(0,max);
            }
            continue;
        }
        for c in 0..n {
            let mut sum=0;
            for (t,weight) in fx.iter().enumerate() {
                let sx=(left+(c+t) as i32-3).clamp(0,w as i32-1) as usize;
                sum+=weight*row[sx];
            }
            tmp[r*n+c]=((sum+64)>>7).clamp(0,max);
        }
    }
    if y&15==0 {
        out.copy_from_slice(&tmp[3*n..][..n*n]);
        return;
    }
    for (i,v) in out.iter_mut().enumerate() {
        let mut sum=0;
        for (t,weight) in fy.iter().enumerate() { sum+=weight*tmp[i+t*n]; }
        *v=((sum+64)>>7).clamp(0,max);
    }
}

pub(super) fn predict(references:[Option<(&Picture,Mv)>;2],a:Area,k:usize)->Vec<i32> {
    let mut refs=references.into_iter().flatten();
    let (pic,mv)=refs.next().expect("inter prediction needs a reference");
    let n=a.n>>(k!=0) as usize;
    let mut out=vec![0;n*n];
    sample(pic,mv,a,k,&mut out);
    if let Some((pic,mv))=refs.next() {
        let mut second=[0;16*16];
        sample(pic,mv,a,k,&mut second[..n*n]);
        for (v,&b) in out.iter_mut().zip(&second) { *v=(*v+b+1)>>1; }
    }
    out
}

fn error(a:&[i32],b:&[i32])->u64 {
    // At most 256 squared differences of 10-bit samples.
    a.iter().zip(b).map(|(&x,&y)| ((x-y)*(x-y)) as u32).sum::<u32>() as u64
}

fn distortion(target:&[i32],pic:&Picture,a:Area,mv:Mv,limit:u64)->u64 {
    let x=a.x as i32+(mv.1>>3);
    let y=a.y as i32+(mv.0>>3);
    let n=a.n;
    if (mv.0|mv.1)&7==0 && x>=0 && y>=0 && x as usize+n<=pic.w && y as usize+n<=pic.h {
        let mut sum=0;
        for (i,row) in target.chunks_exact(n).enumerate() {
            let pos=(y as usize+i)*pic.w+x as usize;
            sum+=error(row,&pic.planes[0][pos..pos+n]);
            if sum>=limit { break; }
        }
        sum
    } else {
        let mut buf=[0;16*16];
        sample(pic,mv,a,0,&mut buf[..n*n]);
        error(target,&buf[..n*n])
    }
}

fn bits(delta:i32)->u64 {
    // Approximate sign, class and offset before probability coding.
    if delta==0 { 0 } else { 4+((delta.unsigned_abs()-1)/8+1).ilog2() as u64 }
}

pub(super) fn search(target:&[i32],pic:&Picture,a:Area,pred:Mv,lambda:u64)->Mv {
    let limit=|v:i32| v.clamp(-128,128)&!1;
    let mut best=Mv(limit(pred.0),limit(pred.1));
    let mut score=u64::MAX;
    let mut consider=|v:Mv,best:&mut Mv| {
        if v.0.abs()>128 || v.1.abs()>128 { return false; }
        let rate=bits(v.0-pred.0)+bits(v.1-pred.1);
        let cost=lambda.saturating_mul(rate);
        if cost>=score { return false; }
        let value=cost.saturating_add(distortion(target,pic,a,v,score-cost));
        if value<score { *best=v; score=value; }
        // Every nonzero difference costs at least four estimated bits.
        score<=lambda.saturating_mul(4)
    };
    if consider(best,&mut best) { return best; }
    if best!=Mv::default() && consider(Mv::default(),&mut best) { return best; }
    let round=|v:i32| (v+4)&!7;
    let mut centre=Mv(round(best.0),round(best.1));
    if centre!=best && consider(centre,&mut best) { return best; }
    // Probe common small translations of sharp text and texture before
    // moving the centre on a coarser grid.
    for d in [8,16,24,32] {
        for (dy,dx) in [(0,-d),(0,d),(-d,0),(d,0)] {
            if consider(Mv(centre.0+dy,centre.1+dx),&mut best) { return best; }
        }
    }
    centre=Mv(round(best.0),round(best.1));
    for step in [64,16,8,4,2] {
        for _ in 0..if step>=8 { 3 } else { 1 } {
            let old=best;
            for dy in [-step,0,step] {
                for dx in [-step,0,step] {
                    if dy==0 && dx==0 { continue; }
                    if consider(Mv(centre.0+dy,centre.1+dx),&mut best) { return best; }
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
        Picture { w:32,h:32,depth,planes:[1024,256,256].map(|n|vec![v;n]) }
    }

    #[test]
    fn luma_and_chroma_phases() {
        let mut p=picture(8,0);
        let a=Area { x:8,y:8,n:8 };
        p.planes[0][8*32+10]=128;
        p.planes[1][4*16+6]=128;
        let r=[Some((&p,Mv(0,4))),None];
        assert_eq!(&predict(r,a,0)[..8],&[0,78,78,0,6,0,0,0]);
        assert_eq!(&predict(r,a,1)[..4],&[0,37,112,0]);
    }

    #[test]
    fn clip_before_vertical_filter_and_blend() {
        let mut p=picture(8,0);
        let q=picture(8,0);
        let a=Area { x:8,y:8,n:8 };
        p.planes[0][8*32+8..8*32+10].fill(255);
        // Horizontal overshoot clips to 255. Vertical tap 78 produces
        // 155, so blending with zero must round up to 78.
        let first=Some((&p,Mv(4,4)));
        assert_eq!(predict([first,None],a,0)[0],155);
        assert_eq!(predict([first,Some((&q,Mv(0,0)))],a,0)[0],78);
    }

    #[test]
    fn round_each_filter_pass() {
        let mut p=picture(8,0);
        p.planes[0][8*32+8]=1;
        let a=Area { x:8,y:8,n:8 };
        // At half phase the centre tap contributes 78/128. Each pass
        // rounds this to one, but a combined division would round down.
        assert_eq!(predict([Some((&p,Mv(4,4))),None],a,0)[0],1);
    }

    #[test]
    fn negative_motion_repeats_top_edge() {
        let mut p=picture(10,0);
        p.planes[0][0]=512;
        let a=Area { x:0,y:0,n:16 };
        let v=predict([Some((&p,Mv(-4,0))),None],a,0);
        assert_eq!([v[0],v[16],v[32],v[48],v[64]],[568,256,0,20,0]);
    }

    #[test]
    fn quarter_sample_search_and_rate_penalty() {
        let mut p=picture(10,0);
        for (i,v) in p.planes[0].iter_mut().enumerate() { *v=(i%32) as i32*24; }
        let a=Area { x:8,y:8,n:16 };
        let want=Mv(0,-2);
        let target=predict([Some((&p,want)),None],a,0);
        assert_eq!(search(&target,&p,a,Mv(0,0),1),want);
        assert_eq!(search(&target,&p,a,Mv(0,0),u64::MAX),Mv(0,0));
    }
}
