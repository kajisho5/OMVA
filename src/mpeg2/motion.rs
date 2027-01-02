//! H.262 §7.6. Predictors stay in frame coordinates for frame pictures.
use super::{Bits,invalid,R,syntax::Picture};

#[derive(Default,Clone,Copy)]
pub(super) struct Motion {
    pub xy: [i32;2],
    pub parity: usize,
}

pub(super) type Predictors = [[[i32;2];2];2];

impl Bits<'_> {
    #[inline]
    fn component(&mut self, f: usize, pred: &mut i32, field_y: bool) -> R<i32> {
        if f==15 { return Err(invalid("motion vector uses absent f_code")); }
        let code=i32::from(self.motion_code()?);
        let delta=if code==0 || f==1 { code } else {
            code.signum()*(((code.abs()-1)<<(f-1))+self.get(f-1)? as i32+1)
        };
        let extent=16<<(f-1);
        // §7.6.3.1 wraps over a power-of-two range centered on zero.
        let wrapped=((*pred>>usize::from(field_y))+delta+extent)&(2*extent-1);
        let v=wrapped-extent;
        *pred=v<<usize::from(field_y);
        if !(-extent..extent).contains(pred) || delta>=extent {
            return Err(invalid(&format!("motion differential {delta}, predictor {pred} outside range at bit {}",self.pos)));
        }
        Ok(v)
    }

    pub(super) fn vectors(&mut self, p: Picture, pred: &mut [[i32;2];2],
                          dir: usize, mode: usize) -> R<[Motion;4]> {
        let frame=p.structure==3;
        let field=!frame || mode!=2;
        let count=if (frame && mode==1) || (!frame && mode==2) {2} else {1};
        let mut result=[Motion::default();4];
        let mut dm=[0;2];
        for i in 0..count {
            if field && mode!=3 { result[i].parity=self.get(1)?; }
            for (axis,d) in dm.iter_mut().enumerate() {
                result[i].xy[axis]=self.component(p.f[dir][axis],&mut pred[i][axis],frame && field && axis==1)?;
                if mode==3 && self.bit()? { *d=if self.bit()? {-1} else {1}; }
            }
        }
        if count==1 { pred[1]=pred[0]; }
        if mode==3 {
            if p.kind!=2 { return Err(invalid("dual prime outside a P-picture")); }
            for i in 0..if frame {2} else {1} {
                let parity=if frame {i} else {p.structure-1};
                let m=if frame && (i==0)!=p.top {3} else {1};
                result[i]=Motion { xy:result[0].xy,parity };
                let mut xy=result[0].xy.map(|v| (v*m+i32::from(v>0))>>1);
                xy[0]+=dm[0];
                xy[1]+=dm[1]+2*parity as i32-1;
                result[i+2]=Motion { xy,parity:1-parity };
            }
        }
        Ok(result)
    }
}

/// Coordinates and dimensions in the reference field (or frame).
pub(super) struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub width: usize,
}

impl Region {
    pub fn read(&self, src: &[u8], xy: [i32;2], out: &mut [u8;256]) -> R<()> {
        self.predict(src,xy,out,self.w,false)
    }

    pub fn predict(&self, src: &[u8], [dx,dy]: [i32;2], out: &mut [u8], out_stride: usize, average: bool) -> R<()> {
        let x=self.x as i32+(dx>>1);
        let y=self.y as i32+(dy>>1);
        let a=(dx&1) as usize;
        let b=(dy&1) as usize;
        if x<0 || y<0 || x as usize+self.w+a>self.width ||
            (y as usize+self.h+b-1)*self.stride+x as usize+self.w+a>src.len() {
            return Err(invalid(&format!("reference outside picture at ({x},{y}), vector ({dx},{dy})")));
        }
        if out_stride<self.w || (self.h-1)*out_stride+self.w>out.len() {
            return Err(invalid("prediction outside destination picture"));
        }
        let src=&src[y as usize*self.stride+x as usize..];
        match self.w {
            16 => self.rows::<16>(src,out,out_stride,(a,b),average),
            8 => self.rows::<8>(src,out,out_stride,(a,b),average),
            _ => for i in 0..self.w {
                self.rows::<1>(&src[i..],&mut out[i..],out_stride,(a,b),average);
            },
        }
        Ok(())
    }

    // §7.6.4. Select once per region. For bidirectional or dual-prime
    // prediction, average only after rounding each prediction separately.
    #[inline(always)]
    fn rows<const W:usize>(&self, src:&[u8], out:&mut [u8], stride:usize, frac:(usize,usize), average:bool) {
        let s=self.stride;
        match frac {
            (0,0) => interpolate::<W,0>(src,src,s,out,stride,self.h,average),
            (1,0) => interpolate::<W,1>(src,&src[1..],s,out,stride,self.h,average),
            (0,1) => interpolate::<W,1>(src,&src[s..],s,out,stride,self.h,average),
            _ => interpolate::<W,2>(src,&src[1..],s,out,stride,self.h,average),
        }
    }
}

// Give the compiler two separate row views even when the second
// starts just one sample later. N is the number of half-sample axes.
#[inline(never)]
fn interpolate<const W:usize,const N:usize>(src:&[u8], other:&[u8], step:usize,
    out:&mut [u8], stride:usize, rows:usize, average:bool) {
    if average {
        render::<W,N,true>(src,other,step,out,stride,rows);
    } else {
        render::<W,N,false>(src,other,step,out,stride,rows);
    }
}

#[inline(always)]
fn render<const W:usize,const N:usize,const A:bool>(src:&[u8], other:&[u8], step:usize,
    out:&mut [u8], stride:usize, rows:usize) {
    let mut prev=[0u16;W];
    // Only a diagonal displacement needs the sum from the preceding
    // row. Retain it before rounding. The largest sum is 4*255+2.
    if N==2 {
        let p=src.first_chunk::<W>().unwrap();
        let q=other.first_chunk::<W>().unwrap();
        for i in 0..W { prev[i]=u16::from(p[i])+u16::from(q[i]); }
    }
    for (y,row) in out.chunks_mut(stride).take(rows).enumerate() {
        let start=(y+usize::from(N==2))*step;
        let dst=row.first_chunk_mut::<W>().unwrap();
        let p=src[start..].first_chunk::<W>().unwrap();
        let q=if N!=0 { other[start..].first_chunk::<W>().unwrap() } else {p};
        for i in 0..W {
            let v=if N==2 {
                let next=u16::from(p[i])+u16::from(q[i]);
                let v=(prev[i].wrapping_add(next).wrapping_add(2)>>2) as u8;
                prev[i]=next;
                v
            } else if N==1 {
                mean(q[i],p[i])
            } else { p[i] };
            dst[i]=if A { mean(v,dst[i]) } else { v };
        }
    }
}

#[inline(always)]
fn mean(a:u8, b:u8) -> u8 { ((u16::from(a)+u16::from(b)+1)>>1) as u8 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation() {
        let r=Region { x:1,y:1,w:1,h:1,stride:3,width:3 };
        let mut out=[0;256];
        for (mv,want) in [([0,0],12),([-1,0],9),([1,1],19),([0,-1],8)] {
            r.read(&[0,4,7,5,12,17,8,21,26],mv,&mut out).unwrap();
            assert_eq!(out[0],want);
        }
        assert!(r.read(&[0;9],[3,0],&mut out).is_err());
    }

    #[test]
    fn wrap_and_scale() {
        let mut b=Bits { data:&[0b0100_1101,0b0100_0000],pos:0 };
        let mut p=15;
        assert_eq!(b.component(1,&mut p,false).unwrap(),-16);
        assert_eq!(b.component(1,&mut p,false).unwrap(),15);
        p= -3;
        assert_eq!(b.component(2,&mut p,true).unwrap(),0);
        assert_eq!(p,0);
    }

    #[test]
    fn interpolation_all_block_shapes() {
        // A negative odd displacement selects the sample before the
        // origin. Use Euclidean division and a literal rectangular
        // average here to check §7.6.4 independently of the row loops.
        let src:Vec<_>=(0..32*64usize).map(|i| ((i*i*73+i*211+3)>>3) as u8).collect();
        for (w,h) in [(16,16),(16,8),(8,16),(8,8),(8,4)] {
            for field in 0..=1 {
                let stride=32<<field;
                let r=Region { x:3,y:3,w,h,stride,width:32 };
                let dst_stride=21<<field;
                let n=(h-1)*dst_stride+w;
                for dx in -7i32..=7 {
                    for dy in -7i32..=7 {
                        let x=3+dx.div_euclid(2);
                        let y=3+dy.div_euclid(2);
                        let nx=1+dx.rem_euclid(2) as usize;
                        let ny=1+dy.rem_euclid(2) as usize;
                        for average in [false,true] {
                            let mut out=[179;704];
                            let mut want=out;
                            let result=r.predict(&src,[dx,dy],&mut out[..n],dst_stride,average);
                            if x<0 || y<0 {
                                assert!(result.is_err());
                                assert_eq!(out,want);
                                continue;
                            }
                            result.unwrap();
                            for j in 0..h {
                                for i in 0..w {
                                    let start=(y as usize+j)*stride+x as usize+i;
                                    let mut sum=0;
                                    for t in 0..ny {
                                        for k in 0..nx { sum+=usize::from(src[start+t*stride+k]); }
                                    }
                                    let v=(sum+nx*ny/2)/(nx*ny);
                                    let d=&mut want[j*dst_stride+i];
                                    *d=if average { (v+usize::from(*d)).div_ceil(2) as u8 } else { v as u8 };
                                }
                            }
                            assert_eq!(out,want);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn last_sample_must_fit() {
        for w in [8,16] {
            let r=Region { x:0,y:0,w,h:8,stride:48,width:w+1 };
            for dx in 0..=1 {
                for dy in 0..=1 {
                    let n=(7+dy as usize)*48+w+dx as usize;
                    let data=vec![255;n];
                    let mut dst=[0;256];
                    assert!(r.read(&data[..n-1],[dx,dy],&mut dst).is_err());
                    assert_eq!(dst,[0;256]);
                    assert!(r.predict(&data,[dx,dy],&mut dst[..8*w-1],w,false).is_err());
                    assert_eq!(dst,[0;256]);
                    r.read(&data,[dx,dy],&mut dst).unwrap();
                    assert!(dst[..8*w].iter().all(|&v|v==255));
                    assert!(r.read(&[0;512],[3,dy],&mut dst).is_err());
                }
            }
        }
    }

    #[test]
    fn all_motion_differentials() {
        // Every motion_code, residual and f_code. §7.6.3.1 allows
        // the negative endpoint, but excludes the positive endpoint.
        for f in 1..=9 {
            let scale=1i32<<(f-1);
            let extent=16*scale;
            for &(word,len,value) in super::super::tables::MOTION {
                let code=i32::from(value);
                let size=if code==0 { 0 } else { f-1 };
                for residual in 0..1i32<<size {
                    let n=usize::from(len)+size;
                    let offset=(residual as usize+f)%8;
                    let bits=((u32::from(word)<<size)|residual as u32)<<(32-n-offset);
                    let data=bits.to_be_bytes();
                    let mut b=Bits { data:&data,pos:offset };
                    let mut pred=if code<0 { -extent } else { extent-1 };
                    let delta=code.signum()*((code.abs()-1)*scale+residual+1);
                    let mut v=pred+delta;
                    if v< -extent { v+=2*extent; }
                    if v>=extent { v-=2*extent; }
                    let got=b.component(f,&mut pred,false);
                    if delta==extent { assert!(got.is_err()); }
                    else { assert_eq!(got.unwrap(),v); }
                    assert_eq!(b.pos,offset+n);
                    assert_eq!(pred,v);
                }
            }
        }
    }
}
