//! T.800 Annex C, binary adaptive arithmetic coding.

use super::Coder;

// Table C.2, checked against the binary column. Each row gives Qe,
// next MPS index, next LPS index, and whether an LPS switches the MPS.
const STATES: [(u32, u8, u8, bool); 47] = [
    (0x5601,  1,  1, true),
    (0x3401,  2,  6, false),
    (0x1801,  3,  9, false),
    (0x0ac1,  4, 12, false),
    (0x0521,  5, 29, false),
    (0x0221, 38, 33, false),
    (0x5601,  7,  6, true),
    (0x5401,  8, 14, false),
    (0x4801,  9, 14, false),
    (0x3801, 10, 14, false),
    (0x3001, 11, 17, false),
    (0x2401, 12, 18, false),
    (0x1c01, 13, 20, false),
    (0x1601, 29, 21, false),
    (0x5601, 15, 14, true),
    (0x5401, 16, 14, false),
    (0x5101, 17, 15, false),
    (0x4801, 18, 16, false),
    (0x3801, 19, 17, false),
    (0x3401, 20, 18, false),
    (0x3001, 21, 19, false),
    (0x2801, 22, 19, false),
    (0x2401, 23, 20, false),
    (0x2201, 24, 21, false),
    (0x1c01, 25, 22, false),
    (0x1801, 26, 23, false),
    (0x1601, 27, 24, false),
    (0x1401, 28, 25, false),
    (0x1201, 29, 26, false),
    (0x1101, 30, 27, false),
    (0x0ac1, 31, 28, false),
    (0x09c1, 32, 29, false),
    (0x08a1, 33, 30, false),
    (0x0521, 34, 31, false),
    (0x0441, 35, 32, false),
    (0x02a1, 36, 33, false),
    (0x0221, 37, 34, false),
    (0x0141, 38, 35, false),
    (0x0111, 39, 36, false),
    (0x0085, 40, 37, false),
    (0x0049, 41, 38, false),
    (0x0025, 42, 39, false),
    (0x0015, 43, 40, false),
    (0x0009, 44, 41, false),
    (0x0005, 45, 42, false),
    (0x0001, 45, 43, false),
    (0x5601, 46, 46, false),
];

#[derive(Clone, Copy, Default)]
struct Context {
    state: u8,
    mps: bool,
}

fn initial() -> [Context; 19] {
    let mut cx = [Context::default(); 19];
    cx[0].state = 4;
    cx[17].state = 3;
    cx[18].state = 46;
    cx
}

pub(super) struct Encoder {
    cx: [Context; 19],
    a: u32,
    c: u32,
    ct: u32,
    output: Vec<u8>,
}

impl Encoder {
    pub(super) fn new() -> Self {
        // BYTEOUT needs a preceding byte for carry propagation.
        Self { cx: initial(), a: 0x8000, c: 0, ct: 12, output: vec![0] }
    }

    fn byte_out(&mut self) {
        // Figure C.9. After FF, extract only seven new bits. The spare
        // high bit can absorb a later carry without creating a marker.
        let b = self.output.last_mut().unwrap();
        if *b != 0xff && self.c >= 0x800_0000 {
            *b += 1;
            self.c &= 0x7ff_ffff;
        }
        let shift = if *b == 0xff { 20 } else { 19 };
        self.ct = 27 - shift;
        self.output.push((self.c >> shift) as u8);
        self.c &= (1 << shift) - 1;
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        // Figures C.11 and C.12. Choose a point inside the final
        // interval whose low bits agree with the decoder's FF extension.
        let upper = self.c + self.a;
        self.c |= 0xffff;
        if self.c >= upper {
            self.c -= 0x8000;
        }
        for _ in 0..2 {
            self.c <<= self.ct;
            self.byte_out();
        }
        if self.output.last() == Some(&0xff) {
            self.output.pop();
        }
        self.output.remove(0);
        self.output
    }
}

impl Coder for Encoder {
    fn reset(&mut self) {
        self.cx = initial();
    }

    fn bit(&mut self, label: usize, value: bool) -> bool {
        let cx = &mut self.cx[label];
        let (qe, nmps, nlps, switch) = STATES[cx.state as usize];
        self.a -= qe;
        let lps = value != cx.mps;
        // Conditional exchange assigns the smaller interval to the LPS.
        if lps == (self.a < qe) {
            self.c += qe;
        } else {
            self.a = qe;
        }
        if self.a >= 0x8000 {
            return value;
        }
        cx.state = if lps { nlps } else { nmps };
        cx.mps ^= lps && switch;
        while self.a < 0x8000 {
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.ct == 0 {
                self.byte_out();
            }
        }
        value
    }
}

pub(super) struct Decoder<'a> {
    cx: [Context; 19],
    a: u32,
    c: u32,
    ct: u32,
    input: &'a [u8],
    at: usize,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(input: &'a [u8]) -> Self {
        let first = input.first().copied().unwrap_or(0xff);
        let mut d = Self {
            cx: initial(), a: 0x8000, c: u32::from(first) << 16, ct: 0, input, at: 0,
        };
        d.byte_in();
        d.c <<= 7;
        d.ct -= 7;
        d
    }

    // A termination restarts the arithmetic interval. The statistics
    // survive unless the separate context reset flag is set.
    pub(super) fn restart(&mut self, input: &'a [u8]) {
        let saved = self.cx;
        *self = Self::new(input);
        self.cx = saved;
    }

    fn byte_in(&mut self) {
        // C.3.4 and D.4.1. The packet supplies the segment length.
        // Its terminating FF FF marker is synthesized, never consumed.
        let b = self.input.get(self.at).copied().unwrap_or(0xff);
        let next = self.input.get(self.at + 1).copied().unwrap_or(0xff);
        if b == 0xff && next > 0x8f {
            self.ct = 8;
            self.c = self.c.wrapping_add(0xff00);
        } else {
            self.at += 1;
            self.ct = if b == 0xff { 7 } else { 8 };
            self.c = self.c.wrapping_add(u32::from(next) << (16 - self.ct));
        }
    }
}

impl Coder for Decoder<'_> {
    fn reset(&mut self) {
        self.cx = initial();
    }

    fn bit(&mut self, label: usize, _: bool) -> bool {
        let cx = &mut self.cx[label];
        let (qe, nmps, nlps, switch) = STATES[cx.state as usize];
        self.a -= qe;
        let lower = self.c >> 16 < qe;
        let lps = lower ^ (self.a < qe);
        let value = cx.mps ^ lps;
        if lower {
            self.a = qe;
        } else {
            self.c -= qe << 16;
            if self.a >= 0x8000 {
                return value;
            }
        }
        cx.state = if lps { nlps } else { nmps };
        cx.mps ^= lps && switch;
        while self.a < 0x8000 {
            if self.ct == 0 {
                self.byte_in();
            }
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
        }
        value
    }
}
