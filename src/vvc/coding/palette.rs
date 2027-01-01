//! Palette coding (§§7.3.11.6, 8.4.5.3). Each group codes its run
//! flags first, then explicit indices, then component escape values.
use super::*;
use tree::{Node,Tree};

fn position(i: usize, w: usize, h: usize, transpose: bool) -> usize {
    let span = if transpose { h } else { w };
    let row = i/span;
    let col = if row&1 == 0 { i%span } else { span-1-i%span };
    if transpose { col*w+row } else { row*w+col }
}

fn context(copy: bool, distance: usize) -> usize {
    if copy { [5,6,6,7][distance.min(3)] } else { distance.min(4) }
}

fn escape(value: u32, q: i32, depth: u32) -> u16 {
    let scale = [40u64,45,51,57,64,72][q as usize%6]<<(q/6);
    ((value as u64*scale+32)>>6).min((1<<depth)-1) as u16
}

impl Coding<'_,'_> {
    fn palette_qp(&self, k: usize, qp: i32) -> i32 {
        let offset = 6*(self.s.depth as i32-8);
        let mut q = qp+offset;
        if k > 0 {
            let tables = &self.s.tools.tables;
            q = tables[if tables.len() == 1 { 0 } else { k-1 }][q as usize]+offset
                +self.sh.chroma[k-1]+self.offsets.unwrap_or_default()[k-1];
        }
        q.clamp(self.s.tools.min_ts as i32,63+offset)
    }

    pub(super) fn palette(&mut self, r: Rect, n: Node) -> R<()> {
        let start = (n.tree == Tree::Chroma) as usize;
        let end = if n.tree == Tree::Luma || self.s.format == 0 { 1 } else { 3 };
        let dual = self.sh.kind == 2 && self.s.tools.dual;
        let history = if dual { start } else { 0 };
        let previous = &self.palettes[history];
        let limit = if n.tree == Tree::Both { 31 } else { 15 };
        let depth = self.s.depth;
        let mut entries = Vec::new();
        let mut used = [false;63];
        let mut i = 0;
        while i < previous.len() && entries.len() < limit {
            let run = self.c.eg(0)? as usize;
            if run == 1 { break; }
            i += run.saturating_sub(1);
            check(i < previous.len(),"VVC palette run exceeds predictor")?;
            entries.push(previous[i]);
            used[i] = true;
            i += 1;
        }
        let reused = entries.len();
        if reused < limit {
            let count = self.c.eg(0)? as usize;
            check(count <= limit-reused,"too many VVC palette entries")?;
            entries.resize(reused+count,[1<<(depth-1);3]);
            for k in start..end {
                for v in &mut entries[reused..] { v[k] = self.c.bits(depth)? as u16; }
            }
        }
        let escapes = entries.is_empty() || self.c.bypass()?;
        let max = entries.len()+escapes as usize-1;
        let transpose = max != 0 && self.c.bin(100,0)?;
        if escapes { self.qp_changes(n.tree,false,true,true)?; }
        let qp = self.qp(r,n.tree);
        let area = if start == 0 { r } else { r.plane(self.sub) };
        let (w,h) = (area.w,area.h);
        let stride = if transpose { 1 } else { w };
        let mut indices = vec![0;w*h];
        let mut copy = false;
        let mut run = 0;
        let mut prev = 0;
        let mut prior_copy = false;
        for base in (0..w*h).step_by(16) {
            let mut flags = [(false,false);16];
            for (j,f) in flags.iter_mut().enumerate() {
                let i = base+j;
                let same = max > 0 && i > 0 && self.c.bin(101,context(copy,i-run-1))?;
                if max > 0 && !same {
                    copy = i >= if transpose { h } else { w } && !copy && self.c.bin(99,0)?;
                    run = i;
                }
                *f = (same,copy);
            }
            for (j,(same,above)) in flags.into_iter().enumerate() {
                let i = base+j;
                let at = position(i,w,h,transpose);
                if above { prev = indices[at-stride]; }
                else if !same && max > 0 {
                    let avoid = if i == 0 { max+1 } else if prior_copy { indices[at-stride] } else { prev };
                    let v = self.c.truncated((max+1-(i > 0) as usize) as u32)? as usize;
                    prev = v+(v >= avoid) as usize;
                }
                indices[at] = prev;
                prior_copy = above;
            }
            for k in start..end {
                let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
                let (dx,dy) = if start == 0 { (sx,sy) } else { (1,1) };
                let q = self.palette_qp(k,qp);
                for i in base..base+16 {
                    let at = position(i,w,h,transpose);
                    let (x,y) = (at%w,at/w);
                    if x%dx != 0 || y%dy != 0 { continue; }
                    let v = if escapes && indices[at] == max {
                        let code = self.c.eg(5)?;
                        check(code < 1<<depth,"VVC palette escape exceeds bit depth")?;
                        escape(code,q,depth)
                    } else { entries[indices[at]][k] };
                    let pos = (r.y/sy+y/dy)*(self.p.w as usize/sx)+r.x/sx+x/dx;
                    self.canvas.planes[k][pos] = v;
                }
            }
        }
        let list = &mut self.palettes[history];
        for (j,&v) in list.iter().enumerate() {
            if entries.len() == if dual { 31 } else { 63 } { break; }
            if !used[j] { entries.push(v); }
        }
        *list = entries;
        self.filter_blocks(r,n.tree,qp,&[],None);
        let cell = Cell { palette:true,w:r.w as u8,h:r.h as u8,qt:n.qt,qp:qp as i8,..Cell::default() };
        if start == 0 { self.canvas.grid[0].mark(r,cell); }
        if end == 3 { self.canvas.grid[1].mark(r,cell); }
        self.ibc.save(r,self.p.w as usize,&self.canvas.planes,start == 0,end == 3);
        Ok(())
    }
}

#[test]
fn traverse_and_run_contexts() {
    let order = |t| (0..8).map(|i| position(i,4,2,t)).collect::<Vec<_>>();
    assert_eq!(order(false),[0,1,2,3,7,6,5,4]);
    assert_eq!(order(true),[0,4,5,1,2,6,7,3]);
    assert_eq!([0,1,2,3,4].map(|i| context(true,i)),[5,6,6,7,7]);
    assert_eq!(escape(8,6,10),10);
    assert_eq!(escape(65535,111,16),65535);
}
