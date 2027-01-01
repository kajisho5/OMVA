//! Vorbis I §3 codewords and vector lookup, including the 2015 erratum.
use super::{Bits,R,invalid,feature,ilog};

struct Tree {
    nodes: Vec<[i32;2]>,
    free: [Option<(usize,usize)>;33],
}

impl Tree {
    fn new() -> Self {
        let mut free=[None;33];
        free[0]=Some((0,0));
        Self { nodes:vec![[0;2]],free }
    }

    fn add(&mut self, len: usize, symbol: usize) -> R<()> {
        // The deepest available subtree is the leftmost one with room
        // for this code. Splitting it exposes one right sibling per depth.
        let depth=(0..=len).rev().find(|&i| self.free[i].is_some())
            .ok_or_else(|| invalid(&format!("overspecified codebook at entry {symbol}")))?;
        let (mut node,mut side)=self.free[depth].take().ok_or_else(|| invalid("codebook slot"))?;
        for level in depth+1..=len {
            let child=self.nodes.len();
            self.nodes[node][side]=child as i32;
            self.nodes.push([0;2]);
            self.free[level]=Some((child,1));
            node=child;
            side=0;
        }
        self.nodes[node][side]=-1-symbol as i32;
        Ok(())
    }

    fn finish(mut self) -> R<Vec<[i32;2]>> {
        if self.nodes.len()==2 && self.nodes[1][0]<0 && self.nodes[1][1]==0 {
            self.nodes[1][1]=self.nodes[1][0];
        } else if self.free.iter().any(Option::is_some) {
            return Err(invalid("underspecified codebook"));
        }
        Ok(self.nodes)
    }
}

pub(super) struct Book {
    pub dim: usize,
    pub entries: usize,
    nodes: Vec<[i32;2]>,
    values: Vec<f64>,
    lattice: bool,
    sequence: bool,
}

fn lattice(entries: usize, dim: usize) -> usize {
    let (mut lo,mut hi)=(1,entries+1);
    while hi-lo>1 {
        let mid=(lo+hi)/2;
        if mid.checked_pow(dim as u32).is_some_and(|v| v<=entries) { lo=mid; }
        else { hi=mid; }
    }
    lo
}

fn unpack(v: usize) -> f64 {
    let mantissa=(v&0x1fffff) as f64;
    let scale=f64::from_bits((((v>>21)&1023) as u64+235)<<52);
    if v>>31!=0 {-mantissa*scale} else {mantissa*scale}
}

impl Book {
    pub fn read(b: &mut Bits, budget: &mut usize) -> R<Self> {
        b.expect(24,0x564342)?;
        let dim=b.get(16)?;
        let entries=b.get(24)?;
        if dim==0 || entries==0 { return Err(invalid(&format!("empty codebook at bit {}",b.pos))); }
        *budget=budget.checked_sub(entries).ok_or_else(|| feature("setup codebook entry limit"))?;
        let mut tree=Tree::new();
        if b.flag()? {
            let mut len=b.get(5)?+1;
            let mut first=0;
            while first<entries {
                if len>32 { return Err(invalid("ordered code length exceeds 32 bits")); }
                let count=b.get(ilog(entries-first))?;
                if count>entries-first { return Err(invalid("ordered codeword count exceeds entries")); }
                for i in first..first+count { tree.add(len,i)?; }
                first+=count;
                len+=1;
            }
        } else {
            let sparse=b.flag()?;
            for i in 0..entries {
                if !sparse || b.flag()? { tree.add(b.get(5)?+1,i)?; }
            }
        }
        let nodes=tree.finish()?;
        let kind=b.get(4)?;
        if kind>2 { return Err(invalid(&format!("lookup type {kind} at bit {}",b.pos-4))); }
        let mut values=Vec::new();
        let mut sequence=false;
        if kind!=0 {
            let min=unpack(b.get(32)?);
            let delta=unpack(b.get(32)?);
            let width=b.get(4)?+1;
            sequence=b.flag()?;
            let count=if kind==1 { lattice(entries,dim) } else {
                entries.checked_mul(dim).ok_or_else(|| feature("lookup table size"))?
            };
            *budget=budget.checked_sub(count).ok_or_else(|| feature("setup lookup value limit"))?;
            for _ in 0..count { values.push(min+delta*b.get(width)? as f64); }
        }
        Ok(Self { dim,entries,nodes,values,lattice:kind==1,sequence })
    }

    pub fn scalar(&self, b: &mut Bits) -> R<usize> {
        let mut node=1;
        loop {
            let child=self.nodes[node][b.get(1)?];
            if child<0 { return Ok((-child-1) as usize); }
            node=child as usize;
        }
    }

    pub fn has_lookup(&self) -> bool { !self.values.is_empty() }

    pub fn vector(&self, b: &mut Bits, take: usize, mut emit: impl FnMut(usize,f64)) -> R<()> {
        if !self.has_lookup() { return Err(invalid("scalar codebook in vector context")); }
        let mut index=self.scalar(b)?;
        let mut last=0.0;
        for i in 0..self.dim.min(take) {
            let offset=if self.lattice {
                let j=index%self.values.len();
                index/=self.values.len();
                j
            } else { index*self.dim+i };
            let value=self.values[offset]+last;
            emit(i,value);
            if self.sequence { last=value; }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(lengths: &[usize]) -> R<Book> {
        let mut t=Tree::new();
        for (i,&n) in lengths.iter().enumerate() {
            if n!=0 { t.add(n,i)?; }
        }
        Ok(Book { dim:2,entries:lengths.len(),nodes:t.finish()?,values:vec![1.,4.,9.],lattice:true,sequence:true })
    }

    #[test]
    fn assignments() {
        let book=make(&[2,4,4,4,4,2,3,3]).unwrap();
        for (i,word) in [0,2,10,6,14,1,3,7].iter().enumerate() {
            assert_eq!(book.scalar(&mut Bits::new(&[*word])).unwrap(),i);
        }
        let mut got=[0.0;2];
        book.vector(&mut Bits::new(&[1]),2,|i,v| got[i]=v).unwrap();
        assert_eq!(got,[9.0,13.0]);
    }

    #[test]
    fn single_entry() {
        for bad in [&[0,2][..],&[1,1,1],&[0],&[2,2,2]] { assert!(make(bad).is_err()); }
        let book=make(&[0,1,0]).unwrap();
        let mut b=Bits::new(&[2]);
        for _ in 0..2 { assert_eq!(book.scalar(&mut b).unwrap(),1); }
        assert_eq!(b.pos,2);
    }

    #[test]
    fn numbers() {
        assert_eq!(lattice(999,3),9);
        assert_eq!(lattice(1000,3),10);
        assert_eq!(lattice(65536,65535),1);
        assert_eq!(unpack((787<<21)+5),2.5);
        assert_eq!(unpack((1<<31)+(788<<21)+3),-3.0);
    }
}

#[cfg(test)]
pub(super) fn test_book(values: Vec<f64>) -> Book {
    Book { dim:values.len(),entries:1,nodes:vec![[0;2],[-1,-1]],values,lattice:false,sequence:false }
}
