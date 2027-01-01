//! Allowed splits (§6.4), coding tree (§7.3.11.4), split contexts (§9.3.4.2).
use super::*;

#[derive(Clone,Copy,PartialEq,Eq,Default,Debug)]
pub(super) enum Tree { #[default] Both, Luma, Chroma }
#[derive(Clone,Copy,PartialEq,Eq,Default,Debug)]
pub(super) enum Mode { #[default] Any, Intra, Inter }

#[derive(Clone,Copy,Default)]
pub(super) struct Node {
    pub tree: Tree, pub mode: Mode, pub qt: u8, pub mtt: u32,
    pub subdiv: u32, offset: u32, middle: Option<bool>, off: [bool;2],
    pub horizontal: bool, pub vertical: bool,
}

#[derive(Default,Debug,PartialEq)]
struct Allowed { qt: bool, bt: [bool;2], tt: [bool;2] }

struct Rules {
    min: usize, part: sequence::Partition, sub: (usize,usize),
    w: usize, h: usize,
}

impl Rules {
    fn allowed(&self, r: Rect, node: Node) -> Allowed {
        let chroma = node.tree == Tree::Chroma;
        let area = r.w*r.h;
        let cw = r.w/self.sub.0;
        let samples = cw*(r.h/self.sub.1);
        let right = r.x+r.w > self.w;
        let bottom = r.y+r.h > self.h;
        let qt = 1 << self.part.qt;
        let mut a = Allowed::default();
        if chroma && node.mode == Mode::Intra { return a; }
        a.qt = node.mtt == 0 && r.w > qt && (!chroma || cw > 4);
        if node.mtt >= self.part.depth+node.offset { return a; }
        if r.w.max(r.h) <= 1 << self.part.bt && (!chroma || samples > 16)
            && !(node.mode == Mode::Inter && area == 32) && !(right && bottom && r.w > qt) {
            a.bt[0] = r.h > self.min && (bottom || !right) && (!bottom || r.w <= 64)
                && (r.h > 64 || r.w <= 64) && node.middle != Some(false);
            a.bt[1] = r.w > self.min && !bottom && (!right || r.h <= 64)
                && (r.w > 64 || r.h <= 64) && node.middle != Some(true) && (!chroma || cw != 4);
        }
        if r.w.max(r.h) <= 1 << self.part.tt.min(6) && !right && !bottom
            && (!chroma || samples > 32) && !(node.mode == Mode::Inter && area == 64) {
            a.tt = [r.h > 2*self.min,r.w > 2*self.min && (!chroma || cw != 8)];
        }
        a
    }
}

#[derive(Clone,Copy,Debug,PartialEq)]
enum Split { None, Quad, Binary(bool), Ternary(bool) }

impl Split {
    fn children(self, r: Rect) -> Vec<Rect> {
        match self {
            Self::None => Vec::new(),
            Self::Quad => (0..4).map(|i| Rect { x:r.x+i%2*(r.w/2),y:r.y+i/2*(r.h/2),w:r.w/2,h:r.h/2 }).collect(),
            Self::Binary(v) | Self::Ternary(v) => {
                let parts: &[(usize,usize)] = if matches!(self,Self::Binary(_)) { &[(0,2),(2,2)] }
                    else { &[(0,1),(1,2),(3,1)] };
                parts.iter().map(|&(at,n)| if v { Rect { x:r.x+at*r.w/4,w:n*r.w/4,..r } }
                    else { Rect { y:r.y+at*r.h/4,h:n*r.h/4,..r } }).collect()
            }
        }
    }
}

impl Coding<'_,'_> {
    fn split(&mut self, r: Rect, node: Node, nb: [Option<Cell>;2]) -> R<Split> {
        let idx = if self.sh.kind != 2 { 2 } else { (node.tree == Tree::Chroma) as usize };
        let rules = Rules { min:1<<self.s.min,part:self.h.partition[idx],sub:self.sub,
            w:self.p.w as usize,h:self.p.h as usize };
        let a = rules.allowed(r,node);
        let [left,up] = nb;
        let hor = a.bt[0] as usize+a.tt[0] as usize;
        let ver = a.bt[1] as usize+a.tt[1] as usize;
        if r.x+r.w <= rules.w && r.y+r.h <= rules.h {
            if hor+ver == 0 && !a.qt { return Ok(Split::None); }
            let set = (hor+ver+2*a.qt as usize-1)/2;
            let ctx = left.is_some_and(|c| (c.h as usize) < r.h) as usize
                +up.is_some_and(|c| (c.w as usize) < r.w) as usize;
            if !self.c.bin(59,ctx+3*set)? { return Ok(Split::None); }
        }
        if hor+ver == 0 { return Ok(Split::Quad); }
        if a.qt {
            let ctx = nb.iter().flatten().filter(|c| c.qt > node.qt).count()+3*(node.qt >= 2) as usize;
            if self.c.bin(60,ctx)? { return Ok(Split::Quad); }
        }
        let vertical = if hor == 0 || ver == 0 { ver != 0 } else {
            let ctx = if ver > hor { 4 } else if ver < hor { 3 }
                else if let (Some(l),Some(u)) = (left,up) {
                    let da = r.w/u.w as usize;
                    let dl = r.h/l.h as usize;
                    if da == dl { 0 } else if da < dl { 1 } else { 2 }
                } else { 0 };
            self.c.bin(61,ctx)?
        };
        let i = vertical as usize;
        let binary = a.bt[i] && (!a.tt[i] || self.c.bin(62,i*2+(node.mtt <= 1) as usize)?);
        Ok(if binary { Split::Binary(vertical) } else { Split::Ternary(vertical) })
    }

    fn group(&mut self, r: Rect, n: Node) {
        let limit = self.h.subdiv[(self.sh.kind != 2) as usize];
        if n.tree != Tree::Chroma && !n.off[0] && n.subdiv <= limit[0] {
            self.qg = (r.x,r.y);
            self.delta = None;
            self.qpred = None;
        }
        if n.tree != Tree::Luma && !n.off[1] && n.subdiv <= limit[1] { self.offsets = None; }
    }

    pub(super) fn root(&mut self, r: Rect, qt: u8) -> R<()> {
        let n = Node { qt,subdiv:2*qt as u32,..Node::default() };
        if self.sh.kind != 2 || !self.s.tools.dual { return self.tree(r,n); }
        if r.w > 64 {
            self.group(r,n);
            for child in Split::Quad.children(r) {
                if child.x < self.p.w as usize && child.y < self.p.h as usize { self.root(child,qt+1)?; }
            }
            Ok(())
        } else {
            self.tree(r,Node { tree:Tree::Luma,..n })?;
            self.tree(r,Node { tree:Tree::Chroma,..n })
        }
    }

    fn tree(&mut self, r: Rect, n: Node) -> R<()> {
        check(r.w >= 4 && r.h >= 4 && n.subdiv <= 10,"invalid VVC tree depth or block size")?;
        let nb = self.neighbours((n.tree == Tree::Chroma) as usize,r);
        let split = self.split(r,n,nb)?;
        self.group(r,n);
        if split == Split::None { return self.unit(r,n,nb); }
        let mut child = Node { middle:None,..n };
        if n.mode == Mode::Any && matches!(self.s.format,1|2) && !(self.s.tools.dual && self.sh.kind == 2) {
            let area = r.w*r.h;
            let binary = matches!(split,Split::Binary(_));
            let direct = binary && area == 32 || !binary && area == 64;
            let signal = self.s.format == 1 && (binary && area == 64 || matches!(split,Split::Ternary(_)) && area == 128)
                || r.w == 8 && split == Split::Binary(true) || r.w == 16 && split == Split::Ternary(true);
            if direct || signal {
                let ctx = nb.iter().flatten().any(|c| c.intra) as usize;
                if direct || self.sh.kind == 2 || self.c.bin(63,ctx)? {
                    child.mode = Mode::Intra;
                    child.tree = Tree::Luma;
                } else { child.mode = Mode::Inter; }
            }
        }
        match split {
            Split::Quad => { child.qt += 1; child.mtt = 0; child.offset = 0; }
            Split::Binary(v) => {
                child.mtt += 1;
                if n.mtt == 0 { child.horizontal = !v; }
                if n.mtt == 1 { child.vertical = v; }
                child.offset += (if v { r.x+r.w > self.p.w as usize } else { r.y+r.h > self.p.h as usize }) as u32;
            }
            Split::Ternary(_) => {
                child.mtt += 1;
                for (off,limit) in child.off.iter_mut().zip(self.h.subdiv[(self.sh.kind != 2) as usize]) {
                    *off |= n.subdiv+2 > limit;
                }
            }
            Split::None => unreachable!(),
        }
        for (i,part) in split.children(r).into_iter().enumerate() {
            if part.x >= self.p.w as usize || part.y >= self.p.h as usize { continue; }
            child.subdiv = n.subdiv+(r.w*r.h).ilog2()-(part.w*part.h).ilog2();
            if let Split::Ternary(v) = split { child.middle = (i == 1).then_some(v); }
            self.tree(part,child)?;
        }
        if n.mode == Mode::Any && child.mode == Mode::Intra {
            self.tree(r,Node { tree:Tree::Chroma,mode:Mode::Intra,offset:0,middle:None,..n })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_of_ternary_excludes_parallel_binary() {
        let rules = Rules { min:4,part:sequence::Partition { qt:3,bt:6,tt:6,depth:3 },sub:(2,2),w:128,h:128 };
        let r = Rect { x:0,y:0,w:32,h:32 };
        let parts = Split::Ternary(true).children(r);
        assert_eq!(parts.iter().map(|v| (v.x,v.w)).collect::<Vec<_>>(),[(0,8),(8,16),(24,8)]);
        let n = Node { middle:Some(true),mtt:1,..Node::default() };
        assert_eq!(rules.allowed(parts[1],n),Allowed { qt:false,bt:[true,false],tt:[true,true] });
    }

    #[test]
    fn partial_ctu_edges() {
        let rules = Rules { min:4,part:sequence::Partition { qt:3,bt:6,tt:6,depth:2 },sub:(2,2),w:72,h:72 };
        let r = Rect { x:64,y:64,w:32,h:32 };
        assert_eq!(rules.allowed(r,Node::default()),Allowed { qt:true,..Allowed::default() });
        assert_eq!(rules.allowed(Rect { y:0,..r },Node::default()).bt,[false,true]);
        assert_eq!(rules.allowed(Rect { x:0,..r },Node::default()).bt,[true,false]);
    }
}
