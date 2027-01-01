//! Full-size intra blocks, transform bypass and implicit residual DPCM.
//! The reference is constant along each prediction line, so after the
//! first sample the transmitted difference is between adjacent samples.
use super::{Cabac,Format,residual::Contexts};

struct Block {
    data: Vec<i32>, size: usize,
}

impl Block {
    fn nonzero(&self) -> bool { self.data.iter().any(|&a| a != 0) }
}

impl Format {
    fn differences(self, planes: &[&[u16]], x: u32, y: u32, vertical: bool) -> Vec<Block> {
        let mut blocks = Vec::new();
        for (k,&plane) in planes.iter().enumerate() {
            let (sx,sy) = self.sub(k);
            let (w,h) = (self.width/sx,self.height/sy);
            let sample = |i:u32,j:u32| plane[(j.min(h-1)*w+i.min(w-1)) as usize] as i32;
            let size = 32/sx;
            for part in 0..sx/sy {
                let left = x/sx;
                let top = y/sy+part*size;
                let edge = if top > 0 { sample(left,top-1) }
                    else if left > 0 { sample(left-1,top) } else { 1<<(self.depth-1) };
                let mut data = Vec::with_capacity((size*size) as usize);
                for j in top..top+size {
                    for i in left..left+size {
                        let pred = if vertical {
                            if j == 0 { edge } else { sample(i,j-1) }
                        } else if i == 0 { edge } else { sample(i-1,j) };
                        data.push(sample(i,j)-pred);
                    }
                }
                blocks.push(Block { data,size:size as usize });
            }
        }
        blocks
    }

    fn direction(self, plane: &[u16], x: u32, y: u32) -> bool {
        let (mut h,mut v) = (0,0);
        for j in y+1..(y+32).min(self.height) {
            for i in x+1..(x+32).min(self.width) {
                let at = (j*self.width+i) as usize;
                h += plane[at].abs_diff(plane[at-1]) as u32;
                v += plane[at].abs_diff(plane[at-self.width as usize]) as u32;
            }
        }
        v < h
    }

    pub(super) fn unchanged(self, planes: &[&[u16]], reference: &[Vec<u16>], x: u32, y: u32) -> bool {
        for (k,(&plane,prev)) in planes.iter().zip(reference).enumerate() {
            let (sx,sy) = self.sub(k);
            let w = self.width/sx;
            let n = ((self.width-x).min(32)/sx) as usize;
            for j in y/sy..(y+32).min(self.height)/sy {
                let i = (j*w+x/sx) as usize;
                if plane[i..i+n] != prev[i..i+n] { return false; }
            }
        }
        true
    }

    pub(super) fn unit(self, c: &mut Cabac, ctx: &mut Contexts, planes: &[&[u16]], reference: &[Vec<u16>],
        (x,y): (u32,u32), left: u8, neighbours: usize) -> (u8,bool) {
        c.decision(&mut ctx.bypass,true);
        let inter = !reference.is_empty();
        if inter {
            // Every inter block uses the same reference at zero displacement.
            // All spatial merge candidates and the padding candidate coincide.
            let skip = self.unchanged(planes,reference,x,y);
            c.decision(&mut ctx.skip[neighbours],skip);
            if skip { return (1,true); }
            c.decision(&mut ctx.pred,true);
        }
        c.decision(&mut ctx.part,true);
        let vertical = self.direction(planes[0],x,y);
        let mode = if vertical { 26 } else { 10 };
        let blocks = self.differences(planes,x,y,vertical);
        if blocks.iter().all(|b| b.data.iter().all(|v| (-32768..32768).contains(v))) {
            let start = c.length();
            let mark = c.mark();
            let previous = ctx.clone();
            c.terminate(false);
            // Above is in another CTU, hence its mode is inferred as DC.
            let mpm = if left == 1 { [0,1,26] } else { [left,1,0] };
            let index = mpm.iter().position(|&m| m == mode);
            c.decision(&mut ctx.mode,index.is_some());
            if let Some(i) = index {
                c.bypass(i != 0);
                if i != 0 { c.bypass(i == 2); }
            } else {
                let rem = mode as u32-mpm.iter().filter(|&&m| m < mode).count() as u32;
                c.fixed(5,rem);
            }
            if self.chroma_format != 0 { c.decision(&mut ctx.chroma,false); }
            for b in &blocks[1..] { c.decision(&mut ctx.cbf[1],b.nonzero()); }
            c.decision(&mut ctx.cbf[0],blocks[0].nonzero());
            for (i,b) in blocks.iter().enumerate() {
                if b.nonzero() { ctx.block(c,&b.data,b.size,i > 0); }
            }
            let bits = blocks.iter().map(|b| b.data.len()).sum::<usize>()*self.depth as usize;
            if c.length() <= start+bits { return (mode,false); }
            *ctx = previous;
            c.rewind(mark);
        }
        c.terminate(true);
        self.pcm(&mut c.stream,planes,x,y);
        (1,false)
    }
}

#[test]
fn differences_across_ctus_and_padding() {
    let f = Format { width:34,height:33,depth:8,chroma_format:0 };
    let p: Vec<_> = (0..33).flat_map(|j| (0..34).map(move |i| 10+i+3*j)).collect();
    let first = f.differences(&[&p],0,0,false);
    assert_eq!(&first[0].data[..3],&[-118,1,1]);
    let h = f.differences(&[&p],32,0,false);
    assert_eq!(&h[0].data[..4],&[1,1,0,0]);
    let v = f.differences(&[&p],0,32,true);
    assert_eq!((v[0].data[0],v[0].data[32]),(3,0));
    assert!(!f.direction(&p,0,0));
}

#[test]
fn chroma_422_has_two_transform_blocks() {
    let f = Format { width:32,height:32,depth:10,chroma_format:2 };
    let blocks = f.differences(&[&[512;1024],&[513;512],&[511;512]],0,0,true);
    assert_eq!(blocks.len(),5);
    assert_eq!(blocks.iter().map(|b| b.data[0]).collect::<Vec<_>>(),[0,1,0,-1,0]);
}

#[test]
fn midpoint_is_coded_without_pcm() {
    let f = Format { width:32,height:32,depth:8,chroma_format:0 };
    assert!(f.encode(&[&[128;1024]]).unwrap().len() < 100);
}
