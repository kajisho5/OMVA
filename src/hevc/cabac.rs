//! Context-adaptive binary arithmetic decoding (§9.3).
use super::{require, Bits, R};
use super::tables::*;

#[derive(Clone)]
pub struct Contexts {
    state: [u8; COUNT],
    pub rice: [u32; 4],
}

impl Contexts {
    pub fn new(init: usize, qp: i32) -> Self {
        let state = INIT[init].map(|value| {
            let m = (value >> 4) as i32 * 5 - 45;
            let n = (value & 15) as i32 * 8 - 16;
            let pre = (((m * qp.clamp(0, 51)) >> 4) + n).clamp(1, 126) as u8;
            if pre < 64 { (63 - pre) * 2 } else { (pre - 64) * 2 + 1 }
        });
        Self { state, rice: [0; 4] }
    }
}

pub struct Cabac<'a> {
    pub bits: Bits<'a>,
    pub contexts: Contexts,
    range: u32,
    offset: u32,
}

impl<'a> Cabac<'a> {
    pub fn new(bytes: &'a [u8], contexts: Contexts) -> R<Self> {
        let mut c = Self { bits: Bits::new(bytes)?, contexts, range: 0, offset: 0 };
        c.restart()?;
        Ok(c)
    }

    pub fn restart(&mut self) -> R<()> {
        self.range = 510;
        self.offset = self.bits.u(9)?;
        require(self.offset < self.range, "CABAC initial offset outside interval")
    }

    fn normalize(&mut self) -> R<()> {
        let shift = self.range.leading_zeros() - 23;
        self.range <<= shift;
        self.offset = (self.offset << shift) | self.bits.u(shift)?;
        Ok(())
    }

    pub fn bin(&mut self, context: usize) -> R<bool> {
        let s = self.contexts.state[context];
        let idx = (s / 2) as usize;
        let lps = LPS[idx][((self.range >> 6) & 3) as usize] as u32;
        self.range -= lps;
        let rare = self.offset >= self.range;
        self.contexts.state[context] = if rare {
            self.offset -= self.range;
            self.range = lps;
            2 * NEXT_LPS[idx] + ((s & 1) ^ (idx == 0) as u8)
        } else {
            2 * NEXT_MPS[idx] + (s & 1)
        };
        self.normalize()?;
        Ok((s & 1 != 0) ^ rare)
    }

    pub fn bypass(&mut self) -> R<bool> {
        self.offset = 2 * self.offset + self.bits.u(1)?;
        let one = self.offset >= self.range;
        if one { self.offset -= self.range; }
        Ok(one)
    }

    pub fn fixed(&mut self, n: u32) -> R<u32> {
        let mut v = 0;
        for _ in 0..n { v = v * 2 + self.bypass()? as u32; }
        Ok(v)
    }

    pub fn unary(&mut self, max: u32) -> R<u32> {
        let mut v = 0;
        while v < max && self.bypass()? { v += 1; }
        Ok(v)
    }

    pub fn terminate(&mut self) -> R<bool> {
        self.range -= 2;
        if self.offset >= self.range { return Ok(true); }
        self.normalize()?;
        Ok(false)
    }

    pub fn align_bypass(&mut self) -> R<()> {
        self.range = 256;
        require(self.offset < 256, "invalid aligned CABAC bypass offset")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_tables() {
        assert_eq!(INIT.map(|row| row.iter().map(|&x| x as u32).sum::<u32>()), [23919, 23567, 23928]);
        assert_eq!(LPS.iter().flatten().map(|&x| x as u32).sum::<u32>(), 14514);
        for i in 0..63 {
            assert_eq!(NEXT_MPS[i], (i + 1).min(62) as u8);
            assert!(NEXT_LPS[i] as usize <= i);
            assert!(LPS[i].iter().zip(LPS[i + 1]).all(|(&a, b)| a >= b));
        }
        assert_eq!(NEXT_LPS[63], 63);
        assert_eq!(NEXT_MPS[63], 63);
        assert_eq!(Contexts::new(0, 26).state[BYPASS], 1);
    }

    #[test]
    fn binary_decisions() {
        let mut c = Cabac::new(&[135, 0, 0], Contexts::new(0, 26)).unwrap();
        // At the split between intervals, decode the LPS and flip the MPS.
        assert!(!c.bin(BYPASS).unwrap());
        assert_eq!((c.offset, c.range, c.contexts.state[BYPASS]), (0, 480, 0));
        assert!(!c.bin(BYPASS).unwrap());
        assert_eq!(c.contexts.state[BYPASS], 2);
        assert!(Cabac::new(&[255, 0], Contexts::new(0, 26)).is_err());
    }
}
