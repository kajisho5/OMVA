//! In-loop filtering (§15). Always read unfiltered pixels for intra prediction.
use super::{Plane,header::{Config,Header}};

#[derive(Clone,Copy)]
pub(super) struct Filter {
    level: i32,
    interior: i32,
    hev: i32,
    simple: bool,
    inner: bool,
}

impl Header<'_> {
    pub fn filter(&self, cfg: &Config, segment: usize, reference: usize,
                  mode: Option<usize>, inner: bool) -> Filter {
        let mut level=self.parameter(cfg,segment,1).clamp(0,63);
        if self.adjust {
            level+=cfg.adjust[reference]+mode.map_or(0,|m| cfg.adjust[4+m]);
        }
        level=if self.level==0 {0} else {level.clamp(0,63)};
        let interior=if self.sharp==0 {level} else {
            (level>>if self.sharp>4 {2} else {1}).min(9-self.sharp)
        }.max(1);
        let hev=match level {
            40.. => if self.key {2} else {3},
            20.. if !self.key => 2,
            15.. => 1,
            _ => 0,
        };
        Filter { level,interior,hev,simple:self.simple,inner }
    }
}

impl Filter {
    fn segment(&self, data: &mut [u8], i: usize, step: usize, outer: bool) {
        let p=|n: usize| i-(n+1)*step;
        let q=|n: usize| i+n*step;
        let diff=|a,b| i32::from(data[a])-i32::from(data[b]);
        let delta=diff(q(0),p(0));
        let across=diff(p(1),q(1));
        if delta==0 && across==0 { return; }
        let limit=2*self.level+self.interior+if outer {4} else {0};
        if 2*delta.abs()+across.abs()/2>limit { return; }
        let mut high=self.simple;
        if !self.simple {
            for n in 0..3 {
                let d=diff(p(n),p(n+1)).abs().max(diff(q(n),q(n+1)).abs());
                if d>self.interior { return; }
                if n==0 && d>self.hev { high=true; }
            }
        }
        let sat=|v:i32| v.clamp(-128,127);
        let a=sat(3*delta+if high || outer {sat(across)} else {0});
        let mut add=|k:usize,v:i32| data[k]=(i32::from(data[k])+v).clamp(0,255) as u8;
        if outer && !high {
            for (j,k) in [27,18,9].into_iter().enumerate() {
                let change=(a*k+63)>>7;
                add(p(j),change);
                add(q(j),-change);
            }
        } else {
            let b=sat(a+4)>>3;
            add(p(0),sat(a+3)>>3);
            add(q(0),-b);
            if !high {
                let half=(b+1)>>1;
                add(p(1),half);
                add(q(1),-half);
            }
        }
    }

    pub fn apply(&self, planes: &mut [Plane;3], x: usize, y: usize) {
        if self.level==0 { return; }
        for (c,plane) in planes.iter_mut().enumerate() {
            if self.simple && c!=0 { break; }
            let n=if c==0 {16} else {8};
            let start=n*(y*plane.stride+x);
            for (step,along,edge) in [(1,plane.stride,x),(plane.stride,1,y)] {
                for k in (0..n).step_by(4) {
                    if k==0 && edge==0 { continue; }
                    if k!=0 && !self.inner { break; }
                    for j in 0..n {
                        self.segment(&mut plane.pixels,start+k*step+j*along,step,k==0);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge() {
        let mut f=Filter { level:20,interior:20,hev:1,simple:false,inner:true };
        let base=[100,100,100,100,112,112,112,112];
        let mut pixels=base;
        f.segment(&mut pixels,4,1,true);
        assert_eq!(pixels,[100,102,103,105,107,109,110,112]);
        f.simple=true;
        pixels=base;
        f.segment(&mut pixels,4,1,true);
        assert_eq!(pixels,[100,100,100,103,109,112,112,112]);
        pixels=base;
        f.level=1;
        f.segment(&mut pixels,4,1,true);
        assert_eq!(pixels,base);
    }
}
