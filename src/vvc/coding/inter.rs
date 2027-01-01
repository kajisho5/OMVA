//! Coding-unit motion syntax (§7.3.11.5 and §7.3.11.7).
use super::*;
use tree::{Tree,Node};
use unit::Prediction;
use sequence::Reference;
use motion::Vector;

enum Selection {
    Regular(Motion,bool),
    Affine(Affine),
    Temporal(Vec<Motion>),
    Combined(Motion),
    Geometric(usize,[usize;2]),
}

fn add(a: Vector, b: Vector, shift: u32) -> Vector {
    [0,1].map(|i| ((a[i]+(b[i]<<shift)+131072)&262143)-131072)
}

impl Coding<'_,'_> {
    fn symmetric(&self) -> Option<[usize;2]> {
        let nearest = |i:usize,past:bool| self.sh.refs[i].iter().enumerate().filter_map(|(j,&p)| {
            let p = p?;
            (matches!(self.sh.lists[i][j],Reference::Short(_)) && (p < self.poc) == past)
                .then_some((p.abs_diff(self.poc),j))
        }).min().map(|v| v.1);
        for past in [true,false] {
            if let (Some(a),Some(b)) = (nearest(0,past),nearest(1,!past)) { return Some([a,b]); }
        }
        None
    }

    fn weighted(&self, refs: [u8;2]) -> bool {
        refs.iter().enumerate().any(|(i,&v)| v > 0 && self.sh.weights.0[i].get(v as usize-1)
            .is_some_and(|row| row.iter().any(|w| w.coded)))
    }

    fn explicit_mv(&mut self, r: Rect) -> R<Selection> {
        let mut m = Motion::default();
        let tools = &self.s.tools;
        let lists = if self.sh.kind == 1 { [true,false] }
            else if r.w+r.h > 12 && self.c.bin(83,7-((1+r.w.ilog2()+r.h.ilog2())>>1) as usize)? { [true,true] }
            else { let l1 = self.c.bin(83,5)?; [!l1,l1] };
        let affine = tools.affine && r.w.min(r.h) >= 16 && self.c.bin(84,self.sub_context(r))?;
        let six = affine && tools.six && self.c.bin(85,0)?;
        let mut sym = None;
        if !affine && lists == [true,true] && tools.smvd && !self.h.zero {
            sym = self.symmetric();
            if sym.is_some() && !self.c.bin(86,0)? { sym = None; }
        }
        let mut diff = [[0;2];2];
        let mut extra = [[[0;2];2];2];
        let mut index = [0;2];
        for i in 0..2 {
            if !lists[i] { continue; }
            let n = self.sh.active[i];
            let mut id = 0;
            if let Some(pair) = sym { id = pair[i]; }
            else if n > 1 && self.c.bin(87,0)? {
                id = 1;
                if n > 2 && self.c.bin(87,1)? { id = 2+self.c.unary((n-3) as u32)? as usize; }
            }
            m.refs[i] = 1+id as u8;
            if i == 1 && sym.is_some() {
                check(!diff[0].contains(&-131072),"invalid VVC symmetric difference")?;
                diff[1] = diff[0].map(|v| -v);
            } else if i == 0 || !lists[0] || !self.h.zero {
                diff[i] = self.difference()?;
                if affine {
                    extra[i][0] = self.difference()?;
                    if six { extra[i][1] = self.difference()?; }
                }
            }
            index[i] = self.c.bin(88,0)? as usize;
        }
        let shift = if affine {
            if tools.affine_amvr && (diff != [[0;2];2] || extra != [[[0;2];2];2]) && self.c.bin(89,1)? {
                if self.c.bin(90,2)? { 4 } else { 0 }
            } else { 2 }
        } else if tools.amvr && diff != [[0;2];2] && self.c.bin(89,0)? {
            if !self.c.bin(90,0)? { 3 } else if self.c.bin(90,1)? { 6 } else { 4 }
        } else { 2 };
        if tools.bcw && lists == [true,true] && !self.weighted(m.refs) && r.w*r.h >= 256 && self.c.bin(91,0)? {
            m.bcw = 1+self.c.unary(if self.low_delay() { 3 } else { 1 })? as usize;
        }
        if affine {
            let mut a = Affine { r,m,six,..Affine::default() };
            for i in 0..2 {
                if !lists[i] { continue; }
                let pred = self.affine_predictor(r,i,m.refs[i] as usize-1,six,shift,index[i])?;
                for (j,v) in pred.into_iter().enumerate().take(2+six as usize) {
                    let d = add(v,diff[i],shift);
                    a.cp[i][j] = if j == 0 { d } else { add(d,extra[i][j-1],shift) };
                }
            }
            return Ok(Selection::Affine(a));
        }
        m.half = shift == 3;
        for i in 0..2 {
            if lists[i] {
                let v = self.predictor(r,i,m.refs[i] as usize-1,shift,index[i])?;
                m.mv[i] = add(v,diff[i],shift);
            }
        }
        Ok(Selection::Regular(m,sym.is_some()))
    }

    fn differences(&self, m: Motion) -> R<[i32;2]> {
        let mut d = [0;2];
        for (i,x) in d.iter_mut().enumerate() {
            if m.refs[i] > 0 {
                let p = self.sh.refs[i].get(m.refs[i] as usize-1).copied().flatten()
                    .ok_or_else(|| missing("VVC unavailable gradual refresh picture"))?;
                *x = self.poc.checked_sub(p).ok_or_else(|| bad("VVC POC difference overflow"))?;
                check((-32768..32768).contains(x) && *x != 0,"VVC reference distance out of range")?;
            }
        }
        Ok(d)
    }

    fn merged(&mut self, r: Rect, skip: bool) -> R<Selection> {
        let t = &self.s.tools;
        if t.subblock > 0 && r.w.min(r.h) >= 8 && self.c.bin(107,self.sub_context(r))? {
            let index = if t.subblock > 1 && self.c.bin(108,0)? { 1+self.c.unary(t.subblock-2)? } else { 0 };
            let temporal = self.temporal_blocks(r)?;
            let offset = temporal.is_some() as usize;
            if let (0,Some(blocks)) = (index,temporal) { return Ok(Selection::Temporal(blocks)); }
            return Ok(Selection::Affine(self.affine_merge(r,index as usize-offset)?));
        }
        let geo = t.gpm > 0 && self.sh.kind == 0 && r.w.min(r.h) >= 8 && r.w.max(r.h) < 8*r.w.min(r.h);
        let combined = t.ciip && !skip && r.w*r.h >= 64;
        if r.w.max(r.h) < 128 && (geo || combined) && !self.c.bin(102,(!skip) as usize)? {
            if combined && (!geo || self.c.bin(106,0)?) {
                let index = self.merge_index(t.merge)?;
                return Ok(Selection::Combined(self.merge_list(r)?[index]));
            }
            let split = self.c.bits(6)? as usize;
            let a = self.merge_index(t.gpm)?;
            let b = self.merge_index(t.gpm-1)?;
            return Ok(Selection::Geometric(split,[a,b+(b >= a) as usize]));
        }
        let mmvd = t.mmvd && self.c.bin(103,0)?;
        let index = if mmvd { (t.merge > 1 && self.c.bin(104,0)?) as usize } else { self.merge_index(t.merge)? };
        let mut m = self.merge_list(r)?[index];
        if mmvd {
            let dist = if self.c.bin(105,0)? { 1+self.c.unary(6)? } else { 0 };
            let dir = self.c.bits(2)? as usize;
            let mut offset = [0;2];
            offset[dir/2] = (if dir&1 == 0 { 4 } else { -4 })<<(dist+2*self.h.fullpel as u32);
            let mut delta = [offset;2];
            if !m.refs.contains(&0) {
                let d = self.differences(m)?;
                let src = (d[0].abs() < d[1].abs()) as usize;
                let dst = 1-src;
                if d[0] != d[1] {
                    delta[dst] = if self.short_term(m) { motion::scale_mv(offset,d[src],d[dst]) }
                        else { offset.map(|v| v*d[0].signum()*d[1].signum()) };
                }
            }
            for (i,v) in delta.into_iter().enumerate() {
                if m.refs[i] > 0 { m.mv[i] = add(m.mv[i],v,0); }
            }
        }
        if r.w+r.h == 12 && m.refs[0] != 0 { m.refs[1] = 0; m.mv[1] = [0;2]; m.bcw = 0; }
        Ok(Selection::Regular(m,mmvd))
    }

    fn short_term(&self, m: Motion) -> bool {
        (0..2).all(|i| m.refs[i] != 0 && matches!(self.sh.lists[i].get(m.refs[i] as usize-1),Some(Reference::Short(_))))
    }

    fn sub_transform(&mut self, r: Rect) -> R<Option<(bool,bool,bool)>> {
        if !self.s.tools.sbt || r.w.max(r.h) > self.max_tb || r.w.max(r.h) < 8
            || !self.c.bin(93,(r.w*r.h <= 256) as usize)? { return Ok(None); }
        let quarter = r.w.max(r.h) >= 16 && self.c.bin(94,0)?;
        let min = if quarter { 16 } else { 8 };
        let horizontal = if r.w.min(r.h) < min { r.h >= min }
            else { self.c.bin(95,if r.w == r.h { 0 } else if r.w < r.h { 1 } else { 2 })? };
        Ok(Some((horizontal,quarter,self.c.bin(96,0)?)))
    }

    fn regular(&mut self, r: Rect, m: Motion, merge: bool, special: bool, chroma: bool) -> R<Vec<Vec<i32>>> {
        let (mut dmvr,mut bdof) = (false,false);
        if self.short_term(m) && r.w.min(r.h) >= 8 && r.w*r.h >= 128 && m.bcw == 0 && !self.weighted(m.refs) {
            let d = self.differences(m)?;
            if d[0] == -d[1] {
                let mut scaled = false;
                for i in 0..2 {
                    let image = self.reference(i,m.refs[i] as usize-1)?;
                    scaled |= image.frame.width != self.p.w || image.frame.height != self.p.h || image.scale != self.p.scale;
                }
                dmvr = !scaled && merge && !special && self.h.dmvr;
                bdof = !scaled && (merge || !special) && self.h.bdof;
            }
        }
        if dmvr || bdof { self.refine(r,m,chroma,dmvr,bdof) }
            else { self.predict_inter(r,m,chroma) }
    }

    pub(super) fn inter_unit(&mut self, r: Rect, n: Node, skip: bool) -> R<()> {
        let merge = skip || self.c.bin(82,0)?;
        let choice = if merge { self.merged(r,skip)? } else { self.explicit_mv(r)? };
        let chroma = n.tree == Tree::Both && self.s.format != 0;
        let subblock = matches!(choice,Selection::Temporal(_) | Selection::Affine(_));
        let combined = matches!(choice,Selection::Combined(_));
        let mut affine = 0;
        let inter = match choice {
            Selection::Affine(a) => {
                let out = self.predict_affine(a,chroma)?;
                self.canvas.affine.push(a);
                affine = self.canvas.affine.len() as u32;
                out
            }
            Selection::Temporal(blocks) => {
                let mut data = vec![vec![0;r.w*r.h]];
                if chroma { data.resize(3,vec![0;r.w*r.h/self.sub.0/self.sub.1]); }
                for (i,m) in blocks.into_iter().enumerate() {
                    let x = r.x+i%(r.w/8)*8;
                    let y = r.y+i/(r.w/8)*8;
                    let b = Rect { x,y,w:8,h:8 };
                    let planes = self.predict_inter(b,m,chroma)?;
                    self.mark_motion(b,m);
                    for (k,src) in planes.iter().enumerate() {
                        let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
                        for (j,line) in src.chunks_exact(8/sx).enumerate() {
                            let at = ((y-r.y)/sy+j)*(r.w/sx)+(x-r.x)/sx;
                            data[k][at..at+line.len()].copy_from_slice(line);
                        }
                    }
                }
                data
            }
            Selection::Geometric(split,indices) => self.geometric(r,chroma,split,indices)?,
            Selection::Combined(m) => {
                let mut data = self.predict_inter(r,Motion { bcw:0,..m },chroma)?;
                self.combine_planar(r,&mut data);
                self.mark_motion(r,m);
                self.remember(r,m);
                data
            }
            Selection::Regular(m,special) => {
                let data = self.regular(r,m,merge,special,chroma)?;
                self.mark_motion(r,m);
                self.remember(r,m);
                data
            }
        };
        let coded = !skip && (merge || self.c.bin(92,0)?);
        let sbt = if coded && !combined { self.sub_transform(r)? } else { None };
        if !coded || sbt.is_some() {
            for (k,data) in inter.iter().enumerate() {
                let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
                let b = r.plane((sx,sy));
                let stride = self.p.w as usize/sx;
                for (i,&v) in data.iter().enumerate() {
                    self.canvas.planes[k][(b.y+i/b.w)*stride+b.x+i%b.w] = v as u16;
                }
            }
        }
        let qp = if coded {
            let act = self.s.tools.act && n.tree == Tree::Both && self.c.bin(68,0)?;
            self.transforms(r,n,&Prediction { inter,act,sbt,..Prediction::default() })?
        } else {
            let qp = self.qp(r,n.tree);
            self.filter_blocks(r,n.tree,qp,&[],None);
            qp
        };
        let cell = Cell { w:r.w as u8,h:r.h as u8,qt:n.qt,qp:qp as i8,skip,subblock,affine,ciip:combined,..Cell::default() };
        self.canvas.grid[0].mark(r,cell);
        if chroma { self.canvas.grid[1].mark(r,cell); }
        self.ibc.save(r,self.p.w as usize,&self.canvas.planes,true,chroma);
        Ok(())
    }
}

#[test]
fn vector_wrap_and_precision() {
    assert_eq!(add([131070,-131070],[1,-1],2),[-131070,131070]);
    assert_eq!(add([11,-19],[2,3],6),[139,173]);
}
