//! RFC 6386 §§16–18. Motion in eighths of a luma sample, row first.
use super::{Bits,Plane,R,invalid,header::Header,tables::TAPS,residual::Residual};

type Vector=[i32;2];
const ZERO: Vector=[0;2];
const MODE: [[u8;4];6]=[
    [7,1,1,143],[14,18,14,107],[135,64,57,68],
    [60,56,128,65],[159,134,128,34],[234,188,128,28],
];
const SUB: [[u8;3];5]=[[147,136,18],[106,145,1],[179,121,1],[223,1,34],[208,1,1]];

#[derive(Clone,Copy,Default)]
pub(super) struct Motion {
    pub reference: usize,
    pub mode: usize,
    vectors: [Vector;16],
}

#[derive(Default)]
struct Census {
    count: [usize;4],
    vectors: [Vector;3],
}

impl Census {
    fn add(&mut self, m: &Motion, weight: usize, invert: bool) {
        if m.reference==0 { return; }
        let mv=m.vectors[15].map(|v| if invert {-v} else {v});
        if m.mode==4 { self.count[3]+=weight; }
        // A third distinct nonzero vector can only come from above-left.
        // Its weight is one, less than either of the first two.
        for i in 0..3 {
            if self.count[i]==0 && i!=0 { self.vectors[i]=mv; }
            if self.vectors[i]==mv {
                self.count[i]+=weight;
                break;
            }
        }
    }

    fn rank(&mut self) -> Vector {
        if self.count[2]>self.count[1] {
            self.count.swap(1,2);
            self.vectors.swap(1,2);
        }
        if self.count[1]>=self.count[0] {self.vectors[1]} else {ZERO}
    }
}

impl Bits<'_> {
    fn component(&mut self, p: &[u8]) -> R<i32> {
        let mut v=0;
        if self.read(p[0])? {
            for i in (0..3).chain((4..10).rev()) { v|=i32::from(self.read(p[9+i])?)<<i; }
            if v<16 || self.read(p[12])? { v|=8; }
        } else {
            let mut node=0;
            for depth in 0..3 {
                let bit=self.read(p[2+node])?;
                v=2*v+i32::from(bit);
                node+=1+usize::from(bit)*((4>>depth)-1);
            }
        }
        Ok(if v!=0 && self.read(p[1])? {-2*v} else {2*v})
    }

    fn vector(&mut self, base: Vector, probs: &[u8;38]) -> R<Vector> {
        let v=[base[0]+self.component(probs)?,base[1]+self.component(&probs[19..])?];
        if v.iter().any(|x| !(-32768..32768).contains(x)) {
            return Err(invalid(&format!("motion {v:?} at bit {}",self.position())));
        }
        Ok(v)
    }

    fn subsets(&mut self, base: Vector, probs: &[u8;38], left: &Motion, above: &Motion) -> R<[Vector;16]> {
        let (w,h)=if !self.read(110)? {(1,1)} else if !self.read(111)? {(2,2)}
            else if self.read(150)? {(2,4)} else {(4,2)};
        let mut mv=[ZERO;16];
        for y in (0..4).step_by(h) {
            for x in (0..4).step_by(w) {
                let i=y*4+x;
                let l=if x==0 {left.vectors[i+3]} else {mv[i-1]};
                let a=if y==0 {above.vectors[i+12]} else {mv[i-4]};
                let ctx=sub_context(l,a);
                let [p,q,r]=SUB[ctx];
                let v=if !self.read(p)? {l} else if !self.read(q)? {a}
                    else if !self.read(r)? {ZERO} else {self.vector(base,probs)?};
                for j in 0..h { mv[i+4*j..i+4*j+w].fill(v); }
            }
        }
        Ok(mv)
    }
}

impl Header<'_> {
    pub fn inter(&mut self, neighbors: [&Motion;3], pos: [usize;2], size: [usize;2]) -> R<Motion> {
        let b=&mut self.modes;
        let reference=if b.read(self.reference[1])? {2+usize::from(b.read(self.reference[2])?)} else {1};
        let mut c=Census::default();
        for (m,w) in neighbors.into_iter().zip([2,2,1]) {
            c.add(m,w,self.bias[m.reference]!=self.bias[reference]);
        }
        let limit=|v: Vector| std::array::from_fn(|i| {
            v[i].clamp(-128*(pos[i] as i32+1),128*(size[i]-pos[i]) as i32)
        });
        let best=limit(c.rank());
        let mut mode=0;
        while mode<4 && b.read(MODE[c.count[mode]][mode])? { mode+=1; }
        let vectors=match mode {
            0..=2 => [limit(c.vectors[mode]);16],
            3 => [b.vector(best,&self.probs.mv)?;16],
            _ => b.subsets(best,&self.probs.mv,neighbors[1],neighbors[0])?,
        };
        Ok(Motion { reference,mode,vectors })
    }
}

impl Motion {
    fn chroma(&self, i: usize, version: u8) -> Vector {
        let k=(i/2)*8+(i%2)*2;
        std::array::from_fn(|d| {
            let sum: i32=[k,k+1,k+4,k+5].iter().map(|&j| self.vectors[j][d]).sum();
            let v=(sum+4*sum.signum())/8;
            if version==3 { v & !7 } else {v}
        })
    }

    pub fn reconstruct(&self, dst: &mut [Plane;3], src: &[Plane;3], col: usize, row: usize,
                       version: u8, residual: Option<&Residual>) {
        // Subblocks sharing one vector have identical sampling phases.
        // Predict their union to share both the taps and the halo rows.
        let first=self.vectors[0];
        if self.mode!=4 || self.vectors==[first;16] {
            dst[0].sample::<16>(&src[0],16*col,16*row,first,version);
            let uv=self.chroma(0,version);
            for c in 1..3 { dst[c].sample::<8>(&src[c],8*col,8*row,uv,version); }
        } else {
            for (i,&mv) in self.vectors.iter().enumerate() {
                dst[0].sample::<4>(&src[0],16*col+4*(i%4),16*row+4*(i/4),mv,version);
            }
            for i in 0..4 {
                let mv=self.chroma(i,version);
                for c in 1..3 {
                    dst[c].sample::<4>(&src[c],8*col+4*(i%2),8*row+4*(i/2),mv,version);
                }
            }
        }
        if let Some(blocks)=residual {
            for (c,plane) in dst.iter_mut().enumerate() {
                let n=if c==0 {4} else {2};
                let start=if c==0 {0} else {12+4*c};
                for (i,v) in blocks[start..start+n*n].iter().enumerate() {
                    if v!=&[0;16] { plane.add(4*(col*n+i%n),4*(row*n+i/n),v); }
                }
            }
        }
    }
}

fn taps(frac: i32, version: u8) -> [i32;6] {
    if version!=0 { return [0,0,128-16*frac,16*frac,0,0]; }
    std::array::from_fn(|i| TAPS[6*frac as usize+i])
}

/// Filter W adjacent samples. Each of the six slices is one shift of
/// a row in the first pass and a different row in the second pass.
#[inline]
fn convolve<const W: usize>(out: &mut [u8], src: &[u8], step: usize, f: [i32;6]) {
    let out=&mut out[..W];
    let row=|k: usize| &src[k*step..][..W];
    let rows=[row(0),row(1),row(2),row(3),row(4),row(5)];
    for i in 0..W {
        // The positive taps sum to at most 160 and the negative to
        // at least -32. Subtract 128*128 so even the final biased
        // sum fits i16. Modular partial sums let rows vectorize.
        let mut sum=64i16-128*128;
        for k in 0..6 {
            sum=sum.wrapping_add(i16::from(rows[k][i]).wrapping_mul(f[k] as i16));
        }
        out[i]=((sum>>7)+128).clamp(0,255) as u8;
    }
}

impl Plane {
    // Keep the three specializations out of the macroblock loop.
    #[inline(never)]
    fn sample<const W: usize>(&mut self, src: &Plane, x: usize, y: usize, [dy,dx]: Vector, version: u8) {
        let (sx,sy)=(x as i32+(dx>>3),y as i32+(dy>>3));
        let (fx,fy)=(dx&7,dy&7);
        let width=src.stride;
        let height=src.pixels.len()/width;
        let at=y*self.stride+x;
        let inside=sx>=0 && sx as usize+W<=width;
        if fx==0 && fy==0 && inside && sy>=0 && sy as usize+W<=height {
            let base=sy as usize*width+sx as usize;
            for j in 0..W {
                self.pixels[at+j*self.stride..][..W].copy_from_slice(&src.pixels[base+j*width..][..W]);
            }
            return;
        }
        let a=taps(fx,version);
        let b=taps(fy,version);
        // No intermediate plane for one-axis filtering (§18.3).
        if fy==0 {
            for j in 0..W {
                let out=&mut self.pixels[at+j*self.stride..][..W];
                src.horizontal::<W>(out,sx,sy+j as i32,fx,a);
            }
        } else if fx==0 && inside && sy>=2 && sy as usize+W+3<=height {
            let base=(sy as usize-2)*width+sx as usize;
            for j in 0..W {
                convolve::<W>(&mut self.pixels[at+j*self.stride..],&src.pixels[base+j*width..],width,b);
            }
        } else {
            let mut tmp=[0;16*21];
            for j in 0..W+5 {
                src.horizontal::<W>(&mut tmp[j*W..][..W],sx,sy+j as i32-2,fx,a);
            }
            for j in 0..W {
                convolve::<W>(&mut self.pixels[at+j*self.stride..],&tmp[j*W..],W,b);
            }
        }
    }

    #[inline]
    fn horizontal<const W: usize>(&self, out: &mut [u8], x: i32, y: i32, fx: i32, f: [i32;6]) {
        let height=self.pixels.len()/self.stride;
        let row=y.clamp(0,height as i32-1) as usize;
        let data=&self.pixels[row*self.stride..][..self.stride];
        let start=if fx==0 {x} else {x-2};
        let need=if fx==0 {W} else {W+5};
        let mut edge=[0;21];
        let src=if start>=0 && start as usize+need<=self.stride {
            &data[start as usize..]
        } else {
            for (j,v) in edge[..need].iter_mut().enumerate() {
                *v=data[(start+j as i32).clamp(0,self.stride as i32-1) as usize];
            }
            &edge[..need]
        };
        if fx==0 { out.copy_from_slice(&src[..W]); }
        else { convolve::<W>(out,src,1,f); }
    }
}

fn sub_context(left: Vector, above: Vector) -> usize {
    if left==above {3+usize::from(left==ZERO)}
    else if left==ZERO {1}
    else if above==ZERO {2}
    else {0}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_vectors() {
        // §7.2 lower interval endpoints, alternating signs, row probabilities.
        let bytes=[[0,0],[66,192],[80,0],[128,0],[141,0],[150,160],[157,160],[160,88]];
        for ([a,b],v) in bytes.into_iter().zip([0,-2,4,-6,8,-10,12,-14]) {
            let data=[a,b,0];
            let mut reader=Bits::new(&data).unwrap();
            assert_eq!(reader.component(&crate::vp8::tables::MV).unwrap(),v);
        }
    }

    #[test]
    fn neighbors() {
        let a=[0,8];
        let b=[4,2];
        for (i,(l,t)) in [(a,b),(ZERO,a),(b,ZERO),(b,b),(ZERO,ZERO)].into_iter().enumerate() {
            assert_eq!(sub_context(l,t),i);
        }
        let mut c=Census::default();
        let mut m=Motion { reference:1,mode:4,vectors:[a;16] };
        c.add(&m,2,true);
        m.vectors[15]=b;
        c.add(&m,2,false);
        c.add(&m,1,false);
        assert_eq!(c.rank(),b);
        assert_eq!(c.count,[0,3,2,5]);
        assert_eq!(c.vectors[2],[0,-8]);
    }

    #[test]
    fn sampling() {
        let mut m=Motion::default();
        m.vectors[5]=[-4,12];
        assert_eq!(m.chroma(0,0),[-1,2]);
        assert_eq!(m.chroma(0,3),[-8,0]);
        let mut dst=Plane::new(4,4);
        let mut src=Plane::new(4,4);
        for (i,v) in src.pixels.iter_mut().enumerate() { *v=i as u8*8; }
        dst.sample::<4>(&src,0,0,[4,2],1);
        assert_eq!(dst.pixels[..4],[18,26,34,40]);
        dst.sample::<4>(&src,0,0,[-120,120],0);
        assert_eq!(dst.pixels,[24;16]);
    }

    fn check_block<const W: usize>() {
        let mut src=Plane::new(32,32);
        for (i,v) in src.pixels.iter_mut().enumerate() {
            *v=match i%5 { 0=>0, 1=>255, _=>(i*73+i/31*29) as u8 };
        }
        let mut dst=Plane::new(32,32);
        for version in 0..=1 {
            for (x,y) in [(-4,-1),(6,7),(21,25)] {
                for phase in 0..64 {
                    let (fx,fy)=(phase%8,phase/8);
                    dst.sample::<W>(&src,4,4,[(y-4)*8+fy,(x-4)*8+fx],version);
                    let clip=|v: i32| ((v+64)>>7).clamp(0,255);
                    let (a,b)=(taps(fx,version),taps(fy,version));
                    for j in 0..W {
                        for i in 0..W {
                            let mut sum=0;
                            for (r,&v) in b.iter().enumerate() {
                                let sy=(y+(j+r) as i32-2).clamp(0,31) as usize;
                                let mut line=0;
                                for (c,&u) in a.iter().enumerate() {
                                    let sx=(x+(i+c) as i32-2).clamp(0,31) as usize;
                                    line+=u*i32::from(src.pixels[32*sy+sx]);
                                }
                                sum+=v*clip(line);
                            }
                            assert_eq!(dst.pixels[(j+4)*32+i+4],clip(sum) as u8,
                                "width {W}, phase {phase}, version {version}, position {x},{y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn predictions_match_two_clipped_passes() {
        for f in TAPS.chunks_exact(6) {
            assert!(f.iter().filter(|&&v| v<0).sum::<i32>()>=-32);
            assert!(f.iter().filter(|&&v| v>0).sum::<i32>()<=160);
        }
        check_block::<4>();
        check_block::<8>();
        check_block::<16>();
    }
}
