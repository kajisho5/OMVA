//! A digest of the bytes of samples. It finds damage and mix-ups. It is not a
//! protection against intentional changes.

const PRIME: u64 = 0x0000_0100_0000_01B3;
const MULTIPLIER: u64 = 0xFF51_AFD7_ED55_8CCD;

pub struct Digest {
    lanes: [u64; 2],
    /// Bytes that do not fill a word yet.
    rest: [u8; 8],
    len: u64,
}

impl Digest {
    pub fn new() -> Digest {
        Digest { lanes: [0xCBF2_9CE4_8422_2325, 0x8422_2325_CBF2_9CE4], rest: [0; 8], len: 0 }
    }

    /// Announce a sample of `size` bytes, which follow with [`Digest::update`].
    pub fn begin(&mut self, size: u32) {
        self.update(&size.to_be_bytes());
    }

    pub fn update(&mut self, mut bytes: &[u8]) {
        let used = (self.len % 8) as usize;
        self.len += bytes.len() as u64;
        if used > 0 {
            let taken = bytes.len().min(8 - used);
            self.rest[used..used + taken].copy_from_slice(&bytes[..taken]);
            bytes = &bytes[taken..];
            if used + taken < 8 {
                return;
            }
            self.mix(u64::from_le_bytes(self.rest));
        }
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            self.mix(u64::from_le_bytes(word.try_into().unwrap_or_default()));
        }
        let left = words.remainder();
        self.rest[..left.len()].copy_from_slice(left);
    }

    fn mix(&mut self, word: u64) {
        self.lanes[0] = (self.lanes[0] ^ word).wrapping_mul(PRIME);
        let turned = word.rotate_left(23) ^ 0x9E37_79B9_7F4A_7C15;
        self.lanes[1] = (self.lanes[1] ^ turned).wrapping_mul(MULTIPLIER);
    }

    pub fn finish(mut self) -> String {
        let used = self.len % 8;
        self.rest[used as usize..].fill(0);
        self.mix(u64::from_le_bytes(self.rest) ^ (self.len << 8 | used));
        let [a, b] = self.lanes;
        let a = (a ^ self.len).wrapping_mul(PRIME);
        let b = (b ^ self.len).wrapping_mul(MULTIPLIER);
        format!("{a:016x}{b:016x}")
    }
}
