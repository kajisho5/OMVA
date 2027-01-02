//! Coefficient trees, scan contexts and dequantization (§§6.4.24–26,
//! 8.6, 9.3). Only the first three adaptive decisions have counts.
use super::*;
use defaults::COEF;
use tables::*;
use symbol::{Bool,Model};

fn scan(tx: usize, kind: usize) -> &'static [usize] {
    match (tx,kind) {
        (0,1) => &ROW_SCAN_4X4,
        (0,2) => &COL_SCAN_4X4,
        (0,_) => &DEFAULT_SCAN_4X4,
        (1,1) => &ROW_SCAN_8X8,
        (1,2) => &COL_SCAN_8X8,
        (1,_) => &DEFAULT_SCAN_8X8,
        (2,1) => &ROW_SCAN_16X16,
        (2,2) => &COL_SCAN_16X16,
        (2,_) => &DEFAULT_SCAN_16X16,
        _ => &DEFAULT_SCAN_32X32,
    }
}

fn tail(r: &mut Bool, prob: u8) -> R<usize> {
    let x = (prob as usize-1)/2;
    let mut node = 4;
    loop {
        let j = node/2-2;
        let a = PARETO_TABLE[x][j];
        let p = if prob&1 == 1 { a } else { ((a as u16+PARETO_TABLE[x+1][j] as u16)/2) as u8 };
        let v = TOKEN_TREE[node+r.read(p)? as usize];
        if v <= 0 { return Ok((-v) as usize); }
        node = v as usize;
    }
}

fn level(r: &mut Bool, token: usize, depth: u32) -> R<i64> {
    let [cat,extra,mut value] = EXTRA_BITS[token];
    if token == 10 {
        for e in 0..depth-8 { value += (r.read(255)? as usize) << (5+depth-e); }
    }
    for i in 0..extra { value += (r.read(CAT_PROBS[cat][i])? as usize) << (extra-1-i); }
    Ok(if r.read(128)? { -(value as i64) } else { value as i64 })
}

pub(super) struct Coefficients {
    pub depth: u32,
    pub lossless: bool,
    pub tx: usize,
    pub kind: usize,
    base: usize,
    q: [i32;2],
}

impl Coefficients {
    pub fn new(h: &Header, segment: usize, uv: bool, inter: bool, tx: usize) -> Self {
        let depth = h.format.depth;
        let d = (depth as usize-8)/2;
        let mut q = h.q;
        if h.segments {
            if let Some(alt) = h.params.features[segment][0] {
                q = (if h.params.absolute { alt } else { alt+q }).clamp(0,255);
            }
        }
        let index = |delta:i32| (q+delta).clamp(0,255) as usize;
        let dc = DC_QLOOKUP[d][index(h.offsets[uv as usize])];
        let ac = AC_QLOOKUP[d][index(if uv { h.offsets[2] } else { 0 })];
        let base = COEF+108*(4*tx+2*uv as usize+inter as usize);
        Self { depth,lossless:h.lossless,tx,kind:0,base,q:[dc,ac] }
    }

    pub fn decode(&self, r: &mut Bool, m: &mut Model, first: usize, block: &mut [i32]) -> R<bool> {
        let n = 4 << self.tx;
        let bands: &[usize] = if n == 4 { &COEFBAND_4X4 } else { &COEFBAND_8X8PLUS };
        let mut cache = [0u8;1024];
        let mut check = true;
        for (c,&pos) in scan(self.tx,self.kind).iter().enumerate() {
            let ctx = if c == 0 { first }
                else if pos < n { cache[pos-1] as usize }
                else if pos%n == 0 { cache[pos-n] as usize }
                else if self.kind == 1 { cache[pos-1] as usize }
                else if self.kind == 2 { cache[pos-n] as usize }
                else { (1+cache[pos-n]+cache[pos-1]) as usize/2 };
            let base = self.base+18*bands[c]+3*ctx;
            if check && !m.bit(r,base)? { return Ok(c != 0); }
            check = m.bit(r,base+1)?;
            if !check { continue; }
            let token = if m.bit(r,base+2)? { tail(r,m.p[base+2])? } else { 1 };
            cache[pos] = ENERGY_CLASS[token] as u8;
            let v = level(r,token,self.depth)?*self.q[(c != 0) as usize] as i64 / if n == 32 { 2 } else { 1 };
            let limit = 1 << (self.depth+7);
            require((-limit..limit).contains(&v),"VP9 dequantized coefficient exceeds signed precision")?;
            block[pos] = v as i32;
        }
        Ok(true)
    }
}
