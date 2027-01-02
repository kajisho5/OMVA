//! Coefficient context, quantization, inverse transforms (§§13–14).
use super::{Bits,R,header::{Config,Header},tables::{AC,DC}};

pub(super) type Block=[i16;16];
pub(super) type Context=[u8;9];
pub(super) type Residual=[Block;24];

const ORDER: [usize;16]=[0,1,4,8,5,2,3,6,9,12,13,10,7,11,14,15];
const BAND: [u8;16]=[0,1,2,3,6,4,5,6,6,6,6,6,6,6,6,7];
const EXTRA: [&[u8];6]=[
    &[159],&[165,145],&[173,148,140],&[176,155,140,135],&[180,157,141,134,130],
    &[254,254,243,230,196,177,153,140,133,130,129],
];

impl Bits<'_> {
    #[inline(never)]
    fn large(&mut self, p: &[u8;11]) -> R<i32> {
        if !self.read(p[3])? {
            return Ok(if self.read(p[4])? {3+i32::from(self.read(p[5])?)} else {2});
        }
        let cat=if !self.read(p[6])? { usize::from(self.read(p[7])?) } else {
            let high=usize::from(self.read(p[8])?);
            2+high*2+usize::from(self.read(p[9+high])?)
        };
        let mut extra=0;
        for &v in EXTRA[cat] { extra=2*extra+i32::from(self.read(v)?); }
        Ok(3+(2<<cat)+extra)
    }

    // 0 for EOB immediately, 1 for tokens without a nonzero AC
    // term, 2 for a block requiring the full transform. In particular
    // a run of sixteen zero tokens still counts for the neighbours.
    fn coefficients(&mut self, probs: &[u8;1056], plane: usize, q: [i32;2],
                    context: usize, block: &mut Block) -> R<usize> {
        let probs=&probs.as_chunks::<11>().0.as_chunks::<24>().0[plane];
        let first=usize::from(plane==0);
        let mut p=&probs[3*first+context];
        if !self.read(p[0])? { return Ok(0); }
        let mut used=1;
        for pos in first..16 {
            let mut ctx=0;
            if self.read(p[1])? {
                let v=if self.read(p[2])? { ctx=2; self.large(p)? } else { ctx=1; 1 };
                let coeff=v.wrapping_mul(q[usize::from(pos!=0)]);
                block[ORDER[pos]]=(if self.flag()? {coeff.wrapping_neg()} else {coeff}) as i16;
                used=1+usize::from(pos!=0);
            }
            if pos==15 { break; }
            p=&probs[3*usize::from(BAND[pos+1])+ctx];
            if ctx!=0 && !self.read(p[0])? { break; }
        }
        Ok(used)
    }
}

// The first pass wraps to 16 bits. In the second, each term is
// bounded by 32768, except for the cosine rotation (less than 1.31
// times this magnitude). After dividing by eight each output fits i16.
#[inline(always)]
fn transform(block: &mut Block, walsh: bool) {
    for pass in 0..2 {
        let step=if pass==0 {4} else {1};
        for i in 0..4 {
            let at=|n: usize| i*(5-step)+n*step;
            let [a,b,c,d]=std::array::from_fn(|n| i32::from(block[at(n)]));
            let row=if walsh {
                [a+b+c+d,a+b-c-d,a-b-c+d,a-b+c-d]
            } else {
                // Odd frequencies in the 4-point cosine matrix use Q16.
                let cos=|v: i32| v+((v*20091)>>16);
                let sin=|v: i32| (v*35468)>>16;
                let x=cos(b)+sin(d);
                let y=sin(b)-cos(d);
                [a+c+x,a-c+y,a-c-y,a+c-x]
            };
            for (n,v) in row.into_iter().enumerate() {
                block[at(n)]=(if pass==0 {v} else {(v+if walsh {3} else {4})>>3}) as i16;
            }
        }
    }
}

// DC alone is replicated by the first pass. Only the second pass
// has a bias. A Y block can have a DC term from Y2 even at EOB.
#[inline(always)]
fn finish(block: &mut Block, walsh: bool, used: usize) {
    if used==2 {
        transform(block,walsh);
    } else if block[0]!=0 {
        let v=((i32::from(block[0])+if walsh {3} else {4})>>3) as i16;
        block.fill(v);
    }
}

impl Header<'_> {
    pub fn parameter(&self, cfg: &Config, segment: usize, feature: usize) -> i32 {
        let base=if feature==0 {self.q} else {self.level};
        if !self.segmented { return base; }
        let v=cfg.segment[feature][segment];
        if cfg.absolute {v} else {v+base}
    }

    fn factors(&self, cfg: &Config, segment: usize) -> [[i32;2];4] {
        let base=self.parameter(cfg,segment,0).clamp(0,127);
        let [y,wd,wa,ud,ua]=self.delta.map(|v| (base+v).clamp(0,127) as usize);
        let luma=[DC[y],AC[base as usize]];
        let walsh=[DC[wd]*2,(AC[wa]*155/100).max(8)];
        [luma,walsh,[DC[ud].min(132),AC[ua]],luma]
    }

    pub fn skip_residual(&self, split: bool, contexts: (&mut Context,&mut Context)) {
        let (left,above)=contexts;
        let n=if split {8} else {9};
        above[..n].fill(0);
        left[..n].fill(0);
    }

    pub fn residual(&self, cfg: &Config, segment: usize, b: &mut Bits<'_>,
                    split: bool, contexts: (&mut Context,&mut Context)) -> R<(Residual,bool)> {
        let (left,above)=contexts;
        let mut blocks=[[0;16];24];
        let q=self.factors(cfg,segment);
        let probs=&self.probs.coeff;
        let mut nonzero=false;
        if !split {
            let mut dc=[0;16];
            let n=b.coefficients(probs,1,q[1],usize::from(above[8]+left[8]),&mut dc)?;
            nonzero=n!=0;
            left[8]=u8::from(nonzero);
            above[8]=left[8];
            if nonzero {
                finish(&mut dc,true,n);
                for i in 0..16 { blocks[i][0]=dc[i]; }
            }
        }
        for (i,block) in blocks.iter_mut().enumerate() {
            let (plane,x,y)=if i<16 { (if split {3} else {0},i%4,i/4) } else {
                let offset=4+(i-16)/4*2;
                (2,offset+i%2,offset+i/2%2)
            };
            let n=b.coefficients(probs,plane,q[plane],usize::from(above[x]+left[y]),block)?;
            left[y]=u8::from(n!=0);
            above[x]=left[y];
            nonzero|=n!=0;
            finish(block,false,n);
        }
        Ok((blocks,nonzero))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basis() {
        for walsh in [false,true] {
            let mut a=[0;16];
            a[0]=12;
            transform(&mut a,walsh);
            assert_eq!(a,[if walsh {1} else {2};16]);
        }
        let mut a=[0;16];
        a[1]=80;
        transform(&mut a,true);
        assert_eq!(a[..4],[10,10,-10,-10]);
        let mut a=[0;16];
        a[1]=80;
        transform(&mut a,false);
        assert_eq!(a[..4],[13,5,-5,-13]);
    }

    #[test]
    fn a_block_of_zero_tokens_is_not_an_empty_one() {
        // No end of the block, and then a zero at each place.
        let mut b=Bits::new(&[128,0,0,0]).unwrap();
        let mut block=[0;16];
        assert_eq!(b.coefficients(&[128;1056],3,[12,8],0,&mut block).unwrap(),1);
        assert_eq!(block,[0;16]);
        let mut b=Bits::new(&[0,0,0,0]).unwrap();
        assert_eq!(b.coefficients(&[128;1056],3,[12,8],0,&mut block).unwrap(),0);
    }

    #[test]
    fn signs() {
        let mut b=Bits::new(&[0b1101_0000,0,0]).unwrap();
        let mut block=[0;16];
        assert_eq!(b.coefficients(&[128;1056],3,[12,8],0,&mut block).unwrap(),1);
        assert_eq!(block[0],-12);
        assert_eq!(block[1..],[0;15]);
    }

    #[test]
    fn dc_values_match_both_passes() {
        for walsh in [false,true] {
            for v in i16::MIN..=i16::MAX {
                let mut full=[0;16];
                full[0]=v;
                let mut fast=full;
                transform(&mut full,walsh);
                finish(&mut fast,walsh,1);
                assert_eq!(full,fast);
            }
        }
    }

    #[test]
    fn skip_leaves_y2_context_only_for_split_blocks() {
        let mut key=[0;106];
        key[..10].copy_from_slice(&[16,8,0,0x9d,1,42,16,0,16,0]);
        let h=Config::default().parse(&key).unwrap();
        let mut left=[1;9];
        let mut above=[1;9];
        h.skip_residual(true,(&mut left,&mut above));
        assert_eq!(left,[0,0,0,0,0,0,0,0,1]);
        assert_eq!(above,left);
        h.skip_residual(false,(&mut left,&mut above));
        assert_eq!((left,above),([0;9],[0;9]));
    }

    #[test]
    fn token_context_and_scan() {
        let mut seed=147u32;
        let mut next=|| {
            seed^=seed<<13;
            seed^=seed>>17;
            seed^=seed<<5;
            seed as u8
        };
        for i in 0..1024 {
            let probs=std::array::from_fn(|_| next());
            let mut data: [u8;64]=std::array::from_fn(|_| next());
            data[0]=data[0].min(254);
            let mut b=Bits::new(&data).unwrap();
            let mut slow=Bits::new(&data).unwrap();
            let mut block=[0;16];
            let mut expected=[0;16];
            let (plane,mut ctx)=(i%4,i%3);
            let q=[i32::from(next())+1,i32::from(next())+1];
            let n=b.coefficients(&probs,plane,q,ctx,&mut block).unwrap();
            let mut used=0;
            let mut zero=false;
            for k in usize::from(plane==0)..16 {
                let at=((plane*8+usize::from(BAND[k]))*3+ctx)*11;
                let p=&probs[at..at+11];
                if !zero && !slow.read(p[0]).unwrap() { break; }
                let v=if !slow.read(p[1]).unwrap() {0}
                    else if !slow.read(p[2]).unwrap() {1}
                    else {slow.large(p.try_into().unwrap()).unwrap()};
                ctx=v.min(2) as usize;
                zero=v==0;
                used=used.max(1);
                if !zero {
                    if k!=0 { used=2; }
                    let magnitude=v*q[usize::from(k!=0)];
                    let value=if slow.flag().unwrap() {-magnitude} else {magnitude};
                    expected[ORDER[k]]=value as i16;
                }
            }
            assert_eq!((n,block,b.position()),(used,expected,slow.position()));
        }
    }
}
