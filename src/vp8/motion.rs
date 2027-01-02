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
            return Err(invalid(&format!("motion {v:?} at bit {}",self.pos)));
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
                       version: u8, residual: &Residual) {
        for c in 0..3 {
            let n=if c==0 {4} else {2};
            let start=if c==0 {0} else {12+4*c};
            if self.mode!=4 {
                let [dy,dx]=if c==0 {self.vectors[0]} else {self.chroma(0,version)};
                let width=n*4;
                let (x,y)=(col*width,row*width);
                let (sx,sy)=(x as i32+(dx>>3),y as i32+(dy>>3));
                let stride=src[c].stride;
                if (dx|dy)&7==0 && sx>=0 && sy>=0 && sx as usize+width<=stride &&
                    sy as usize+width<=src[c].pixels.len()/stride {
                    for j in 0..width {
                        let a=(sy as usize+j)*stride+sx as usize;
                        let b=(y+j)*stride+x;
                        dst[c].pixels[b..b+width].copy_from_slice(&src[c].pixels[a..a+width]);
                    }
                    for (i,v) in residual[start..start+n*n].iter().enumerate() {
                        if v!=&[0;16] { dst[c].add(x+i%n*4,y+i/n*4,v); }
                    }
                    continue;
                }
            }
            for i in 0..n*n {
                let x=4*(col*n+i%n);
                let y=4*(row*n+i/n);
                let mv=if c==0 {self.vectors[i]} else {self.chroma(i,version)};
                dst[c].sample(&src[c],x,y,mv,version);
                if residual[start+i]!=[0;16] { dst[c].add(x,y,&residual[start+i]); }
            }
        }
    }
}

fn taps(frac: i32, version: u8) -> [i32;6] {
    if version!=0 { return [0,0,128-16*frac,16*frac,0,0]; }
    std::array::from_fn(|i| TAPS[6*frac as usize+i])
}

impl Plane {
    fn sample(&mut self, src: &Plane, x: usize, y: usize, [dy,dx]: Vector, version: u8) {
        let (sx,sy)=(x as i32+(dx>>3),y as i32+(dy>>3));
        let w=src.stride as i32;
        let h=(src.pixels.len()/src.stride) as i32;
        if (dx|dy)&7==0 && sx>=0 && sy>=0 && sx+4<=w && sy+4<=h {
            for j in 0..4 {
                let from=(sy as usize+j)*src.stride+sx as usize;
                let to=(y+j)*self.stride+x;
                self.pixels[to..to+4].copy_from_slice(&src.pixels[from..from+4]);
            }
            return;
        }
        let a=taps(dx&7,version);
        let b=taps(dy&7,version);
        let mut tmp=[[0;4];9];
        for (j,row) in tmp.iter_mut().enumerate() {
            let start=(sy+j as i32-2).clamp(0,h-1) as usize*src.stride;
            for (i,v) in row.iter_mut().enumerate() {
                let mut sum=64;
                for (k,&weight) in a.iter().enumerate() {
                    let col=(sx+(i+k) as i32-2).clamp(0,w-1) as usize;
                    sum+=weight*i32::from(src.pixels[start+col]);
                }
                *v=(sum>>7).clamp(0,255);
            }
        }
        for j in 0..4 {
            for i in 0..4 {
                let mut sum=64;
                for k in 0..6 { sum+=tmp[j+k][i]*b[k]; }
                self.pixels[(y+j)*self.stride+x+i]=(sum>>7).clamp(0,255) as u8;
            }
        }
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
        dst.sample(&src,0,0,[4,2],1);
        assert_eq!(dst.pixels[..4],[18,26,34,40]);
        dst.sample(&src,0,0,[-120,120],0);
        assert_eq!(dst.pixels,[24;16]);
    }
}
