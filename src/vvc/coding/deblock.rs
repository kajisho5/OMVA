//! Block and motion boundaries for the deblocking filter (§8.8.3).
use super::*;
use tree::Tree;
use filter::Boundaries;

mod samples;

// Positions modulo 256 suffice because no block spans more than 128 samples.
#[derive(Clone,Copy,Default,Debug)]
pub(super) struct Block {
    start: [u8;2], size: [u8;2], coded: [bool;2], qp: [i8;2],
}

impl Coding<'_,'_> {
    pub(super) fn chroma_qp(&self, qp: i32, id: usize) -> i32 {
        let tables = &self.s.tools.tables;
        let offset = 6*(self.s.depth as i32-8);
        let mapped = tables[if tables.len() == 1 { 0 } else { id }][(qp+offset) as usize];
        (mapped+self.sh.chroma[id]+self.offsets.unwrap_or_default()[id]).clamp(-offset,63)
    }

    fn mark_tb(&mut self, r: Rect, k: usize, qp: i32, joint: bool, coded: bool) {
        let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
        let j = k.saturating_sub(1);
        let q = if k == 0 { qp } else { self.chroma_qp(qp,if joint { 2 } else { j }) };
        let grid = &mut self.canvas.grid[k.min(1)];
        for y in r.y.div_ceil(4)..(r.y+r.h).div_ceil(4) {
            for x in r.x.div_ceil(4)..(r.x+r.w).div_ceil(4) {
                let tb = &mut grid.data[y*grid.stride+x].tb;
                tb.size = [(r.w/sx) as u8,(r.h/sy) as u8];
                tb.start = [r.x as u8,r.y as u8];
                tb.coded[j] = coded;
                tb.qp[j] = q as i8;
            }
        }
    }

    pub(super) fn filter_blocks(&mut self, r: Rect, tree: Tree, qp: i32, tus: &[transform::Transform],
        sbt: Option<(bool,bool,bool)>) {
        if tus.is_empty() || sbt.is_some() {
            let mut blocks = Vec::new();
            if let Some((hor,quarter,last)) = sbt {
                let n = (if hor { r.h } else { r.w })/if quarter { 4 } else { 2 };
                let shift = if last { 0 } else { n };
                blocks.push(if hor { Rect { y:r.y+shift,h:r.h-n,..r } } else { Rect { x:r.x+shift,w:r.w-n,..r } });
            } else { unit::divide(r,self.max_tb,&mut blocks); }
            for b in blocks {
                if tree != Tree::Chroma { self.mark_tb(b,0,qp,false,false); }
                if tree != Tree::Luma && self.s.format != 0 {
                    for k in 1..=2 { self.mark_tb(b,k,qp,false,false); }
                }
            }
        }
        for t in tus {
            let mut b = t.rect;
            if t.k > 0 {
                b.x *= self.sub.0;
                b.w *= self.sub.0;
                b.y *= self.sub.1;
                b.h *= self.sub.1;
            }
            self.mark_tb(b,t.k,qp,t.joint == 2,t.joint != 0 || t.data.iter().any(|&v| v != 0));
        }
    }
}

fn different(a: Motion, b: Motion, slices: [&Slice;2]) -> bool {
    let reference = |m:Motion,s:&Slice,i:usize| s.refs[i].get(m.refs[i].checked_sub(1)? as usize).copied().flatten();
    ![0,1].into_iter().any(|flip| (0..2).all(|i| {
        let j = i^flip;
        if a.refs[i] == 0 || b.refs[j] == 0 { return a.refs[i] == b.refs[j]; }
        reference(a,slices[0],i) == reference(b,slices[1],j)
            && (0..2).all(|k| a.mv[i][k].abs_diff(b.mv[j][k]) < 8)
    }))
}

impl Boundaries<'_> {
    pub(super) fn deblock(&self, planes: &mut [Vec<u16>], sub: (usize,usize), grids: &[Grid;2], mv: &[Motion]) {
        for d in 0..2 {
            for (k,plane) in planes.iter_mut().enumerate() {
                let g = &grids[k.min(1)];
                let (sx,sy) = if k == 0 { (1,1) } else { sub };
                let spacing = if k == 0 { 4 } else { 8*[sx,sy][d] };
                let width = self.p.w as usize/sx;
                let step = [1,width][d];
                let along = [width,1][d];
                let count = 4/[sy,sx][d];
                let stride = [1,g.stride][d];
                let dims = [self.p.w as usize,self.p.h as usize];
                for edge in (spacing..dims[d]).step_by(spacing) {
                    if self.h.edges[d].contains(&(edge as u32)) { continue; }
                    let top = d == 1 && edge.is_multiple_of(1<<self.s.ctu);
                    for pos in (0..dims[1-d]).step_by(4) {
                        let (x,y) = if d == 0 { (edge,pos) } else { (pos,edge) };
                        let q = y/4*g.stride+x/4;
                        let p = q-stride;
                        let (a,b) = (g.data[p],g.data[q]);
                        let cu = edge as u8 == b.pos[d];
                        let tb = edge as u8 == b.tb.start[d];
                        let local = (edge as u8).wrapping_sub(b.pos[d]) as usize;
                        let motion = k == 0 && (cu || b.subblock && local.is_multiple_of(8));
                        if !tb && !motion || a.bdpcm && b.bdpcm { continue; }
                        if k > 0 && !local.is_multiple_of(spacing) { continue; }
                        let i = self.addr(x-(d==0) as usize,y-(d==1) as usize);
                        let j = self.addr(x,y);
                        let slices = [i,j].map(|n| &self.a.slices[self.units[n].slice-1]);
                        let f = slices[1].deblock;
                        if f.off || !self.across(i,j) || !self.across(j,i) { continue; }
                        let c = k.saturating_sub(1);
                        let strength = if a.intra || b.intra || a.ciip || b.ciip { 2 }
                            else if tb && (a.tb.coded[c] || b.tb.coded[c]) || motion &&
                                (a.ibc != b.ibc || a.palette != b.palette || a.bv != b.bv || different(mv[p],mv[q],slices)) { 1 }
                            else { continue };
                        let sizes = [a.tb.size[d],b.tb.size[d]];
                        let lengths = if k > 0 {
                            if sizes.iter().all(|&n| n >= 8) { [if top { 1 } else { 3 },3] }
                            else if strength == 2 { [1,1] } else { continue }
                        } else if !tb {
                            let near = |n:usize| g.data[q-n*stride].tb.start[d] == (edge-4*n) as u8
                                || g.data[q+n*stride].tb.start[d] == (edge+4*n) as u8;
                            let len = [b.w,b.h][d] as usize;
                            [if near(1) { 1 } else if local == 8 || local+8 == len || near(2) { 2 } else { 3 };2]
                        } else if sizes.iter().any(|&n| n <= 4) { [1,1] }
                        else {
                            [0,1].map(|i| if sizes[i] < 32 || i == 0 && top { 3 }
                                else if [a,b][i].subblock { 5 } else { 7 })
                        };
                        let qp = (a.tb.qp[c] as i32+b.tb.qp[c] as i32+1)>>1;
                        let filter = samples::Filter { lengths,qp,strength,offset:f.offsets[k],depth:self.s.depth,
                            palette:[a.palette,b.palette],chroma:k != 0 };
                        filter.apply(plane,y/sy*width+x/sx,step,along,count,&self.s.tools.ladf);
                    }
                }
            }
        }
    }
}
