//! Intra block copy (§8.6). Keep a virtual buffer per tile row, since
//! addressing wraps within that buffer, not within the picture.
use super::*;
use tree::{Node,Tree};
use unit::Prediction;

pub(super) struct Buffer {
    width: usize, height: usize, sub: (usize,usize),
    planes: Vec<Vec<i32>>, history: Vec<[i16;2]>,
}

impl Buffer {
    pub fn new(s: &Sequence) -> Self {
        let height = 1<<s.ctu;
        let width = 32768/height;
        let (sx,sy) = sequence::subsampling(s.format);
        let sub = (sx as usize,sy as usize);
        let mut planes = Vec::new();
        if s.tools.ibc > 0 {
            planes.push(vec![-1;width*height]);
            if s.format > 0 { planes.resize(3,vec![-1;width*height/sub.0/sub.1]); }
        }
        Self { width,height,sub,planes,history:Vec::new() }
    }

    pub fn reset(&mut self) {
        self.history.clear();
        if let Some(y) = self.planes.first_mut() { y.fill(-1); }
    }

    pub fn invalidate(&mut self, r: Rect) {
        let n = self.height.min(64);
        if self.planes.is_empty() || !r.x.is_multiple_of(n) || !r.y.is_multiple_of(n) { return; }
        for y in r.y..r.y+n.max(r.h) {
            let row = (y%self.height)*self.width;
            for x in r.x..r.x+n.max(r.w) {
                self.planes[0][row+(x+self.width/2)%self.width] = -1;
            }
        }
    }

    pub fn save(&mut self, r: Rect, stride: usize, planes: &[Vec<u16>], luma: bool, chroma: bool) {
        for (k,buf) in self.planes.iter_mut().enumerate() {
            if if k == 0 { !luma } else { !chroma } { continue; }
            let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
            let a = r.plane((sx,sy));
            let width = self.width/sx;
            for y in a.y..a.y+a.h {
                let row = (y%(self.height/sy))*width;
                for x in a.x..a.x+a.w { buf[row+x%width] = planes[k][y*(stride/sx)+x] as i32; }
            }
        }
    }
}

pub(super) fn rounded(v: i32, shift: u32) -> i32 {
    let offset = ((1i32<<shift)/2-1).max(0);
    v.signum()*(((v.abs()+offset)>>shift)<<shift)
}

impl Coding<'_,'_> {
    pub(super) fn difference(&mut self) -> R<[i32;2]> {
        let mut d = [self.c.bin(110,0)? as i32,self.c.bin(110,0)? as i32];
        for v in &mut d { if *v != 0 { *v += self.c.bin(111,0)? as i32; } }
        for v in &mut d {
            if *v == 0 { continue; }
            if *v == 2 {
                let n = self.c.unary(16)?;
                *v = (1<<(n+1))+self.c.bits(if n == 16 { 16 } else { n+1 })? as i32;
            }
            if self.c.bypass()? { *v = -*v; }
            check((-131072..131072).contains(v),"invalid VVC motion vector difference")?;
        }
        Ok(d)
    }

    pub(super) fn merge_index(&mut self, count: u32) -> R<usize> {
        if count <= 1 || !self.c.bin(109,0)? { return Ok(0); }
        Ok(1+self.c.unary(count-2)? as usize)
    }

    fn vector(&mut self, r: Rect, merge: bool) -> R<[i16;2]> {
        let max = self.s.tools.ibc;
        let mut d = [0;2];
        let mut shift = 0;
        let index = if merge { self.merge_index(max)? } else {
            d = self.difference()?;
            let i = (max > 1 && self.c.bin(88,0)?) as usize;
            if self.s.tools.amvr && d != [0;2] && self.c.bin(90,1)? { shift = 2; }
            i
        };
        let large = r.w*r.h > 16;
        let mut list = Vec::with_capacity(7);
        if large {
            let a = self.neighbour(0,r.x.wrapping_sub(1),r.y+r.h-1);
            let b = self.neighbour(0,r.x+r.w-1,r.y.wrapping_sub(1));
            for c in [a,b].into_iter().flatten() {
                if c.ibc && !list.contains(&c.bv) { list.push(c.bv); }
            }
        }
        let hist = &mut self.ibc.history;
        for (i,&v) in hist.iter().rev().enumerate() {
            if i != 0 || !list.contains(&v) { list.push(v); }
        }
        let base = list.get(index).copied().unwrap_or_default();
        let bv = [0,1].map(|i| {
            let v = rounded(base[i] as i32,shift)+(d[i]<<shift);
            (((v+8192)&16383)-8192) as i16
        });
        if large {
            hist.retain(|&x| x != bv);
            if hist.len() == 5 { hist.remove(0); }
            hist.push(bv);
        }
        check((r.y.wrapping_add_signed(bv[1] as isize)%self.ctu)+r.h <= self.ctu,
            "VVC block vector crosses IBC buffer row")?;
        Ok(bv)
    }

    pub(super) fn copy_unit(&mut self, r: Rect, n: Node, skip: bool) -> R<()> {
        let merge = skip || self.c.bin(82,0)?;
        let bv = self.vector(r,merge)?;
        let chroma = n.tree == Tree::Both && self.s.format != 0;
        let qp = if !skip && (merge || self.c.bin(92,0)?) {
            let act = self.s.tools.act && n.tree == Tree::Both && self.c.bin(68,0)?;
            self.transforms(r,n,&Prediction { bv:Some(bv),act,..Prediction::default() })?
        } else {
            for k in 0..if chroma { 3 } else { 1 } {
                let rect = if k == 0 { r } else { r.plane(self.sub) };
                self.copy_block(transform::Transform { rect,k,skip:false,joint:0,data:vec![0;rect.w*rect.h] },bv)?;
            }
            let qp = self.qp(r,n.tree);
            self.filter_blocks(r,n.tree,qp,&[],None);
            qp
        };
        let cell = Cell { w:r.w as u8,h:r.h as u8,qt:n.qt,ibc:true,skip,bv,qp:qp as i8,..Cell::default() };
        self.canvas.grid[0].mark(r,cell);
        if chroma { self.canvas.grid[1].mark(r,cell); }
        self.ibc.save(r,self.p.w as usize,&self.canvas.planes,true,chroma);
        Ok(())
    }

    pub(super) fn copy_block(&mut self, tb: transform::Transform, bv: [i16;2]) -> R<()> {
        let (r,k) = (tb.rect,tb.k);
        let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
        let (w,h) = (self.ibc.width/sx,self.ctu/sy);
        let (dx,dy) = ((bv[0]>>(sx-1)) as isize,(bv[1]>>(sy-1)) as isize);
        let stride = self.p.w as usize/sx;
        for (i,v) in tb.data.into_iter().enumerate() {
            let (x,y) = (r.x+i%r.w,r.y+i/r.w);
            let at = (y.wrapping_add_signed(dy)%h)*w+x.wrapping_add_signed(dx)%w;
            let p = self.ibc.planes[k][at];
            if p < 0 { return Err(bad(&format!("VVC IBC reference unavailable at ({x},{y}) for {bv:?}"))); }
            self.canvas.planes[k][y*stride+x] = (p+v).clamp(0,(1<<self.s.depth)-1) as u16;
        }
        Ok(())
    }
}

#[test]
fn vector_rounds_halfway_toward_zero() {
    assert_eq!([-7,-6,-5,-2,0,2,5,6,7].map(|x| rounded(x,2)),[-8,-4,-4,0,0,0,4,4,8]);
    assert_eq!(rounded(-7,0),-7);
}
