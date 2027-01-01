//! Frequency envelopes (§§6 and 7).
use super::{Bits,R,book::Book,invalid};

struct Class {
    dim: usize,
    bits: usize,
    master: usize,
    books: Vec<Option<usize>>,
}

pub(super) struct Lines {
    partitions: Vec<usize>,
    classes: Vec<Class>,
    multiplier: usize,
    x: Vec<usize>,
    order: Vec<usize>,
    neighbors: Vec<(usize,usize)>,
}

pub(super) struct Lsp {
    order: usize,
    rate: usize,
    bark: usize,
    bits: usize,
    offset: usize,
    books: Vec<usize>,
}

pub(super) enum Floor {
    Zero(Lsp),
    One(Lines),
}

impl Floor {
    pub fn read(b: &mut Bits, books: &[Book]) -> R<Self> {
        match b.get(16)? {
            0 => {
                let (order,rate,bark,bits,offset)=(b.get(8)?,b.get(16)?,b.get(16)?,b.get(6)?,b.get(8)?);
                if order==0 || rate==0 || bark==0 { return Err(invalid("zero floor 0 order, rate or Bark size")); }
                let mut list=Vec::new();
                for _ in 0..=b.get(4)? {
                    let i=b.index(8,books.len())?;
                    if !books[i].has_lookup() { return Err(invalid("floor 0 requires vector lookup")); }
                    list.push(i);
                }
                Ok(Self::Zero(Lsp { order,rate,bark,bits,offset,books:list }))
            }
            1 => {
                let mut partitions=Vec::new();
                for _ in 0..b.get(5)? { partitions.push(b.get(4)?); }
                let mut classes=Vec::new();
                for _ in 0..partitions.iter().max().map_or(0,|x| x+1) {
                    let dim=b.get(3)?+1;
                    let bits=b.get(2)?;
                    let master=if bits==0 {0} else {b.index(8,books.len())?};
                    let mut list=Vec::new();
                    for _ in 0..1<<bits { list.push(b.index(8,books.len()+1)?.checked_sub(1)); }
                    classes.push(Class { dim,bits,master,books:list });
                }
                let multiplier=b.get(2)?+1;
                let width=b.get(4)?;
                let mut x=vec![0,1<<width];
                let mut neighbors=Vec::new();
                for &p in &partitions {
                    for _ in 0..classes[p].dim {
                        let v=b.get(width)?;
                        if x.len()>=65 || x.contains(&v) { return Err(invalid(&format!("floor 1 point {} at {v}",x.len()))); }
                        let (mut lo,mut hi)=(0,1);
                        for (i,&t) in x.iter().enumerate() {
                            if t<v && t>x[lo] { lo=i; }
                            if t>v && t<x[hi] { hi=i; }
                        }
                        neighbors.push((lo,hi));
                        x.push(v);
                    }
                }
                let mut order: Vec<_>=(0..x.len()).collect();
                order.sort_unstable_by_key(|&i| x[i]);
                Ok(Self::One(Lines { partitions,classes,multiplier,x,order,neighbors }))
            }
            kind => Err(invalid(&format!("floor type {kind}"))),
        }
    }
}
