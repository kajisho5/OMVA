//! Intra mode trees and directional prediction, RFC 6386 §§11–12.
use super::{Bits,Plane,R,header::Header,tables::KF,residual::Residual};

pub(super) struct Intra {
    pub y: u8,
    uv: u8,
    blocks: [u8;16],
}

impl Bits<'_> {
    fn submode(&mut self, p: &[u8]) -> R<u8> {
        for (i,&prob) in p.iter().take(3).enumerate() {
            if !self.read(prob)? { return Ok(i as u8); }
        }
        if !self.read(p[3])? {
            return Ok(if self.read(p[4])? {5+u8::from(self.read(p[5])?)} else {3});
        }
        if !self.read(p[6])? { return Ok(4); }
        Ok(if self.read(p[7])? {8+u8::from(self.read(p[8])?)} else {7})
    }
}

impl Header<'_> {
    pub fn intra(&mut self, left: &mut [u8;4], above: &mut [u8;4]) -> R<Intra> {
        let b=&mut self.modes;
        let p=if self.key {[145,156,163,128]} else {self.probs.y};
        let y=if b.read(p[0])? {
            let high=usize::from(b.read(p[1])?);
            (2*high) as u8+u8::from(b.read(p[2+high])?)+u8::from(!self.key)
        } else if self.key {4} else {0};
        let mut blocks=[0;16];
        if y==4 {
            for (i,v) in blocks.iter_mut().enumerate() {
                let ctx=usize::from(above[i%4])*10+usize::from(left[i/4]);
                let probs=if self.key {&KF[ctx*9..ctx*9+9]} else {&[120,90,79,133,87,85,80,111,151]};
                *v=b.submode(probs)?;
                above[i%4]=*v;
                left[i/4]=*v;
            }
        } else {
            let m=[0,2,3,1][y as usize];
            above.fill(m);
            left.fill(m);
        }
        let uv_probs=if self.key {[142,114,183]} else {self.probs.uv};
        let mut uv=0;
        for p in uv_probs {
            if !b.read(p)? { break; }
            uv+=1;
        }
        Ok(Intra { y,uv,blocks })
    }
}

impl Plane {
    fn edge(&self, x: usize, y: usize, n: usize) -> ([i32;16],[i32;16],i32) {
        let mut top=[127;16];
        let mut left=[129;16];
        let corner=if y==0 {127} else if x==0 {129} else {i32::from(self.pixels[(y-1)*self.stride+x-1])};
        for i in 0..n {
            if y>0 { top[i]=i32::from(self.pixels[(y-1)*self.stride+x+i]); }
            if x>0 { left[i]=i32::from(self.pixels[(y+i)*self.stride+x-1]); }
        }
        if n==4 {
            // All four right-hand blocks use the same four extra samples.
            let row=if x%16==12 {y&!15} else {y};
            if row>0 {
                for (i,t) in top.iter_mut().enumerate().take(8).skip(4) {
                    *t=i32::from(self.pixels[(row-1)*self.stride+(x+i).min(self.stride-1)]);
                }
            }
        }
        (top,left,corner)
    }

    fn predict(&mut self, x: usize, y: usize, n: usize, mode: u8) {
        let (top,left,p)=self.edge(x,y,n);
        let mut sum=0;
        let mut count=0;
        if x!=0 || n==4 { sum+=left[..n].iter().sum::<i32>(); count+=n as i32; }
        if y!=0 || n==4 { sum+=top[..n].iter().sum::<i32>(); count+=n as i32; }
        let dc=if count==0 {128} else {(sum+count/2)/count};
        if mode==0 {
            for j in 0..n {
                let k=(y+j)*self.stride+x;
                self.pixels[k..k+n].fill(dc as u8);
            }
            return;
        }
        for j in 0..n {
            for i in 0..n {
                let v=if n==4 {
                    directional(mode,i as i32,j as i32,&top,&left,p,dc)
                } else {
                    match mode {0=>dc,1=>top[i],2=>left[j],_=>top[i]+left[j]-p}
                };
                self.pixels[(y+j)*self.stride+x+i]=v.clamp(0,255) as u8;
            }
        }
    }
}

// Signed edge coordinates: corner 0, positive along the top, negative down the left.
fn directional(mode: u8, x: i32, y: i32, top: &[i32;16], left: &[i32;16], p: i32, dc: i32) -> i32 {
    let edge=|k: i32| if k==0 {p} else if k>0 {top[(k-1).min(7) as usize]} else {left[(-k-1).min(3) as usize]};
    let smooth=|k| (edge(k-1)+2*edge(k)+edge(k+1)+2)>>2;
    let half=|a,b| (edge(a)+edge(b)+1)>>1;
    match mode {
        0 => dc,
        1 => edge(x+1)+edge(-y-1)-p,
        2 => smooth(x+1),
        3 => smooth(-y-1),
        4 => smooth(x+y+2),
        5 => smooth(x-y),
        6|8 => {
            let (k,sign)=if mode==6 {(2*x-y,1)} else {(2*y-x,-1)};
            if k<0 { smooth(sign*(k+1)) }
            else if k%2==0 { half(sign*(k/2),sign*(k/2+1)) }
            else { smooth(sign*(k/2+1)) }
        }
        _ => {
            let (k,sign)=if mode==7 {(2*x+y,1)} else {(2*y+x,-1)};
            if mode==7 && k>=8 { smooth(k-2) }
            else if k%2==0 { half(sign*(k/2+1),sign*(k/2+2)) }
            else { smooth(sign*(k/2+2)) }
        }
    }
}

impl Intra {
    pub fn reconstruct(&self, planes: &mut [Plane;3], col: usize, row: usize, residual: &Residual) {
        for (c,plane) in planes.iter_mut().enumerate() {
            let n=if c==0 {16} else {8};
            let start=if c==0 {0} else {12+4*c};
            let sub=c==0 && self.y==4;
            if !sub { plane.predict(n*col,n*row,n,if c==0 {self.y} else {self.uv}); }
            for i in 0..n*n/16 {
                let x=n*col+4*(i%(n/4));
                let y=n*row+4*(i/(n/4));
                if sub { plane.predict(x,y,4,self.blocks[i]); }
                if residual[start+i]!=[0;16] { plane.add(x,y,&residual[start+i]); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions() {
        let mut p=Plane::new(32,32);
        for i in 0..32 { p.pixels[15*32+i]=i as u8*4; }
        for i in 0..16 { p.pixels[(16+i)*32+15]=64+i as u8*4; }
        for (mode,want) in [(0,70),(1,68),(2,64),(3,64),(4,68),(5,62),(6,62),(7,66),(8,62),(9,66)] {
            p.predict(16,16,4,mode);
            assert_eq!(p.pixels[16*32+16],want,"mode {mode}");
        }
        p.predict(16,16,4,7);
        assert_eq!(p.pixels[18*32+19],84);
        assert_eq!(p.pixels[19*32+19],88);
        assert_eq!(p.edge(12,24,4).0[4..8],[64,68,72,76]);
        assert_eq!(p.edge(28,24,4).0[4..8],[124;4]);
    }
}
