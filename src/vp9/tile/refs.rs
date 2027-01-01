//! Reference selection (§§6.4.17 and 9.3.2). The contexts are
//! symmetric in the two neighbors. Order missing, intra, single,
//! compound so each mixed case needs to be considered just once.
use super::*;

#[derive(Clone,Copy)]
pub(super) struct Neighbors {
    a: [u8;2],
    b: [u8;2],
    count: usize,
}

impl Neighbors {
    pub fn new(up: Option<Info>, left: Option<Info>) -> Self {
        let count = up.is_some() as usize+left.is_some() as usize;
        let mut a = up.unwrap_or_default().refs;
        let mut b = left.unwrap_or_default().refs;
        let rank = |v:[u8;2]| (v[0] != 0) as u8+(v[1] != 0) as u8;
        if rank(a) > rank(b) { std::mem::swap(&mut a,&mut b); }
        Self { a,b,count }
    }

    pub fn intra(self) -> usize {
        match self.count {
            0 => 0,
            1 => 2*(self.b[0] == 0) as usize,
            _ if self.b[0] == 0 => 3,
            _ => (self.a[0] == 0) as usize,
        }
    }

    fn compound(self, fixed: u8) -> usize {
        let Self { a,b,count } = self;
        match count {
            0 => 1,
            1 if b[1] != 0 => 3,
            1 => (b[0] == fixed) as usize,
            _ if a[1] != 0 => 4,
            _ if b[1] != 0 => 2+(a[0] == 0 || a[0] == fixed) as usize,
            _ => ((a[0] == fixed) ^ (b[0] == fixed)) as usize,
        }
    }

    fn variable(self, index: usize, [first,last]: [u8;2], fixed: u8) -> usize {
        let Self { a,b,count } = self;
        let get = |v:[u8;2]| if v[1] == 0 { v[0] } else { v[index] };
        let (u,v) = (get(a),get(b));
        if v == 0 { return 2; }
        if count == 1 { return (3+(b[1] != 0) as usize)*(v != last) as usize; }
        if u == 0 { return 1+2*(v != last) as usize; }
        if u == last && v == last { return 0; }
        if b[1] == 0 {
            if (u,v) == (fixed,first) || (v,u) == (fixed,first) { 4 }
            else if u == v { 3 } else { 1 }
        } else if a[1] != 0 {
            if u == v { 4 } else { 2 }
        } else if v == last { 1 } else if u == last { 2 } else { 4 }
    }

    fn last(self) -> usize {
        let Self { a,b,.. } = self;
        let (x,y) = (a.contains(&1) as usize,b.contains(&1) as usize);
        if b[0] == 0 { 2 }
        else if a[0] == 0 { if b[1] == 0 { 4*y } else { 1+y } }
        else if b[1] == 0 { 2*(x+y) }
        else if a[1] == 0 { 3*x+y }
        else { 1+(x|y) }
    }

    fn golden(self) -> usize {
        let Self { a,b,count } = self;
        let (x,y) = (a.contains(&2) as usize,b.contains(&2) as usize);
        if b[0] == 0 { return 2; }
        if count == 1 {
            return if b[1] != 0 { 3*y } else if b[0] == 1 { 2 } else { 4*y };
        }
        if b[1] == 0 {
            if a[0] <= 1 { if b[0] == 1 { 3 } else { 4*y } }
            else if b[0] == 1 { 4*x } else { 2*(x+y) }
        } else if a[1] != 0 {
            if a == b { 3*x } else { 2 }
        } else if a[0] <= 1 { 1+2*y } else { 3*x+y }
    }

    pub fn read(self, h: &Header, r: &mut Bool, m: &mut Model) -> R<[u8;2]> {
        let compound = m.reference == 1 ||
            m.reference == 2 && m.bit(r,COMP_MODE+self.compound(m.fixed))?;
        if compound {
            let i = h.bias[m.fixed as usize] as usize;
            let ctx = self.variable(1-i,m.variable,m.fixed);
            let j = m.bit(r,COMP_REF+ctx)? as usize;
            let mut refs = [m.fixed;2];
            refs[1-i] = m.variable[j];
            Ok(refs)
        } else if m.bit(r,SINGLE_REF+2*self.last())? {
            Ok([2+m.bit(r,SINGLE_REF+2*self.golden()+1)? as u8,0])
        } else { Ok([1,0]) }
    }
}

#[test]
fn mixed_neighbors() {
    let info = |refs| Some(Info { refs,..Info::default() });
    for (a,b) in [([1,0],[2,3]),([2,3],[1,0])] {
        let n = Neighbors::new(info(a),info(b));
        assert_eq!((n.intra(),n.last(),n.golden(),n.compound(3)),(0,3,3,2));
        assert_eq!(n.variable(0,[1,2],3),1);
    }
    let n = Neighbors::new(None,info([1,0]));
    assert_eq!((n.intra(),n.last(),n.golden(),n.compound(3)),(0,4,2,0));
    assert_eq!(Neighbors::new(info([0,0]),info([1,0])).golden(),3);
}
