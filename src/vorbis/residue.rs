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

impl Residue {
    fn decode(&self, b: &mut Bits, books: &[Book], channels: &[usize],
              active: &[bool], out: &mut [Vec<f64>]) -> R<()> {
        if !channels.iter().any(|&c| active[c]) { return Ok(()); }
        let merged=self.kind==2;
        let width=out[0].len()*if merged {channels.len()} else {1};
        let partitions=(self.end.min(width)-self.begin.min(width))/self.size;
        let rows=if merged {1} else {channels.len()};
        let mut classes=vec![vec![0;partitions];rows];
        let master=&books[self.master];
        for pass in 0..8 {
            for start in (0..partitions).step_by(master.dim) {
                let end=partitions.min(start+master.dim);
                if pass==0 {
                    for (j,row) in classes.iter_mut().enumerate() {
                        if !merged && !active[channels[j]] { continue; }
                        let mut word=master.scalar(b)?;
                        // Take the high digits even in the final partial group.
                        for i in (0..master.dim).rev() {
                            if start+i<end { row[start+i]=word%self.passes.len(); }
                            word/=self.passes.len();
                        }
                    }
                }
                for k in start..end {
                    for (j,row) in classes.iter().enumerate() {
                        if !merged && !active[channels[j]] { continue; }
                        let Some(id)=self.passes[row[k]][pass] else { continue };
                        let book=&books[id];
                        let base=self.begin+k*self.size;
                        let vectors=self.size/book.dim;
                        for i in 0..vectors {
                            book.vector(b,book.dim,|d,value| {
                                let at=base+if self.kind==0 {i+d*vectors} else {i*book.dim+d};
                                if merged {
                                    out[channels[at%channels.len()]][at/channels.len()]+=value;
                                } else { out[channels[j]][at]+=value; }
                            })?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn uncouple(m: f64, a: f64) -> (f64,f64) {
    let delta=if m>0.0 {a} else {-a};
    if a>0.0 {(m,m-delta)} else {(m+delta,m)}
}

impl super::Setup {
    pub(super) fn spectrum(&self, b: &mut Bits, mapping: usize, n: usize) -> R<Vec<Vec<f64>>> {
        let m=&self.maps[mapping];
        let mut out=vec![vec![0.0;n];self.channels];
        let mut curves=Vec::new();
        let mut active=Vec::new();
        for &sub in &m.mux {
            let f=&self.floors[m.submaps[sub].0];
            let curve=f.decode(b,&self.books,n)?;
            // §4.3.2 discards all channels on a short floor packet.
            if b.ended { return Ok(out); }
            active.push(curve.is_some());
            curves.push(curve);
        }
        for &(x,y) in &m.pairs {
            if active[x] || active[y] { active[x]=true; active[y]=true; }
        }
        for (i,&(_,index)) in m.submaps.iter().enumerate() {
            let channels: Vec<_>=(0..self.channels).filter(|&c| m.mux[c]==i).collect();
            if let Err(e)=self.residues[index].decode(b,&self.books,&channels,&active,&mut out) {
                // §8.6.2 keeps the coefficients read before packet exhaustion.
                if b.ended { break; }
                return Err(e);
            }
        }
        for &(x,y) in m.pairs.iter().rev() {
            for i in 0..n {
                let (u,v)=uncouple(out[x][i],out[y][i]);
                out[x][i]=u;
                out[y][i]=v;
            }
        }
        for (plane,curve) in out.iter_mut().zip(curves) {
            if let Some(c)=curve {
                for (v,f) in plane.iter_mut().zip(c) { *v*=f; }
            } else { plane.fill(0.0); }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polar() {
        assert_eq!(uncouple(3.,1.),(3.,2.));
        assert_eq!(uncouple(3.,-1.),(2.,3.));
        assert_eq!(uncouple(-3.,1.),(-3.,-2.));
        assert_eq!(uncouple(-3.,-1.),(-2.,-3.));
        assert_eq!(uncouple(0.,2.),(0.,2.));
    }

    #[test]
    fn layouts() {
        let books=[crate::vorbis::book::test_book(vec![1.0,2.0])];
        let mut passes=[None;8];
        passes[0]=Some(0);
        for kind in 0..=2 {
            let cfg=Residue { kind,begin:0,end:4,size:4,master:0,passes:vec![passes] };
            let mut out=vec![vec![0.0;4];2];
            let mut b=Bits::new(&[0]);
            cfg.decode(&mut b,&books,&[0,1],&[true,false],&mut out).unwrap();
            assert_eq!(b.pos,3);
            assert_eq!(out[0],[[1.,1.,2.,2.],[1.,2.,1.,2.],[1.,1.,0.,0.]][kind]);
            assert_eq!(out[1],if kind==2 {[2.,2.,0.,0.]} else {[0.;4]});
            if kind==2 {
                let mut b=Bits::new(&[0]);
                let mut other=vec![vec![0.0;4];2];
                cfg.decode(&mut b,&books,&[0,1],&[false,true],&mut other).unwrap();
                assert_eq!(b.pos,3);
                assert_eq!(other,out);
            }
        }
    }
}
