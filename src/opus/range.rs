//! RFC 6716 §4.1. Range bytes grow from the front, raw bits from the back.
use super::{invalid, R};

pub(super) struct Range<'a> {
    data: &'a [u8],
    offset: usize,
    raw: usize,
    pub rng: u32,
    val: u32,
}

impl<'a> Range<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut r = Self { data, offset: 0, raw: 0, rng: 128,
            val: 127 - u32::from(data.first().copied().unwrap_or(0) >> 1) };
        r.normalize();
        r
    }

    fn normalize(&mut self) {
        while self.rng <= 1<<23 {
            let v = self.data.get(self.offset).copied().unwrap_or(0);
            self.offset += 1;
            let w = self.data.get(self.offset).copied().unwrap_or(0);
            let sym = (v << 7) | (w >> 1);
            self.val = ((self.val << 8) | u32::from(!sym)) & 0x7fffffff;
            self.rng <<= 8;
        }
    }

    fn update(&mut self, lo: u32, hi: u32, total: u32, unit: u32) {
        self.val -= (total-hi)*unit;
        self.rng = if lo == 0 { self.rng-(total-hi)*unit } else { (hi-lo)*unit };
        self.normalize();
    }

    pub fn symbol(&mut self, pdf: &[u8]) -> usize {
        let unit = self.rng >> 8;
        let value = 255-(self.val/unit).min(255);
        let mut lo = 0;
        for (i,&f) in pdf.iter().enumerate() {
            let hi = lo+u32::from(f);
            if hi > value {
                self.update(lo,hi,256,unit);
                return i;
            }
            lo = hi;
        }
        unreachable!("internal PDF must sum to 256")
    }

    pub fn bit(&mut self, logp: u32) -> bool {
        let split = self.rng >> logp;
        let one = self.val < split;
        if one { self.rng = split; } else { self.val -= split; self.rng -= split; }
        self.normalize();
        one
    }

    pub fn uint(&mut self, total: u32) -> R<u32> {
        if total <= 1 { return Ok(0); }
        let bits = (32-(total-1).leading_zeros()).saturating_sub(8);
        let count = ((total-1)>>bits)+1;
        let unit = self.rng/count;
        let high = count-1-(self.val/unit).min(count-1);
        self.update(high,high+1,count,unit);
        let n = (high << bits) | self.raw_bits(bits)?;
        if n >= total { return Err(invalid("uniform integer exceeds range")); }
        Ok(n)
    }

    pub fn raw_bits(&mut self, n: u32) -> R<u32> {
        if self.raw + n as usize > self.data.len()*8 { return Err(invalid("raw bits exceed frame")); }
        let mut v = 0;
        for i in 0..n {
            let b = self.data[self.data.len()-1-self.raw/8];
            v |= u32::from(b >> (self.raw%8) & 1) << i;
            self.raw += 1;
        }
        Ok(v)
    }

    // RFC 6716 section 4.1.6.2, three fractional digits of log2(rng).
    pub fn eighths(&self) -> usize {
        let mut lg = 32-self.rng.leading_zeros();
        let mut q = self.rng>>(lg-16);
        for _ in 0..3 {
            q = (q*q)>>15;
            let bit = q>>16;
            lg = 2*lg+bit;
            q >>= bit;
        }
        (self.offset*8+9+self.raw)*8-lg as usize
    }

    pub fn tell(&self) -> usize {
        self.offset*8 + 9 + self.raw - (32-self.rng.leading_zeros()) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ends() {
        let mut r = Range::new(&[0x80,0x1b]);
        assert_eq!((r.val,r.rng,r.tell()),(0x3ff27fff,0x80000000,1));
        assert!(r.bit(1));
        assert_eq!(r.symbol(&[128,128]),0);
        assert_eq!(r.raw_bits(5).unwrap(),27);
        assert_eq!(r.raw_bits(6).unwrap(),0);
        assert_eq!(r.tell(),14);
        assert!(r.raw_bits(6).is_err());
    }

    #[test]
    fn padding_and_uniform() {
        let mut r = Range::new(&[]);
        assert_eq!(r.uint(7).unwrap(),0);
        for _ in 0..32 { assert!(!r.bit(1)); }
        assert_eq!(r.uint(128).unwrap(),0);
    }
}
