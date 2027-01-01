//! H.265 §9.3.5. Only the interval is reinitialized after PCM.
//! Probability states and the count for byte stuffing survive.
use super::{bits::Bits,tables::*};

#[derive(Clone,Copy)]
pub(super) struct State { index: usize, mps: bool }

impl State {
    pub fn new(init: u8, qp: i32) -> Self {
        let m = (init>>4) as i32*5-45;
        let n = (init&15) as i32*8-16;
        let pre = (((m*qp.clamp(0,51))>>4)+n).clamp(1,126);
        Self { index:if pre >= 64 { pre-64 } else { 63-pre } as usize,mps:pre >= 64 }
    }
}

pub(super) struct Cabac {
    pub stream: Bits, pub bins: u64, low: u16, range: u16, first: bool, pending: usize,
}

impl Cabac {
    pub fn new(stream: Bits) -> Self {
        Self { stream,bins:0,low:0,range:510,first:true,pending:0 }
    }

    fn put(&mut self, bit: bool) {
        if self.first { self.first = false; }
        else { self.stream.flag(bit); }
        for _ in 0..self.pending { self.stream.flag(!bit); }
        self.pending = 0;
    }

    fn normalize(&mut self) {
        while self.range < 256 {
            if self.low < 256 { self.put(false); }
            else if self.low >= 512 { self.put(true); self.low -= 512; }
            else { self.low -= 256; self.pending += 1; }
            self.low *= 2;
            self.range *= 2;
        }
    }

    pub fn decision(&mut self, state: &mut State, bit: bool) {
        let i = state.index;
        let lps = RANGE[i][(self.range>>6) as usize&3];
        self.range -= lps;
        if bit != state.mps {
            self.low += self.range;
            self.range = lps;
            if i == 0 { state.mps = !state.mps; }
            state.index = LPS[i];
        } else { state.index = MPS[i]; }
        self.normalize();
        self.bins += 1;
    }

    pub fn terminate(&mut self, end: bool) {
        self.bins += 1;
        self.range -= 2;
        if end {
            self.low += self.range;
            self.range = 2;
            self.normalize();
            self.put(self.low&512 != 0);
            self.stream.put(2,((self.low>>7)&3) as u32|1);
            self.stream.align();
            self.first = true;
            self.low = 0;
            self.range = 510;
        } else { self.normalize(); }
    }
}

#[test]
fn states_and_range_tables() {
    assert_eq!(RANGE.iter().flatten().map(|&v| v as usize).sum::<usize>(),14514);
    assert_eq!(LPS.iter().sum::<usize>(),1442);
    assert_eq!(MPS.iter().sum::<usize>(),2078);
    let state = State::new(184,26);
    assert_eq!((state.index,state.mps),(0,true));
}

#[test]
fn termination_without_a_decision() {
    let mut c = Cabac::new(Bits::default());
    c.terminate(true);
    assert_eq!(c.stream.bytes,[0xfe,0x80]);
}
