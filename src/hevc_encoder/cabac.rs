//! H.265 §9.3.5. Only the interval is reinitialized after PCM.
//! Probability states and the count for byte stuffing survive.
use super::{bits::Bits,tables::*};

#[derive(Clone,Copy,Debug,PartialEq)]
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

    pub fn bypass(&mut self, bit: bool) {
        self.bins += 1;
        self.low = self.low*2+if bit { self.range } else { 0 };
        if self.low < 512 { self.put(false); }
        else if self.low >= 1024 { self.put(true); self.low -= 1024; }
        else { self.low -= 512; self.pending += 1; }
    }

    pub fn fixed(&mut self, n: u32, v: u32) {
        for j in (0..n).rev() { self.bypass(v>>j&1 != 0); }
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

pub(super) struct Mark {
    bytes: (usize,u8,u32), low: u16, range: u16, bins: u64, first: bool, pending: usize,
}

impl Cabac {
    pub fn mark(&self) -> Mark {
        Mark { bytes:self.stream.mark(),low:self.low,range:self.range,bins:self.bins,first:self.first,pending:self.pending }
    }

    pub fn rewind(&mut self, m: Mark) {
        self.stream.rewind(m.bytes);
        self.low = m.low;
        self.range = m.range;
        self.bins = m.bins;
        self.first = m.first;
        self.pending = m.pending;
    }

    pub fn length(&self) -> usize { self.stream.bytes.len()*8+self.pending }
    pub fn position(&self) -> usize { self.stream.len()+self.pending }
}

#[test]
fn carry_survives_rejected_block() {
    let mut c = Cabac::new(Bits::default());
    c.fixed(12,0xabc);
    let mark = c.mark();
    c.fixed(20,0x71234);
    c.terminate(true);
    c.rewind(mark);
    c.bypass(true);
    c.terminate(true);
    let mut expected = Cabac::new(Bits::default());
    expected.fixed(13,0x1579);
    expected.terminate(true);
    assert_eq!(c.stream.bytes,expected.stream.bytes);
    assert_eq!(c.bins,14);
}
