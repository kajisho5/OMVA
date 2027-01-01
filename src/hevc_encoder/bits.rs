//! RBSP and Annex B byte stream output (§§7.3.1, 7.3.2, 9.2 and B.1).
#[derive(Default)]
pub(super) struct Bits {
    pub bytes: Vec<u8>,
    left: u32,
}

impl Bits {
    pub fn put(&mut self, mut n: u32, value: u32) {
        while n > 0 {
            if self.left == 0 { self.bytes.push(0); self.left = 8; }
            let take = self.left.min(n);
            self.left -= take;
            n -= take;
            let part = (value>>n)&((1<<take)-1);
            *self.bytes.last_mut().unwrap() |= (part<<self.left) as u8;
        }
    }

    pub fn flag(&mut self, v: bool) { self.put(1,v as u32); }

    pub fn ue(&mut self, v: u32) {
        let n = (v+1).ilog2();
        self.put(n,0);
        self.put(n+1,v+1);
    }

    pub fn align(&mut self) { self.left = 0; }
    pub fn end(&mut self) { self.flag(true); self.align(); }

    pub fn nal(self, out: &mut Vec<u8>, kind: u8) {
        out.extend([0,0,0,1,kind<<1,1]);
        let mut zeros = 0;
        for b in self.bytes {
            if zeros == 2 && b < 4 { out.push(3); zeros = 0; }
            out.push(b);
            zeros = if b == 0 { zeros+1 } else { 0 };
        }
        if zeros > 0 { out.push(3); }
    }
}

#[test]
fn golomb_and_stop_bit() {
    let mut b = Bits::default();
    for v in [0,1,2,3,4] { b.ue(v); }
    b.end();
    assert_eq!(b.bytes,[0xa6,0x42,0xc0]);
}

#[test]
fn prevention_only_after_two_zeros() {
    let mut b = Bits::default();
    b.bytes.extend([0,0,0,0,1,0,0,2,0,0,3,0,0,4]);
    let mut out = Vec::new();
    b.nal(&mut out,32);
    assert_eq!(out,[0,0,0,1,64,1,0,0,3,0,0,3,1,0,0,3,2,0,0,3,3,0,0,4]);
}

impl Bits {
    pub fn mark(&self) -> (usize,u8,u32) {
        (self.bytes.len(),self.bytes.last().copied().unwrap_or(0),self.left)
    }

    pub fn rewind(&mut self, (size,last,left): (usize,u8,u32)) {
        self.bytes.truncate(size);
        if let Some(b) = self.bytes.last_mut() { *b = last; }
        self.left = left;
    }
}

impl Bits {
    pub fn len(&self) -> usize { self.bytes.len()*8-self.left as usize }
}
