use super::Encoder;

#[derive(Default)]
struct Bits(Vec<u8>, u8);

impl Bits {
    fn put(&mut self, v: usize, n: usize) {
        for i in (0..n).rev() {
            if self.1 == 0 { self.0.push(0); }
            let j = self.0.len() - 1;
            self.0[j] |= ((v >> i & 1) as u8) << (7 - self.1);
            self.1 = (self.1 + 1) % 8;
        }
    }
}

use super::Writer;

impl Encoder {
    fn prefix(&self, bits: &mut Bits) {
        bits.put(2,2);
        bits.put((self.sampling != 1) as usize,1);
        bits.put((self.depth != 8) as usize,1);
        if self.sampling != 1 && self.depth != 8 { bits.put(0,1); }
    }

    pub(super) fn repeat(&self) -> Vec<u8> {
        let mut bits = Bits::default();
        self.prefix(&mut bits);
        bits.put(1,1);
        bits.put(0,3); // slot 0 was refreshed by the last key frame
        bits.0
    }

    pub(super) fn frame(&self, tile: Vec<u8>) -> Vec<u8> {
        let mut compressed = Writer::new();
        compressed.bit(128,false); // fixed coefficient probabilities
        for _ in 0..3 { compressed.bit(252,false); }
        let compressed = compressed.finish();

        let mut bits = Bits::default();
        self.prefix(&mut bits);
        bits.put(3,4); // shown error-resilient key frame
        bits.put(0x498342,24);
        if self.depth != 8 { bits.put((self.depth == 12) as usize,1); }
        bits.put(5,4); // BT.709, full swing
        if self.sampling != 1 {
            bits.put((self.sampling == 2) as usize,1);
            bits.put((self.sampling == 4) as usize,1);
            bits.put(0,1);
        }
        bits.put(self.w-1,16);
        bits.put(self.h-1,16);
        bits.put(0,25); // render size, context, filter, quantization and segmentation
        if self.w.div_ceil(64) >= 8 { bits.put(0,1); }
        bits.put(0,1); // one tile row
        bits.put(compressed.len(),16);
        bits.0.extend(compressed);
        bits.0.extend(tile);
        bits.0
    }
}
