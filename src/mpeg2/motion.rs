//! H.262 §7.6. Predictors stay in frame coordinates for frame pictures.
use super::{Bits,invalid,R,syntax::Picture,tables::MOTION};

#[derive(Default,Clone,Copy)]
pub(super) struct Motion {
    pub xy: [i32;2],
    pub parity: usize,
}

pub(super) type Predictors = [[[i32;2];2];2];

impl Bits<'_> {
    fn component(&mut self, f: usize, pred: &mut i32, field_y: bool) -> R<i32> {
        if f==15 { return Err(invalid("motion vector uses absent f_code")); }
        let code=i32::from(self.code(MOTION)?);
        let extent=16<<(f-1);
        let delta=if code==0 { 0 } else {
            code.signum()*(((code.abs()-1)<<(f-1))+self.get(f-1)? as i32+1)
        };
        let v=((*pred>>usize::from(field_y))+delta+extent).rem_euclid(extent*2)-extent;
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
    pub fn read(&self, src: &[u8], [dx,dy]: [i32;2], out: &mut [u8;256]) -> R<()> {
        let x=self.x as i32+(dx>>1);
        let y=self.y as i32+(dy>>1);
        let a=(dx&1) as usize;
        let b=(dy&1) as usize;
        if x<0 || y<0 || x as usize+self.w+a>self.width ||
            (y as usize+self.h+b-1)*self.stride+x as usize+self.w+a>src.len() {
            return Err(invalid(&format!("reference outside picture at ({x},{y}), vector ({dx},{dy})")));
        }
        for j in 0..self.h {
            let start=(y as usize+j)*self.stride+x as usize;
            let out=&mut out[j*self.w..][..self.w];
            let upper=&src[start..][..self.w+a];
            if a+b==0 {
                out.copy_from_slice(upper);
                continue;
            }
            if b==0 {
                for ((v,&left),&right) in out.iter_mut().zip(upper).zip(&upper[1..]) {
                    *v=(u16::from(left)+u16::from(right)).div_ceil(2) as u8;
                }
                continue;
            }
            let lower=&src[start+self.stride..][..self.w+a];
            if a==0 {
                for ((v,&up),&down) in out.iter_mut().zip(upper).zip(lower) {
                    *v=(u16::from(up)+u16::from(down)).div_ceil(2) as u8;
                }
                continue;
            }
            for (((v,&p),&q),(&r,&s)) in out.iter_mut().zip(upper).zip(&upper[1..]).zip(lower.iter().zip(&lower[1..])) {
                *v=((u16::from(p)+u16::from(q)+u16::from(r)+u16::from(s)+2)>>2) as u8;
            }
        }
        Ok(())
    }
}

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
        p=-3;
        assert_eq!(b.component(2,&mut p,true).unwrap(),0);
        assert_eq!(p,0);
    }
}
