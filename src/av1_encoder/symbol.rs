//! Invert the interval subdivision and renormalization in AV1 §8.2.
#[derive(Default)]
pub(super) struct Writer {
    bytes: Vec<u8>,
    low: u64,
    range: u32,
    bits: u32,
}

impl Writer {
    pub fn new() -> Self {
        Self { range: 32768, ..Self::default() }
    }

    fn byte(&mut self, v: u64) {
        for _ in 0..(v >> 8) {
            for b in self.bytes.iter_mut().rev() {
                *b = b.wrapping_add(1);
                if *b != 0 { break; }
            }
        }
        self.bytes.push(v as u8);
    }

    pub fn symbol(&mut self, cdf: &mut [u16], s: usize) {
        let n = cdf.len() - 1;
        let edge = |i: usize| {
            ((self.range >> 8) * ((32768 - u32::from(cdf[i])) >> 6) >> 1)
                + 4 * (n - 1 - i) as u32
        };
        let upper = if s == 0 { self.range } else { edge(s - 1) };
        // The parser complements the coded bits. Count from the other end.
        self.low += u64::from(self.range - upper);
        self.range = upper - edge(s);
        let shift = 15 - self.range.ilog2();
        self.range <<= shift;
        self.low <<= shift;
        self.bits += shift;
        while self.bits >= 8 {
            self.bits -= 8;
            self.byte(self.low >> (15 + self.bits));
            self.low &= (1 << (15 + self.bits)) - 1;
        }

        let rate = 3 + n.ilog2().min(2) + (cdf[n] > 15) as u32 + (cdf[n] > 31) as u32;
        cdf[n] = (cdf[n] + 1).min(32);
        for (i, p) in cdf[..n-1].iter_mut().enumerate() {
            if i < s { *p -= *p >> rate; } else { *p += (32768 - *p) >> rate; }
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        // A normalized interval always contains a point ending in 100...0
        // (15 bits). This one bit also serves as the trailing bit of the tile.
        let prefix = (self.low + 16383) >> 15;
        self.byte((prefix << (8 - self.bits)) | (128 >> self.bits));
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_intervals() {
        for (s, low, range, p, byte) in [(0,0,65520,17408,32), (1,32760,32776,15360,192)] {
            let mut w = Writer::new();
            let mut cdf = [16384,32768,0];
            w.symbol(&mut cdf, s);
            assert_eq!((w.low, w.range, cdf), (low, range, [p,32768,1]));
            assert_eq!(w.finish(), [byte]);
        }
    }

    #[test]
    fn carry_crosses_bytes() {
        let mut w = Writer::new();
        w.bytes.extend([7,255,255]);
        w.byte(257);
        assert_eq!(w.bytes, [8,0,0,1]);
        w.byte(512);
        assert_eq!(w.bytes, [8,0,0,3,0]);
    }
}
