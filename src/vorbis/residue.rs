//! Spectral residue configurations and passes (§8).
use super::{Bits,R,invalid,book::Book};

pub(super) struct Residue {
    kind: usize,
    begin: usize,
    end: usize,
    size: usize,
    master: usize,
    passes: Vec<[Option<usize>;8]>,
}

impl Residue {
    pub fn read(b: &mut Bits, books: &[Book]) -> R<Self> {
        let kind=b.index(16,3)?;
        let (begin,end,size)=(b.get(24)?,b.get(24)?,b.get(24)?+1);
        if begin>end { return Err(invalid("inverted residue interval")); }
        let count=b.get(6)?+1;
        let master=b.index(8,books.len())?;
        let book=&books[master];
        if count.checked_pow(book.dim as u32).is_none_or(|n| n>book.entries) {
            return Err(invalid(&format!("residue classbook {master} has too few entries")));
        }
        let mut masks=Vec::new();
        for _ in 0..count {
            let low=b.get(3)?;
            masks.push(low+if b.flag()? {b.get(5)?<<3} else {0});
        }
        let mut passes=vec![[None;8];count];
        for (row,mask) in passes.iter_mut().zip(masks) {
            for (i,slot) in row.iter_mut().enumerate() {
                if mask&(1<<i)!=0 {
                    let index=b.index(8,books.len())?;
                    if !books[index].has_lookup() || size%books[index].dim!=0 {
                        return Err(invalid(&format!("residue partition {size}, incompatible codebook {index}")));
                    }
                    *slot=Some(index);
                }
            }
        }
        Ok(Self { kind,begin,end,size,master,passes })
    }
}
