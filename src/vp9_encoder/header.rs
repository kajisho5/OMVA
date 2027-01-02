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

#[derive(Clone,Copy)]
pub(super) struct Frame {
    pub key:bool, pub hidden:bool, pub paired:bool,
    pub update:usize, pub slots:[usize;3],
}

impl Encoder {
    pub(super) fn redisplay(&self,slot:usize)->Vec<u8> {
        let mut b=Bits::default();
        self.prefix(&mut b);
        b.put(1,1);
        b.put(slot,3);
        b.0
    }

    pub(super) fn quantized(&self,tile:Vec<u8>,q:usize,strength:usize,f:Frame)->Vec<u8> {
        let mut c=Writer::new();
        c.bit(128,false);
        c.bit(128,true); // ALLOW_8X8
        for _ in 0..2 {c.bit(128,false);}
        for _ in 0..3 {c.bit(252,false);}
        if !f.key {
            for _ in 0..7*3+4 {c.bit(252,false);}
            if f.paired {
                c.bit(128,true);
                c.bit(128,true); // per-block reference mode
            }
            let refs=if f.paired {20} else {10};
            // Keep reference, intra, partition and motion probabilities.
            for _ in 0..refs+4*9+16*3+3+2*(1+10+1+10+9) {c.bit(252,false);}
        }
        let compressed=c.finish();

        let mut b=Bits::default();
        self.prefix(&mut b);
        b.put(0,1);
        b.put((!f.key) as usize,1);
        b.put((!f.hidden) as usize,1);
        // Past independence resets the sign bias needed for compound prediction.
        b.put((!f.paired) as usize,1);
        if f.key {
            b.put(0x498342,24);
            if self.depth==10 {b.put(0,1);}
            b.put(5,4);
            b.put(self.w-1,16);
            b.put(self.h-1,16);
            b.put(0,1);
        } else {
            if f.hidden {b.put(0,1);}
            if f.paired {b.put(0,2);}
            b.put(f.update,8);
            for (i,slot) in f.slots.into_iter().enumerate() {
                b.put(slot,3);
                b.put((i==2 && f.paired) as usize,1);
            }
            b.put(1,1); // size from LAST
            b.put(0,3); // render size, high precision, switchable filter
            b.put(1,2); // EIGHTTAP
        }
        if f.paired {b.put(1,2);} // do not refresh, use frame-parallel decoding
        b.put(0,2);
        b.put(strength,6);
        b.put(0,4); // sharpness and deltas
        b.put(q,8);
        b.put(0,4); // quantizer deltas and segmentation
        if self.w.div_ceil(64)>=8 {b.put(0,1);}
        b.put(0,1);
        b.put(compressed.len(),16);
        b.0.extend(compressed);
        b.0.extend(tile);
        b.0
    }
}

// Two coded frames in a single IVF packet, VP9 §6.1.
pub(super) fn pair(mut first:Vec<u8>,second:Vec<u8>)->Vec<u8> {
    let lengths=[first.len() as u32,second.len() as u32];
    first.extend(second);
    first.push(0xd9);
    for len in lengths {first.extend(len.to_le_bytes());}
    first.push(0xd9);
    first
}
