//! Vorbis I sections 3–8. To time a packet we need the block flag for
//! its mode. Walk the setup once without expanding any vector tables.
use super::{bad,R};

struct Bits<'a>(&'a [u8],usize);

fn width(x:usize) -> usize { (usize::BITS-x.leading_zeros()) as usize }

impl Bits<'_> {
    fn skip(&mut self,n:usize) -> R<()> {
        if n>self.0.len()*8-self.1 { return Err(bad("truncated Vorbis setup")); }
        self.1 += n;
        Ok(())
    }

    fn read(&mut self,n:usize) -> R<usize> {
        let at = self.1;
        self.skip(n)?;
        Ok((at..self.1).enumerate().fold(0,|v,(i,k)| v|(usize::from(self.0[k/8]>>(k%8)&1)<<i)))
    }

    fn book(&mut self) -> R<()> {
        if self.read(24)?!=0x564342 { return Err(bad("missing Vorbis codebook sync")); }
        let dimensions = self.read(16)?;
        let n = self.read(24)?;
        if dimensions==0 || n==0 { return Err(bad("empty Vorbis codebook")); }
        if self.read(1)?!=0 {
            let mut left = n;
            for _ in self.read(5)?..32 {
                let count = self.read(width(left))?;
                left = left.checked_sub(count).ok_or_else(|| bad("Vorbis length count exceeds book"))?;
                if left==0 { break; }
            }
            if left!=0 { return Err(bad("Vorbis codeword exceeds 32 bits")); }
        } else if self.read(1)?==0 {
            self.skip(5*n)?;
        } else {
            for _ in 0..n { if self.read(1)?!=0 { self.skip(5)?; } }
        }
        let kind = self.read(4)?;
        if kind==0 { return Ok(()); }
        if kind>2 { return Err(bad("invalid Vorbis lookup type")); }
        self.skip(64)?;
        let bits = self.read(4)?+1;
        self.skip(1)?;
        let values = if kind==1 {
            let (mut lo,mut hi) = (1usize,n+1);
            while hi-lo>1 {
                let mid = (lo+hi)/2;
                if mid.checked_pow(dimensions as u32).is_some_and(|v| v<=n) { lo=mid; } else { hi=mid; }
            }
            lo
        } else { n.checked_mul(dimensions).ok_or_else(|| bad("Vorbis lookup overflow"))? };
        self.skip(values.checked_mul(bits).ok_or_else(|| bad("Vorbis lookup size overflow"))?)
    }

    fn floor(&mut self) -> R<()> {
        match self.read(16)? {
            0=>{
                self.skip(54)?;
                let n = self.read(4)?+1;
                self.skip(8*n)
            }
            1=>{
                let mut classes = vec![];
                for _ in 0..self.read(5)? { classes.push(self.read(4)?); }
                let mut sizes = [0;16];
                for size in sizes.iter_mut().take(classes.iter().max().map_or(0,|x| x+1)) {
                    *size = self.read(3)?+1;
                    let subs = self.read(2)?;
                    self.skip(if subs==0 { 8 } else { 8+(8<<subs) })?;
                }
                self.skip(2)?;
                let bits = self.read(4)?;
                self.skip(bits*classes.iter().map(|&i| sizes[i]).sum::<usize>())
            }
            _=>Err(bad("invalid Vorbis floor type")),
        }
    }
}

pub(super) fn modes(setup:&[u8],channels:usize,blocks:u8) -> R<Vec<u32>> {
    let (small,large) = (blocks&15,blocks>>4);
    if small<6 || large>13 || small>large { return Err(bad("invalid Vorbis block sizes")); }
    let mut b = Bits(setup,0);
    for _ in 0..=b.read(8)? { b.book()?; }
    for _ in 0..=b.read(6)? {
        if b.read(16)?!=0 { return Err(bad("invalid Vorbis time transform")); }
    }
    let floors = b.read(6)?+1;
    for _ in 0..floors { b.floor()?; }
    let residues = b.read(6)?+1;
    for _ in 0..residues {
        if b.read(16)?>2 { return Err(bad("invalid Vorbis residue type")); }
        b.skip(72)?;
        let classes = b.read(6)?+1;
        b.skip(8)?;
        let mut books = 0;
        for _ in 0..classes {
            books += b.read(3)?.count_ones();
            if b.read(1)?!=0 { books += b.read(5)?.count_ones(); }
        }
        b.skip(books as usize*8)?;
    }
    let maps = b.read(6)?+1;
    for _ in 0..maps {
        if b.read(16)?!=0 { return Err(bad("invalid Vorbis mapping")); }
        let n = if b.read(1)?==0 {1} else {b.read(4)?+1};
        if b.read(1)?!=0 {
            let k = width(channels-1);
            for _ in 0..=b.read(8)? {
                let (a,c) = (b.read(k)?,b.read(k)?);
                if a==c || a>=channels || c>=channels { return Err(bad("invalid coupled channels")); }
            }
        }
        if b.read(2)?!=0 { return Err(bad("reserved Vorbis mapping bits")); }
        if n>1 {
            for _ in 0..channels { if b.read(4)?>=n { return Err(bad("Vorbis submap out of range")); } }
        }
        for _ in 0..n {
            b.skip(8)?;
            if b.read(8)?>=floors || b.read(8)?>=residues { return Err(bad("invalid Vorbis submap")); }
        }
    }
    let mut modes = vec![];
    for _ in 0..=b.read(6)? {
        modes.push(1<<if b.read(1)?==0 {small} else {large});
        if b.read(32)?!=0 || b.read(8)?>=maps { return Err(bad("invalid Vorbis mode")); }
    }
    if b.read(1)?==0 { return Err(bad("missing Vorbis framing bit")); }
    Ok(modes)
}

pub(super) fn duration(first:u8,modes:&[u32],previous:&mut u32) -> R<u32> {
    if first&1!=0 { return Err(bad("Vorbis header among audio packets")); }
    let i = usize::from(first>>1)&((1<<width(modes.len()-1))-1);
    let block = *modes.get(i).ok_or_else(|| bad("unknown Vorbis mode"))?;
    let n = if *previous==0 { block/2 } else { (*previous+block)/4 };
    *previous = block;
    Ok(n)
}
