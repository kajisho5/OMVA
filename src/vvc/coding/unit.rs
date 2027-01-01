//! Prediction coding units, mode derivation and transform partitioning.
use super::*;
use tree::{Mode,Node,Tree};

#[derive(Default,Debug)]
pub(super) struct Prediction {
    pub inter: Vec<Vec<i32>>, pub sbt: Option<(bool,bool,bool)>,
    pub bv: Option<[i16;2]>, pub mode: [u8;2], pub mip: Option<(bool,u32)>, pub direct: bool,
    pub line: usize, pub isp: u8, pub bdpcm: [bool;2], pub act: bool,
}

fn reference_line(second: bool) -> usize { 1+second as usize }

fn candidates(a: u8, b: u8) -> [u8;5] {
    let (lo,hi) = (a.min(b),a.max(b));
    if hi < 2 { return [1,50,18,46,54]; }
    if a == b || lo < 2 { return [hi,2+(hi+61)%64,2+(hi-1)%64,2+(hi+60)%64,2+hi%64]; }
    match hi-lo {
        1 => [a,b,2+(lo+61)%64,2+(hi-1)%64,2+(lo+60)%64],
        62.. => [a,b,2+(lo-1)%64,2+(hi+61)%64,2+lo%64],
        2 => [a,b,2+(lo-1)%64,2+(lo+61)%64,2+(hi-1)%64],
        _ => [a,b,2+(lo+61)%64,2+(lo-1)%64,2+(hi+61)%64],
    }
}

fn chroma_mode(format: u32, luma: u8, index: usize) -> u8 {
    let mut mode = if index == 4 { luma } else {
        let m = [0,50,18,1][index];
        if m == luma { 66 } else { m }
    };
    if format == 2 {
        mode = [0,1,61,62,63,64,65,66,2,3,5,6,8,10,12,13,14,16,
            18,20,22,23,24,26,28,30,31,33,34,35,36,37,38,39,40,41,
            41,42,43,43,44,44,45,45,46,47,48,48,49,49,50,51,51,52,
            52,53,54,55,55,56,56,57,57,58,59,59,60][mode as usize];
    }
    mode
}

impl Coding<'_,'_> {
    fn luma_mode(&mut self, r: Rect, nb: [Option<Cell>;2], pred: &mut Prediction) -> R<()> {
        let t = &self.s.tools;
        if t.bdpcm && r.w.max(r.h) <= t.skip as usize && self.c.bin(69,0)? {
            pred.bdpcm[0] = true;
            pred.mode[0] = if self.c.bin(70,0)? { 50 } else { 18 };
            return Ok(());
        }
        let ctx = if r.w.ilog2().abs_diff(r.h.ilog2()) > 1 { 3 }
            else { nb.iter().flatten().filter(|c| c.mip).count() };
        if t.mip && self.c.bin(71,ctx)? {
            let n = match (r.w,r.h) { (4,4) => 16,(4,_)|(_,4)|(8,8) => 8,_ => 6 };
            pred.mip = Some((self.c.bypass()?,self.c.truncated(n)?));
            return Ok(());
        }
        if t.mrl && !r.y.is_multiple_of(self.ctu) && self.c.bin(72,0)? {
            pred.line = reference_line(self.c.bin(72,1)?);
        }
        if t.isp && pred.line == 0 && r.w.max(r.h) <= self.max_tb && r.w*r.h > 16 && !pred.act
            && self.c.bin(73,0)? { pred.isp = 1+self.c.bin(74,0)? as u8; }
        let mpm = pred.line > 0 || self.c.bin(75,0)?;
        if mpm && pred.line == 0 && !self.c.bin(76,(pred.isp == 0) as usize)? { return Ok(()); }
        let mode = |x,y| self.neighbour(0,x,y).filter(|c| c.intra && !c.mip).map_or(0,|c| c.mode);
        let a = mode(r.x.wrapping_sub(1),r.y+r.h-1);
        let b = if r.y.is_multiple_of(self.ctu) { 0 } else { mode(r.x+r.w-1,r.y-1) };
        let mut modes = candidates(a,b);
        pred.mode[0] = if mpm { modes[self.c.unary(4)? as usize] } else {
            modes.sort_unstable();
            let mut m = self.c.truncated(61)? as u8+1;
            for x in modes { m += (m >= x) as u8; }
            m
        };
        Ok(())
    }

    fn cclm(&self, r: Rect, n: Node) -> bool {
        if !self.s.tools.cclm { return false; }
        if !self.s.tools.dual || self.sh.kind != 2 || self.ctu < 64 { return true; }
        let depth = self.s.ctu as u8-6;
        let y = self.canvas.grid[0].at(r.x&!63,r.y&!63);
        let full = y.w == 64 && y.h == 64;
        if full && y.isp || !full && y.qt == depth { return false; }
        n.qt > depth || r.w == 64 && r.h == 64 || n.horizontal && (r.w == 64 && r.h == 32 || n.vertical)
    }

    fn chroma(&mut self, r: Rect, n: Node, pred: &mut Prediction) -> R<()> {
        let t = &self.s.tools;
        let c = r.plane(self.sub);
        if !pred.act && t.bdpcm && c.w.max(c.h) <= t.skip as usize && self.c.bin(77,0)? {
            pred.bdpcm[1] = true;
            pred.mode[1] = if self.c.bin(78,0)? { 50 } else { 18 };
            return Ok(());
        }
        if !pred.act && self.cclm(r,n) && self.c.bin(79,0)? {
            pred.mode[1] = if !self.c.bin(80,0)? { 81 } else { 82+self.c.bypass()? as u8 };
            return Ok(());
        }
        let index = if !pred.act && self.c.bin(81,0)? { self.c.bits(2)? as usize } else { 4 };
        let luma = if n.tree == Tree::Chroma {
            let y = self.canvas.grid[0].at(r.x+r.w/2,r.y+r.h/2);
            if y.mip { 0 } else if !y.intra { 1 } else { y.mode }
        } else if self.s.format == 3 && pred.mip.is_some() && index != 4 { 255 }
        else { pred.mode[0] };
        pred.direct = pred.mip.is_some() && index == 4 && self.s.format == 3;
        pred.mode[1] = chroma_mode(self.s.format,luma,index);
        Ok(())
    }

    pub(super) fn unit(&mut self, r: Rect, n: Node, nb: [Option<Cell>;2]) -> R<()> {
        let t = &self.s.tools;
        let luma = n.tree != Tree::Chroma;
        let chroma = n.tree != Tree::Luma && self.s.format != 0;
        let small = r.w.max(r.h) <= 64;
        let allow_ibc = luma && small && t.ibc != 0;
        let mut mode = n.mode;
        if self.sh.kind == 2 && !small { mode = Mode::Intra; }
        if luma { self.ibc.invalidate(r); }
        if self.sh.kind != 2 || t.ibc != 0 {
            let normal = r.w*r.h != 16 && mode != Mode::Intra;
            let skip = luma && (normal || allow_ibc) && self.c.bin(64,nb.iter().flatten().filter(|c| c.skip).count())?;
            let intra = !skip && (self.sh.kind == 2 || !normal || mode == Mode::Any
                && self.c.bin(66,nb.iter().flatten().any(|c| c.intra) as usize)?);
            let signalled = self.sh.kind == 2 && !skip || self.sh.kind != 2 && (if normal { !intra } else { !skip });
            if allow_ibc && mode != Mode::Inter && (if signalled {
                self.c.bin(65,nb.iter().flatten().filter(|c| c.ibc).count())?
            } else { skip && (self.sh.kind == 2 || !normal) }) {
                return self.copy_unit(r,n,skip);
            }
            if !intra { return self.inter_unit(r,n,skip); }
        }
        let samples = if luma { r.w*r.h } else { r.w*r.h/self.sub.0/self.sub.1 };
        if t.palette && small && samples > 16 && (luma || mode != Mode::Intra) && self.c.bin(67,0)? {
            return self.palette(r,n);
        }
        let mut pred = Prediction { act:t.act && n.tree == Tree::Both && self.c.bin(68,0)?,..Prediction::default() };
        if luma { self.luma_mode(r,nb,&mut pred)?; }
        if chroma { self.chroma(r,n,&mut pred)?; }
        let qp = self.transforms(r,n,&pred)?;
        let cell = Cell { w:r.w as u8,h:r.h as u8,qt:n.qt,mip:pred.mip.is_some(),isp:pred.isp != 0,
            intra:true,bdpcm:pred.bdpcm[0],mode:pred.mode[0],qp:qp as i8,..Cell::default() };
        if luma { self.canvas.grid[0].mark(r,cell); }
        if chroma { self.canvas.grid[1].mark(r,Cell { bdpcm:pred.bdpcm[1],mode:pred.mode[1],..cell }); }
        self.ibc.save(r,self.p.w as usize,&self.canvas.planes,luma,chroma);
        Ok(())
    }

    pub(super) fn transforms(&mut self, r: Rect, n: Node, pred: &Prediction) -> R<i32> {
        let intra = pred.bv.is_none() && pred.inter.is_empty();
        let mut flags = residual::Flags::default();
        let mut tus = Vec::new();
        let mut blocks = Vec::new();
        if let Some((hor,quarter,last)) = pred.sbt {
            let len = (if hor { r.h } else { r.w })/if quarter { 4 } else { 2 };
            blocks.push(if hor { Rect { y:if last { r.y+r.h-len } else { r.y },h:len,..r } }
                else { Rect { x:if last { r.x+r.w-len } else { r.x },w:len,..r } });
        } else if pred.isp == 0 { divide(r,self.max_tb,&mut blocks); }
        else {
            let count = if r.w*r.h == 32 { 2 } else { 4 };
            for i in 0..count {
                blocks.push(if pred.isp == 1 { Rect { y:r.y+i*(r.h/count),h:r.h/count,..r } }
                    else { Rect { x:r.x+i*(r.w/count),w:r.w/count,..r } });
            }
        }
        let mut any = false;
        let mut prev = false;
        for (i,&tb) in blocks.iter().enumerate() {
            let last = i+1 == blocks.len();
            let chroma = n.tree != Tree::Luma && self.s.format != 0 && (pred.isp == 0 || last);
            let cb = chroma && self.c.bin(113,pred.bdpcm[1] as usize)?;
            let cr = chroma && self.c.bin(114,if pred.bdpcm[1] { 2 } else { cb as usize })?;
            let infer = if pred.isp != 0 { last && !any }
                else { (!intra || pred.act) && !cb && !cr && r.w.max(r.h) <= self.max_tb };
            let ctx = if pred.isp != 0 { 2+prev as usize } else { pred.bdpcm[0] as usize };
            let y = n.tree != Tree::Chroma && (infer || self.c.bin(112,ctx)?);
            prev = y;
            any |= y;
            self.qp_changes(n.tree,r.w.max(r.h) > 64,y,cb || cr)?;
            let joint = if chroma && self.s.tools.joint && (if intra { cb || cr } else { cb && cr })
                && self.c.bin(119,2*cb as usize+cr as usize-1)? {
                if !cb { 3 } else if cr { 2 } else { 1 }
            } else { 0 };
            for (k,coded) in [y,cb,cr && (!cb || joint == 0)].into_iter().enumerate() {
                if k == 0 && n.tree == Tree::Chroma || k != 0 && !chroma { continue; }
                let rect = if k == 0 { tb } else { (if pred.isp == 0 { tb } else { r }).plane(self.sub) };
                let bdpcm = pred.bdpcm[k.min(1)];
                let skip = coded && pred.sbt.is_none() && (bdpcm || rect.w.max(rect.h) <= self.s.tools.skip as usize
                    && (k != 0 || pred.isp == 0) && self.c.bin(118,k.min(1))?);
                let data = if coded { self.coefficients(rect,k,skip,bdpcm,pred.sbt.is_some(),&mut flags)? } else { vec![0;rect.w*rect.h] };
                tus.push(transform::Transform { rect,k,skip,joint:if k == 0 { 0 } else { joint },data });
            }
        }
        let qp = self.qp(r,n.tree);
        self.filter_blocks(r,n.tree,qp,&tus,pred.sbt);
        let size = if n.tree == Tree::Chroma { r.plane(self.sub) }
            else if pred.isp != 0 { blocks[0] } else { r };
        let mut lf = 0;
        if intra && self.s.tools.lfnst && size.w.min(size.h) >= if pred.mip.is_some() { 16 } else { 4 }
            && r.w.max(r.h) <= self.max_tb && !tus.iter().any(|b| b.skip)
            && (pred.isp != 0 || flags.lfnst_ac) && !flags.no_lfnst && self.c.bin(97,(n.tree != Tree::Both) as usize)? {
            lf = 1+self.c.bin(97,2)? as usize;
        }
        let mut mts = 0;
        if pred.bv.is_none() && pred.sbt.is_none() && self.s.tools.explicit[(!intra) as usize] && n.tree != Tree::Chroma && lf == 0 && !tus[0].skip
            && r.w.max(r.h) <= 32 && pred.isp == 0 && !flags.no_mts && flags.mts_ac {
            while mts < 4 && self.c.bin(98,mts)? { mts += 1; }
        }
        for tb in &mut tus {
            if tb.data.iter().any(|&x| x != 0) {
                let index = if tb.k == 0 || n.tree == Tree::Chroma { lf } else { 0 };
                self.inverse(tb,r,pred,qp,index,mts)?;
            }
        }
        for i in 1..tus.len() {
            if tus[i].k != 2 || tus[i].joint == 0 { continue; }
            let mode = tus[i].joint;
            let (src,dst) = if mode == 3 { (i,i-1) } else { (i-1,i) };
            for j in 0..tus[src].data.len() {
                let v = tus[src].data[j];
                tus[dst].data[j] = (if self.h.negative { -v } else { v }) >> (mode != 2) as u32;
            }
        }
        if pred.act {
            for parts in tus.chunks_exact_mut(3) {
                let max = 1 << (self.s.depth+1);
                for i in 0..parts[0].data.len() {
                    let [y,cb,cr] = [0,1,2].map(|k| parts[k].data[i].clamp(-max,max-1));
                    let tmp = y-(cb>>1);
                    parts[0].data[i] = tmp+cb;
                    parts[1].data[i] = tmp-(cr>>1);
                    parts[2].data[i] = cr+parts[1].data[i];
                }
            }
        }
        let mut parts = tus.into_iter();
        while let Some(mut tb) = parts.next() {
            if pred.isp == 2 && tb.k == 0 && tb.rect.w < 4 {
                tb = group_strips(tb,&mut parts)?;
            }
            if tb.k != 0 { self.scale_chroma(&mut tb,r); }
            self.reconstruct(tb,r,pred)?;
        }
        Ok(qp)
    }

    pub(super) fn qp_changes(&mut self, tree: Tree, large: bool, y: bool, chroma: bool) -> R<()> {
        if (large || y || chroma) && tree != Tree::Chroma && self.p.delta && self.delta.is_none() {
            let mut d = 0;
            while d < 5 && self.c.bin(115,(d != 0) as usize)? { d += 1; }
            if d == 5 { d += self.c.eg(0)? as i32; }
            if d != 0 && self.c.bypass()? { d = -d; }
            let limit = 32+3*(self.s.depth as i32-8);
            check((-limit..limit).contains(&d),"VVC CU QP delta out of range")?;
            self.delta = Some(d);
        }
        if (large || chroma) && tree != Tree::Luma && self.sh.cu_offset && self.offsets.is_none() {
            let list = &self.p.control.list;
            self.offsets = Some(if self.c.bin(116,0)? {
                let mut i = 0;
                while i+1 < list.len() && self.c.bin(117,0)? { i += 1; }
                *list.get(i).ok_or_else(|| bad("empty VVC chroma offset list"))?
            } else { [0;3] });
        }
        Ok(())
    }

    pub(super) fn qp(&mut self, r: Rect, tree: Tree) -> i32 {
        if !self.p.delta { return self.sh.qp; }
        if tree == Tree::Chroma { return self.canvas.grid[0].at(r.x+r.w/2,r.y+r.h/2).qp as i32; }
        let pred = self.qpred.unwrap_or_else(|| {
            let (x,y) = self.qg;
            let [left,top] = self.neighbours(0,Rect { x,y,..r });
            let col = x.is_multiple_of(self.ctu);
            let row = y.is_multiple_of(self.ctu);
            if row && col && left.is_none() {
                if let Some(b) = top { return b.qp as i32; }
            }
            let a = left.filter(|_| !col).map_or(self.prev_qp,|v| v.qp as i32);
            let b = top.filter(|_| !row).map_or(self.prev_qp,|v| v.qp as i32);
            (a+b+1)>>1
        });
        self.qpred = Some(pred);
        let offset = 6*(self.s.depth as i32-8);
        self.prev_qp = (pred+self.delta.unwrap_or(0)+64+2*offset)%(64+offset)-offset;
        self.prev_qp
    }
}

// §8.4.5.1 uses separate transforms for thin vertical strips, but
// they share one four-column prediction. Join only after inversion.
fn group_strips(mut tb: transform::Transform, parts: &mut impl Iterator<Item=transform::Transform>) -> R<transform::Transform> {
    let w = tb.rect.w;
    let mut row_data = vec![0;4*tb.rect.h];
    let mut add = |x:usize,data:&[i32]| {
        for (row,strip) in row_data.chunks_exact_mut(4).zip(data.chunks_exact(w)) {
            row[x..x+w].copy_from_slice(strip);
        }
    };
    add(0,&tb.data);
    for x in (w..4).step_by(w) {
        let next = parts.next().ok_or_else(|| bad("incomplete VVC vertical ISP group"))?;
        add(x,&next.data);
    }
    tb.rect.w = 4;
    tb.data = row_data;
    Ok(tb)
}

#[test]
fn thin_isp_strips_share_prediction() {
    let strip = |x| transform::Transform { rect:Rect { x,y:0,w:2,h:8 },k:0,skip:false,joint:0,
        data:(0..16).map(|v| v+x as i32).collect() };
    let group = group_strips(strip(0),&mut std::iter::once(strip(2))).unwrap();
    assert_eq!(group.rect.w,4);
    assert_eq!(&group.data[..8],&[0,1,2,3,2,3,4,5]);
}

pub(super) fn divide(r: Rect, max: usize, list: &mut Vec<Rect>) {
    if r.w.max(r.h) <= max { list.push(r); }
    else if r.w > r.h {
        divide(Rect { w:r.w/2,..r },max,list);
        divide(Rect { x:r.x+r.w/2,w:r.w/2,..r },max,list);
    } else {
        divide(Rect { h:r.h/2,..r },max,list);
        divide(Rect { y:r.y+r.h/2,h:r.h/2,..r },max,list);
    }
}

#[test]
fn angular_candidates_and_chroma_substitution() {
    assert_eq!(candidates(0,1),[1,50,18,46,54]);
    assert_eq!(candidates(18,18),[18,17,19,16,20]);
    assert_eq!(candidates(50,48),[50,48,49,47,51]);
    assert_eq!(candidates(2,66),[2,66,3,65,4]);
    assert_eq!(chroma_mode(1,18,2),66);
    assert_eq!(chroma_mode(2,18,2),60);
    assert_eq!(chroma_mode(2,34,4),40);
}

#[test]
fn reference_line_is_truncated_rice_index() {
    assert_eq!([false,true].map(reference_line),[1,2]);
}
