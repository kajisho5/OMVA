use super::{bad,no,R};

// A bounded code block has an infinite suffix of ones (Annex A.4).
// Keep this distinct from actual end of input in a header.
pub(super) struct Input<'a> {
    pub data:&'a [u8],pub pos:usize,end:usize,bounded:bool,
}
impl<'a> Input<'a> {
    pub fn new(data:&'a [u8]) -> Self { Self {data,pos:0,end:data.len().saturating_mul(8),bounded:false} }
    pub fn left(&self) -> usize { self.end-self.pos }
    pub fn align(&mut self) -> R<()> {
        let n = (8-self.pos%8)%8;
        self.take(n)?;
        Ok(())
    }
    pub fn flag(&mut self) -> R<bool> {
        if self.pos==self.end {
            if self.bounded { return Ok(true); }
            return Err(bad("truncated VC-2 field"));
        }
        let bit = self.data[self.pos/8]&(128>>(self.pos%8));
        self.pos+=1;
        Ok(bit!=0)
    }
    pub fn literal(&mut self,n:usize) -> R<usize> {
        let mut v = 0;
        for _ in 0..n { v = 2*v+usize::from(self.flag()?); }
        Ok(v)
    }
    pub fn uint(&mut self) -> R<usize> {
        let mut n = 1u64;
        while !self.flag()? {
            if n>=1<<32 { return Err(no("VC-2 integer exceeds 32 bits")); }
            n = n*2+u64::from(self.flag()?);
        }
        if n>1<<32 { return Err(no("VC-2 value outside 32 bits")); }
        Ok((n-1) as usize)
    }
    pub fn signed(&mut self) -> R<i32> {
        let x = i32::try_from(self.uint()?).map_err(|_| bad("VC-2 coefficient overflow"))?;
        Ok(if x!=0 && self.flag()? {-x} else {x})
    }
    pub fn take(&mut self,n:usize) -> R<Self> {
        if n>self.left() { return Err(bad("VC-2 substream exceeds input")); }
        let pos = self.pos;
        self.pos+=n;
        Ok(Self {data:self.data,pos,end:self.pos,bounded:true})
    }
    pub fn bytes(&mut self,n:usize) -> R<&'a [u8]> {
        if self.pos%8!=0 || n>self.left()/8 { return Err(bad("misaligned or truncated VC-2 data")); }
        let i = self.pos/8;
        self.pos+=n*8;
        Ok(&self.data[i..i+n])
    }
}
#[derive(Default)]
pub(super) struct Output { pub data:Vec<u8>,pub len:usize }
impl Output {
    pub fn bit(&mut self,one:bool) {
        if self.len%8==0 { self.data.push(0); }
        if one { self.data[self.len/8]|=128>>(self.len%8); }
        self.len+=1;
    }
    pub fn put(&mut self,n:usize,v:usize) {
        for k in (0..n).rev() { self.bit((v>>k)&1!=0); }
    }
    pub fn uint(&mut self,n:usize) {
        let v = n as u64+1;
        for bit in (0..v.ilog2()).rev() {
            self.bit(false);
            self.bit(v&(1<<bit)!=0);
        }
        self.bit(true);
    }
    pub fn signed(&mut self,x:i32) {
        self.uint(x.unsigned_abs() as usize);
        if x!=0 { self.bit(x<0); }
    }
    pub fn append(&mut self,other:&Self) {
        for i in 0..other.len { self.bit(other.data[i/8]&(128>>(i%8))!=0); }
    }
    pub fn align(&mut self) { self.len = 8*self.data.len(); }
    pub fn extend(&mut self,p:&[u8]) {
        self.align();
        self.len+=p.len()*8;
        self.data.extend(p);
    }
}
