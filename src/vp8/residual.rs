//! Coefficient context, quantization, inverse transforms (§§13–14).
use super::{Bits,R,header::{Config,Header},tables::{AC,DC}};

pub(super) type Block=[i32;16];
pub(super) type Context=[usize;9];
pub(super) type Residual=[Block;24];

const ORDER: [usize;16]=[0,1,4,8,5,2,3,6,9,12,13,10,7,11,14,15];
const BAND: [usize;16]=[0,1,2,3,6,4,5,6,6,6,6,6,6,6,6,7];
const EXTRA: [&[u8];6]=[
    &[159],&[165,145],&[173,148,140],&[176,155,140,135],&[180,157,141,134,130],
    &[254,254,243,230,196,177,153,140,133,130,129],
];

impl Bits<'_> {
    fn magnitude(&mut self, p: &[u8]) -> R<i32> {
        if !self.read(p[1])? { return Ok(0); }
        if !self.read(p[2])? { return Ok(1); }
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

    fn coefficients(&mut self, probs: &[u8], plane: usize, q: [i32;2],
                    mut context: usize, block: &mut Block) -> R<usize> {
        let mut zero=false;
        let mut used=0;
        for pos in usize::from(plane==0)..16 {
            let i=((plane*8+BAND[pos])*3+context)*11;
            let p=&probs[i..i+11];
            if !zero && !self.read(p[0])? { break; }
            let v=self.magnitude(p)?;
            context=v.min(2) as usize;
            zero=v==0;
            // The neighbours count a block with tokens, also if all of them are zero: the
            // decoder of RFC 6386 asks for the position behind the last token (§20.16), and it
            // decides where the text does not agree with it (§1).
            used=1;
            if !zero {
                let coeff=v*q[usize::from(pos!=0)];
                block[ORDER[pos]]=i32::from(if self.flag()? {-coeff} else {coeff} as i16);
            }
        }
        Ok(used)
    }
}

fn transform(block: &mut Block, walsh: bool) {
    for pass in 0..2 {
        let step=if pass==0 {4} else {1};
        for i in 0..4 {
            let at=|n: usize| i*(5-step)+n*step;
            let [a,b,c,d]=std::array::from_fn(|n| block[at(n)]);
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
                block[at(n)]=if pass==0 {i32::from(v as i16)} else {(v+if walsh {3} else {4})>>3};
            }
        }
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

    pub fn residual(&mut self, cfg: &Config, segment: usize, row: usize,
                    split: bool, skip: bool, contexts: (&mut Context,&mut Context)) -> R<(Residual,bool)> {
        let (left,above)=contexts;
        let mut blocks=[[0;16];24];
        if skip {
            let n=if split {8} else {9};
            above[..n].fill(0);
            left[..n].fill(0);
            return Ok((blocks,false));
        }
        let q=self.factors(cfg,segment);
        let t=row%self.tokens.len();
        let b=&mut self.tokens[t];
        let probs=&self.probs.coeff;
        let mut nonzero=false;
        if !split {
            let mut dc=[0;16];
            let n=b.coefficients(probs,1,q[1],above[8]+left[8],&mut dc)?;
            left[8]=n;
            above[8]=n;
            nonzero=n!=0;
            transform(&mut dc,true);
            for i in 0..16 { blocks[i][0]=dc[i]; }
        }
        for (i,block) in blocks.iter_mut().enumerate() {
            let (plane,x,y)=if i<16 { (if split {3} else {0},i%4,i/4) } else {
                let offset=4+(i-16)/4*2;
                (2,offset+i%2,offset+i/2%2)
            };
            let n=b.coefficients(probs,plane,q[plane],above[x]+left[y],block)?;
            left[y]=n;
            above[x]=n;
            nonzero|=n!=0;
            if n==0 {
                // After Y2 only a constant DC signal can remain.
                let dc=(block[0]+4)>>3; block.fill(dc);
            } else {
                transform(block,false);
            }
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
}
