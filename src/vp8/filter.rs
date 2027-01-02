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

// A strip contains eight independent segments. Each half holds the
// four rows or columns on one side of the edge, in increasing order.
type Half=[[u8;8];4];

fn load<const V:bool>(data:&[u8], stride:usize) -> Half {
    let mut a=[[0;8];4];
    if V {
        for i in 0..8 {
            let row=data[i*stride..].first_chunk::<4>().unwrap();
            for j in 0..4 { a[j][i]=row[j]; }
        }
    } else {
        for (i,row) in a.iter_mut().enumerate() {
            *row = *data[i*stride..].first_chunk::<8>().unwrap();
        }
    }
    a
}

fn store<const V:bool>(data:&mut [u8], stride:usize, a:Half) {
    if V {
        for i in 0..8 {
            let row=data[i*stride..].first_chunk_mut::<4>().unwrap();
            for j in 0..4 { row[j]=a[j][i]; }
        }
    } else {
        for (i,row) in a.into_iter().enumerate() {
            *data[i*stride..].first_chunk_mut::<8>().unwrap()=row;
        }
    }
}

impl Filter {
    pub fn plane(&self, plane:&mut Plane, c:usize, x:usize, y:usize) {
        if self.level==0 || (self.simple && c!=0) { return; }
        let n=if c==0 {16} else {8};
        let s=plane.stride;
        let start=n*(y*s+x);
        let limit=(2*self.level+self.interior) as i16;
        for i in (0..n).step_by(8) {
            self.strip::<true>(&mut plane.pixels,start+i*s,s,n,x!=0,limit);
        }
        for i in (0..n).step_by(8) {
            self.strip::<false>(&mut plane.pixels,start+i,s,n,y!=0,limit);
        }
    }

    // The four samples after this edge are the four before the next.
    // Carry the updated half forward. This preserves the order in
    // §15.1 while loading each half only once per pass.
    #[inline(never)]
    fn strip<const V:bool>(&self,data:&mut [u8],at:usize,stride:usize,n:usize,outer:bool,limit:i16) {
        if !outer && !self.inner { return; }
        let step=if V {4} else {4*stride};
        let mut p=if outer {at-step}else{at};
        let mut left=load::<V>(&data[p..],stride);
        let first=if outer {0}else{1};
        let last=if self.inner {n/4}else{1};
        let mut changed=false;
        for k in first..last {
            let q=p+step;
            let mut right=load::<V>(&data[q..],stride);
            let apply=(left[3]!=right[0]) | (left[2]!=right[1]);
            if apply {
                if self.simple { self.adjust::<true,false>(&mut left,&mut right,if k==0 {limit+4}else{limit}); }
                else if k==0 { self.adjust::<false,true>(&mut left,&mut right,limit+4); }
                else { self.adjust::<false,false>(&mut left,&mut right,limit); }
            }
            if apply || changed { store::<V>(&mut data[p..],stride,left); }
            left=right;
            p=q;
            changed=apply;
        }
        if changed { store::<V>(&mut data[p..],stride,left); }
    }

    // §15.2–3. Use unsigned samples for differences and for the final
    // clipped addition. Clamp the filter numerator in signed space.
    // Differences fit in nine bits, and even 27*(-128)+63 fits i16.
    #[inline(never)]
    fn adjust<const SIMPLE:bool,const WIDE:bool>(&self, left:&mut Half, right:&mut Half, edge:i16) {
        let interior=self.interior as i16;
        let hev=self.hev as i16;
        for i in 0..8 {
            let p3=i16::from(left[0][i]);
            let p2=i16::from(left[1][i]);
            let p1=i16::from(left[2][i]);
            let p0=i16::from(left[3][i]);
            let q0=i16::from(right[0][i]);
            let q1=i16::from(right[1][i]);
            let q2=i16::from(right[2][i]);
            let q3=i16::from(right[3][i]);
            let d=q0-p0;
            let f=p1-q1;
            let across=2*d.abs()+(f.abs()>>1);
            let variance=(p1-p0).abs().max((q1-q0).abs());
            let sides=variance.max((p2-p1).abs()).max((p3-p2).abs())
                .max((q2-q1).abs()).max((q3-q2).abs());
            let pass=(across<=edge) & (SIMPLE | (sides<=interior));
            let high=SIMPLE | (variance>hev);
            let sat=|x:i16| x.clamp(-128,127);
            let change=|v:i16,d:i16| v.wrapping_add(d).clamp(0,255) as u8;
            let base=sat(3*d+if high | WIDE { sat(f) } else { 0 });
            let a=if pass { base } else { 0 };
            let down=sat(a+4)>>3;
            let up=sat(a+3)>>3;
            let k=|weight:i16| (a*weight+63)>>7;
            let first=if WIDE & !high { k(27) } else { up };
            let second=if WIDE & !high { k(27) } else { down };
            left[3][i]=change(p0,first);
            right[0][i]=change(q0,-second);
            if !SIMPLE {
                let amount=if high { 0 } else if WIDE { k(18) } else { (down+1)>>1 };
                left[2][i]=change(p1,amount);
                right[1][i]=change(q1,-amount);
                if WIDE {
                    let far=if high { 0 } else { k(9) };
                    left[1][i]=change(p2,far);
                    right[2][i]=change(q2,-far);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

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

    // Scalar §15.1 traversal. Each segment is updated in place
    // before reading the next subblock or macroblock boundary.
    fn scalar(f:Filter, plane:&mut Plane, c:usize, x:usize, y:usize) {
        if f.level==0 || (f.simple && c!=0) { return; }
        let n=if c==0 {16} else {8};
        let start=n*(y*plane.stride+x);
        for (step,along,edge) in [(1,plane.stride,x),(plane.stride,1,y)] {
            for k in (0..n).step_by(4) {
                if k==0 && edge==0 { continue; }
                if k!=0 && !f.inner { break; }
                for j in 0..n {
                    f.segment(&mut plane.pixels,start+k*step+j*along,step,k==0);
                }
            }
        }
    }

    #[test]
    fn strips_match_segments() {
        let mut seed=0x7621a3u32;
        for level in 0..=63 {
            for sharp in 0..=7 {
                let interior=if sharp==0 {level} else {
                    (level>>if sharp>4 {2} else {1}).min(9-sharp)
                }.max(1);
                for simple in [false,true] {
                    for c in 0..3 {
                        let n=if c==0 {16} else {8};
                        let mut got=Plane::new(2*n,2*n);
                        let mut want=Plane::new(2*n,2*n);
                        for (i,v) in got.pixels.iter_mut().enumerate() {
                            seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            let random=(seed>>24) as i32;
                            let x=i%(2*n);
                            let y=i/(2*n);
                            let offset=match (level+sharp)%4 {
                                0 => 0,
                                1 => 248,
                                _ => 120,
                            };
                            let step=if (x/4+y/4)%2==0 {0} else {2+level/4};
                            *v=match seed&31 {
                                0 => random as u8,
                                _ => (offset+step+random%(interior/3+1)).min(255) as u8,
                            };
                        }
                        want.pixels.copy_from_slice(&got.pixels);
                        for y in 0..2 {
                            for x in 0..2 {
                                let inner=(x+y+level as usize)%3!=0;
                                let f=Filter { level,interior,hev:(x+2*y) as i32,simple,inner };
                                scalar(f,&mut want,c,x,y);
                                f.plane(&mut got,c,x,y);
                                assert_eq!(got.pixels,want.pixels,"level {level} sharp {sharp} plane {c} at {x},{y}");
                            }
                        }
                    }
                }
            }
        }
    }
}
