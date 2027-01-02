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
    #[inline]
    fn edge<const N: usize>(&self, x: usize, y: usize) -> ([u8;16],[u8;16],u8) {
        let mut top=[127;16];
        let mut left=[129;16];
        let corner=if y==0 {127} else if x==0 {129} else {self.pixels[(y-1)*self.stride+x-1]};
        if y>0 {
            let offset=(y-1)*self.stride+x;
            top[..N].copy_from_slice(&self.pixels[offset..offset+N]);
        }
        if x>0 {
            let offset=y*self.stride+x-1;
            for i in 0..N { left[i]=self.pixels[offset+i*self.stride]; }
        }
        if N==4 {
            // The extra samples for the right column all belong to
            // the row above the entire macroblock (§12.3).
            let row=if x%16==12 {y&!15} else {y};
            if row>0 {
                let offset=(row-1)*self.stride+x+4;
                if x+4==self.stride { top[4..8].fill(self.pixels[offset-1]); }
                else { top[4..8].copy_from_slice(&self.pixels[offset..offset+4]); }
            }
        }
        (top,left,corner)
    }

    fn predict<const N: usize>(&mut self, x: usize, y: usize, mode: u8) {
        let (top,left,p)=self.edge::<N>(x,y);
        let at=y*self.stride+x;
        if mode==0 {
            let total=|edge: &[u8;16]| edge[..N].iter().map(|&v| u32::from(v)).sum::<u32>();
            let (a,b)=(x!=0 || N==4,y!=0 || N==4);
            let dc=match (a,b) {
                (true,true)=>(total(&left)+total(&top)+N as u32)/(2*N as u32),
                (true,false)=>(total(&left)+(N/2) as u32)/N as u32,
                (false,true)=>(total(&top)+(N/2) as u32)/N as u32,
                _=>128,
            };
            for j in 0..N { self.pixels[at+j*self.stride..][..N].fill(dc as u8); }
        } else if N==4 && mode!=1 {
            let rows=directional(mode,&top,&left,p);
            for (j,v) in rows.iter().enumerate() {
                self.pixels[at+j*self.stride..][..4].copy_from_slice(v);
            }
        } else if N>4 && mode==1 {
            for j in 0..N { self.pixels[at+j*self.stride..][..N].copy_from_slice(&top[..N]); }
        } else if mode==2 {
            for j in 0..N { self.pixels[at+j*self.stride..][..N].fill(left[j]); }
        } else {
            // TrueMotion spans -255..510 before clipping.
            for j in 0..N {
                let delta=i16::from(left[j])-i16::from(p);
                let row=&mut self.pixels[at+j*self.stride..][..N];
                for i in 0..N { row[i]=(i16::from(top[i])+delta).clamp(0,255) as u8; }
            }
        }
    }
}

/// A direction reuses the same averages along each of its diagonals.
/// In raster order the top edge is a..h and the left edge l..o.
/// The corner p lies between l and a (§12.3).
fn directional(mode: u8, top: &[u8;16], left: &[u8;16], p: u8) -> [[u8;4];4] {
    let [a,b,c,d,e,f,g,h,..]=*top;
    let [l,m,n,o,..]=*left;
    let avg=|a,b| ((u16::from(a)+u16::from(b)+1)>>1) as u8;
    let smooth=|a,b,c| ((u16::from(a)+2*u16::from(b)+u16::from(c)+2)>>2) as u8;
    match mode {
        2=>[[smooth(p,a,b),smooth(a,b,c),smooth(b,c,d),smooth(c,d,e)];4],
        3=>[[smooth(p,l,m);4],[smooth(l,m,n);4],[smooth(m,n,o);4],[smooth(n,o,o);4]],
        4=>{
            let (u,v,w)=(smooth(a,b,c),smooth(b,c,d),smooth(c,d,e));
            let (x,y,z,t)=(smooth(d,e,f),smooth(e,f,g),smooth(f,g,h),smooth(g,h,h));
            [[u,v,w,x],[v,w,x,y],[w,x,y,z],[x,y,z,t]]
        }
        5=>{
            let (u,v,w)=(smooth(o,n,m),smooth(n,m,l),smooth(m,l,p));
            let (x,y,z,t)=(smooth(l,p,a),smooth(p,a,b),smooth(a,b,c),smooth(b,c,d));
            [[x,y,z,t],[w,x,y,z],[v,w,x,y],[u,v,w,x]]
        }
        _=>{
            // Modes 8 and 9 exchange the two edges and transpose
            // the result. Mode 7 has two exceptional far-right samples.
            let [a,b,c,d,e,f,l,m,n]=if mode>=8 {
                [l,m,n,o,o,o,a,b,c]
            } else {
                [a,b,c,d,e,f,l,m,n]
            };
            let rows=if mode==6 || mode==8 {
                let (u,v,w,q)=(avg(p,a),avg(a,b),avg(b,c),avg(c,d));
                let (x,y,z,t)=(smooth(l,p,a),smooth(p,a,b),smooth(a,b,c),smooth(b,c,d));
                [[u,v,w,q],[x,y,z,t],[smooth(m,l,p),u,v,w],
                    [smooth(n,m,l),x,y,z]]
            } else {
                let (u,v,w,q)=(avg(a,b),avg(b,c),avg(c,d),avg(d,e));
                let (x,y,z,t)=(smooth(a,b,c),smooth(b,c,d),smooth(c,d,e),smooth(d,e,f));
                let tail=if mode==7 {[smooth(e,f,g),smooth(f,g,h)]} else {[d,d]};
                [[u,v,w,q],[x,y,z,t],[v,w,q,tail[0]],[y,z,t,tail[1]]]
            };
            if mode<8 { rows } else { std::array::from_fn(|j| std::array::from_fn(|i| rows[i][j])) }
        }
    }
}

impl Intra {
    pub fn reconstruct(&self, planes: &mut [Plane;3], col: usize, row: usize, residual: Option<&Residual>) {
        for (c,plane) in planes.iter_mut().enumerate() {
            let n=if c==0 {16} else {8};
            let start=if c==0 {0} else {12+4*c};
            let sub=c==0 && self.y==4;
            if !sub {
                if c==0 { plane.predict::<16>(n*col,n*row,self.y); }
                else { plane.predict::<8>(n*col,n*row,self.uv); }
                if residual.is_none() { continue; }
            }
            // Each subblock can predict from earlier reconstructed
            // neighbours, so add its residual before predicting the next.
            for i in 0..n*n/16 {
                let x=n*col+4*(i%(n/4));
                let y=n*row+4*(i/(n/4));
                if sub { plane.predict::<4>(x,y,self.blocks[i]); }
                if let Some(r)=residual {
                    if r[start+i]!=[0;16] { plane.add(x,y,&r[start+i]); }
                }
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
            p.predict::<4>(16,16,mode);
            assert_eq!(p.pixels[16*32+16],want,"mode {mode}");
        }
        p.predict::<4>(16,16,7);
        assert_eq!(p.pixels[18*32+19],84);
        assert_eq!(p.pixels[19*32+19],88);
        assert_eq!(p.edge::<4>(12,24).0[4..8],[64,68,72,76]);
        assert_eq!(p.edge::<4>(28,24).0[4..8],[124;4]);
    }

    // Signed edge coordinates: corner 0, positive along the top, negative down the left.
    fn reference(mode: u8, x: i32, y: i32, top: &[i32;16], left: &[i32;16], p: i32, dc: i32) -> i32 {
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


    #[test]
    fn reused_averages_match_each_subblock_position() {
        for i in 0..32 {
            let value=|j: usize| ((j*37+i*73+j*j*11+i*i+j*i*57)%256) as u8;
            let top=std::array::from_fn(value);
            let left=std::array::from_fn(|j| value(j+16));
            let p=value(32);
            for mode in 2..=9 {
                let block=directional(mode,&top,&left,p);
                for y in 0..4 {
                    for x in 0..4 {
                        let expected=reference(mode,x as i32,y as i32,&top.map(i32::from),
                            &left.map(i32::from),i32::from(p),0);
                        assert_eq!(i32::from(block[y][x]),expected,"mode {mode} at {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn first_macroblock_edges() {
        for (mode,value) in [(0,128),(1,127),(2,129),(3,129)] {
            let mut plane=Plane::new(16,16);
            plane.predict::<16>(0,0,mode);
            assert!(plane.pixels.iter().all(|&v| v==value));
        }
        let mut plane=Plane::new(16,16);
        for i in 0..8 {
            plane.pixels[7*16+8+i]=245;
            plane.pixels[(8+i)*16+7]=200;
        }
        plane.predict::<8>(8,8,3);
        for row in plane.pixels.chunks(16).skip(8) { assert_eq!(row[8..],[255;8]); }
    }
}
