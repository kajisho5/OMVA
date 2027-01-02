//! Emit a point in the interval selected by VP9 §9.2.
pub(super) struct Writer {
    output: Vec<u8>,
    range: u32,
    low: u32,
    bits: u32,
}

impl Writer {
    pub fn new() -> Self {
        let mut w = Self { output: Vec::new(), range: 255, low: 0, bits: 0 };
        w.bit(128,false); // leading marker
        w
    }

    fn emit(&mut self, value: u32) {
        if value >= 256 {
            for v in self.output.iter_mut().rev() {
                *v = v.wrapping_add(1);
                if *v != 0 { break; }
            }
        }
        self.output.push(value as u8);
    }

    pub fn bit(&mut self, p: u8, one: bool) {
        let split = 1 + (((self.range-1) * u32::from(p)) >> 8);
        if one {
            self.low += split;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = 7 - self.range.ilog2();
        self.low <<= shift;
        self.range <<= shift;
        self.bits += shift;
        if self.bits >= 8 {
            self.bits -= 8;
            self.emit(self.low >> (8 + self.bits));
            self.low &= (256 << self.bits) - 1;
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        // Supply every bit consumed in renormalization, then zero padding.
        self.emit(self.low >> self.bits);
        if self.bits != 0 { self.output.push((self.low << (8-self.bits)) as u8); }
        if self.output.last().is_some_and(|b| b & 0xe0 == 0xc0) {
            self.output.push(0);
        }
        self.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_and_half_intervals() {
        let mut w = Writer::new();
        assert_eq!((w.range,w.low,w.bits), (128,0,0));
        w.bit(128,true);
        assert_eq!((w.range,w.low,w.bits), (128,128,1));
        assert_eq!(w.finish(), [64,0]);
    }

    #[test]
    fn protect_superframe_marker() {
        let w = Writer { output: vec![0], range: 128, low: 199, bits: 0 };
        assert_eq!(w.finish(), [0,199,0]);
    }
}
