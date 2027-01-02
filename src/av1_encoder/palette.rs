//! AV1 two-colour luma palettes for 8x8 and 16x16 blocks.
//! The range coder uses the cumulative probabilities of the specification.
use super::{Writer,levels::literal};

type Binary=[u16;3];
pub(super) type Pair=Option<[i32;2]>;

pub(super) struct Palette {
    depth:u32,
    present:[[Binary;3];2],
    size:[[u16;8];2],
    color:[Binary;5],
    uv:[Binary;2],
}

pub(super) fn pair(samples:&[i32]) -> Pair {
    let first=samples[0];
    let second=*samples.iter().find(|&&v| v!=first)?;
    if samples.iter().any(|&v| v!=first && v!=second) {return None;}
    Some([first.min(second),first.max(second)])
}

impl Palette {
    pub fn new(depth:usize)->Self {
        let bin=|v| [v,32768,0];
        Self {
            depth:depth as u32,
            // Default_Palette_Y_Mode_Cdf and Default_Palette_Y_Size_Cdf,
            // bsizeCtx 0 and 2. Chroma always uses the DC prediction.
            present:[[31676,3419,1261].map(bin),[31823,3400,781].map(bin)],
            size:[[7952,13000,18149,21478,25527,29241,32768,0],
                  [7788,12741,17325,20500,24315,28530,32768,0]],
            color:[28710,16384,10553,27036,31603].map(bin),
            uv:[32461,21488].map(bin),
        }
    }

    pub fn write(&mut self,out:&mut Writer,dc:bool,colors:Pair,[above,left]:[Pair;2],top:bool,samples:&[i32]) {
        let n=samples.len().isqrt();
        let ctx=above.is_some() as usize+left.is_some() as usize;
        let size=usize::from(n==16);
        if dc { out.symbol(&mut self.present[size][ctx],colors.is_some() as usize); }
        if let Some([a,b])=colors {
            out.symbol(&mut self.size[size],0);
            // Above is excluded from the cache on a 64-pixel boundary,
            // but still counts for has_palette_y.
            let mut cache=Vec::with_capacity(4);
            if let Some(p)=above.filter(|_| !top) {cache.extend(p);}
            if let Some(p)=left {cache.extend(p);}
            cache.sort_unstable();
            cache.dedup();
            let mut used=0;
            let mut other=a;
            for v in cache {
                let hit=v==a || v==b;
                literal(out,u32::from(hit),1);
                if v==a {other=b;}
                used+=usize::from(hit);
                if used==2 {break;}
            }
            if used==0 {
                literal(out,a as u32,self.depth);
                literal(out,3,2);
                literal(out,(b-a-1) as u32,self.depth);
            } else if used==1 {
                literal(out,other as u32,self.depth);
            }
        }
        out.symbol(&mut self.uv[colors.is_some() as usize],0);
        let Some([_,high])=colors else {return};
        // Traverse the colour map by diagonals. Left and above each
        // vote twice, above-left once. With two colours, the score
        // partitions are (2,0), (5,0), (4,1) and (3,2).
        let bit=|i:usize| usize::from(samples[i]==high);
        literal(out,bit(0) as u32,1);
        for d in 1..2*n-1 {
            for x in (d.saturating_sub(n-1)..=d.min(n-1)).rev() {
                let y=d-x;
                let i=y*n+x;
                let (ctx,first)=if x==0 || y==0 {
                    (0,bit(if x==0 {i-n} else {i-1}))
                } else {
                    let s=2*(bit(i-1)+bit(i-n))+bit(i-n-1);
                    (4-s.min(5-s),usize::from(s>2))
                };
                out.symbol(&mut self.color[ctx],first^bit(i));
            }
        }
    }
}

#[test]
fn two_distinct_entries_in_increasing_order() {
    assert_eq!(pair(&[1;64]),None);
    assert_eq!(pair(&[300,0,300,1]),None);
    assert_eq!(pair(&[1023,0,0,1023]),Some([0,1023]));
    assert_eq!(pair(&[7,9,7,9]),Some([7,9]));
}
