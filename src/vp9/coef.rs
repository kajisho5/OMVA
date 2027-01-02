//! Coefficient trees, scan contexts and dequantization (§§6.4.24–26,
//! 8.6, 9.3). Only the first three adaptive decisions have counts.
use super::*;
use defaults::COEF;
use tables::*;
use symbol::{Bool,Model};

// A scan fixes both neighbours and the probability band (§9.3).
// At the edge, or for a directional scan, both indices coincide.
#[derive(Clone,Copy)]
struct Slot {
    pos: u16,
    a: u16,
    b: u16,
    band: u8,
}

const fn plan<const N: usize>(scan: &[usize;N], width: usize, kind: usize) -> [Slot;N] {
    let mut result = [Slot { pos:0,a:0,b:0,band:0 };N];
    let mut i = 1;
    while i < N {
        let pos = scan[i];
        let a = if pos%width == 0 || (pos >= width && kind == 2) { pos-width } else { pos-1 };
        let b = if pos < width || (pos%width != 0 && kind == 1) { pos-1 } else { pos-width };
        let band = if N == 16 { COEFBAND_4X4[i] } else { COEFBAND_8X8PLUS[i] };
        result[i] = Slot { pos:pos as u16,a:a as u16,b:b as u16,band:(band*18) as u8 };
        i += 1;
    }
    result
}

static SCANS: [[&[Slot];3];4] = [
    [&plan(&DEFAULT_SCAN_4X4,4,0),&plan(&ROW_SCAN_4X4,4,1),&plan(&COL_SCAN_4X4,4,2)],
    [&plan(&DEFAULT_SCAN_8X8,8,0),&plan(&ROW_SCAN_8X8,8,1),&plan(&COL_SCAN_8X8,8,2)],
    [&plan(&DEFAULT_SCAN_16X16,16,0),&plan(&ROW_SCAN_16X16,16,1),&plan(&COL_SCAN_16X16,16,2)],
    [&plan(&DEFAULT_SCAN_32X32,32,0);3],
];

// §10.3 supplies the odd pivots directly and interpolates even pivots.
static TAIL: [[u8;8];256] = {
    let mut table = [[0;8];256];
    let mut p = 1;
    while p <= 255 {
        let mut i = 0;
        while i < 8 {
            let a = PARETO_TABLE[(p-1)/2][i];
            let b = PARETO_TABLE[p/2][i];
            table[p][i] = ((a as u16+b as u16)/2) as u8;
            i += 1;
        }
        p += 1;
    }
    table
};

#[inline]
fn tail(r: &mut Bool, prob: u8) -> R<usize> {
    let p = &TAIL[prob as usize];
    if !r.read(p[0])? {
        return Ok(if !r.read(p[1])? { 2 } else { 3+r.read(p[2])? as usize });
    }
    let node = if !r.read(p[3])? { 12 } else if !r.read(p[5])? { 16 } else { 18 };
    let bit = r.read(p[node/2-2])? as usize;
    Ok((-TOKEN_TREE[node+bit]) as usize)
}

#[inline]
fn magnitude(r: &mut Bool, token: usize, depth: u32) -> R<i64> {
    if token <= 4 { return Ok(token as i64); }
    let [cat,extra,base] = EXTRA_BITS[token];
    let mut value = 0;
    if token == 10 {
        for _ in 8..depth { value = (value << 1) | r.read(255)? as i64; }
    }
    for &prob in &CAT_PROBS[cat][..extra] { value = (value << 1) | r.read(prob)? as i64; }
    Ok(base as i64+value)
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

    #[inline]
    fn coefficient(&self, r: &mut Bool, m: &mut Model, base: usize, q: i32) -> R<(u8,i32)> {
        let token = if m.bit(r,base+2)? { tail(r,m.p[base+2])? } else { 1 };
        let value = magnitude(r,token,self.depth)? * i64::from(q);
        let value = value >> (self.tx == 3) as u32;
        let signed = if r.read(128)? { -value } else { value };
        let limit = 1 << (self.depth+7);
        require((-limit..limit).contains(&signed),"VP9 dequantized coefficient exceeds signed precision")?;
        Ok((ENERGY_CLASS[token] as u8,signed as i32))
    }

    /// Return the first uncoded scan index. A reused buffer needs no
    /// clearing for an empty block or a cosine block with DC alone.
    pub fn decode(&self, r: &mut Bool, m: &mut Model, first: usize, block: &mut [i32]) -> R<usize> {
        let base = self.base+3*first;
        if !m.bit(r,base)? { return Ok(0); }
        let mut energy = 0;
        if m.bit(r,base+1)? {
            (energy,block[0]) = self.coefficient(r,m,base,self.q[0])?;
            // The next coefficient is always in band 1 with DC as
            // its only neighbour. No other token cache entry is live.
            if !m.bit(r,self.base+18+3*energy as usize)? {
                if self.kind != 0 || self.lossless { block[1..].fill(0); }
                return Ok(1);
            }
        } else { block[0] = 0; }
        block[1..].fill(0);
        let scan = SCANS[self.tx][if self.kind == 3 { 0 } else { self.kind }];
        let cache: &mut [u8] = match self.tx {
            0 => &mut [0;16],
            1 => &mut [0;64],
            2 => &mut [0;256],
            _ => &mut [0;1024],
        };
        cache[0] = energy;
        let mut check = false;
        for (c,slot) in scan.iter().enumerate().skip(1) {
            let ctx = (1+cache[slot.a as usize]+cache[slot.b as usize]) as usize/2;
            let base = self.base+slot.band as usize+3*ctx;
            if check && !m.bit(r,base)? { return Ok(c); }
            check = m.bit(r,base+1)?;
            if check {
                let pos = slot.pos as usize;
                (cache[pos],block[pos]) = self.coefficient(r,m,base,self.q[1])?;
            }
        }
        Ok(scan.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Direct scan and tree traversal from §§6.4.24–26 and 9.3.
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

    fn reference(co: &Coefficients, r: &mut Bool, m: &mut Model, first: usize, block: &mut [i32]) -> R<usize> {
        let n = 4 << co.tx;
        let bands: &[usize] = if n == 4 { &COEFBAND_4X4 } else { &COEFBAND_8X8PLUS };
        let mut cache = [0u8;1024];
        let mut check = true;
        for (c,&pos) in scan(co.tx,co.kind).iter().enumerate() {
            let ctx = if c == 0 { first }
                else if pos < n { cache[pos-1] as usize }
                else if pos%n == 0 { cache[pos-n] as usize }
                else if co.kind == 1 { cache[pos-1] as usize }
                else if co.kind == 2 { cache[pos-n] as usize }
                else { (1+cache[pos-n]+cache[pos-1]) as usize/2 };
            let base = co.base+18*bands[c]+3*ctx;
            if check && !m.bit(r,base)? { return Ok(c); }
            check = m.bit(r,base+1)?;
            if !check { continue; }
            let token = if m.bit(r,base+2)? { tail(r,m.p[base+2])? } else { 1 };
            cache[pos] = ENERGY_CLASS[token] as u8;
            let v = level(r,token,co.depth)?*co.q[(c != 0) as usize] as i64 / if n == 32 { 2 } else { 1 };
            let limit = 1 << (co.depth+7);
            require((-limit..limit).contains(&v),"VP9 dequantized coefficient exceeds signed precision")?;
            block[pos] = v as i32;
        }
        Ok(n*n)
    }

    #[test]
    fn every_pivot_uses_the_specified_tree_probabilities() {
        for p in 1..=255 {
            let i = (p-1)/2;
            for j in 0..8 {
                let a = PARETO_TABLE[i][j];
                let expected = if p%2 == 1 { a }
                    else { ((a as u16+PARETO_TABLE[i+1][j] as u16)/2) as u8 };
                assert_eq!(TAIL[p][j],expected,"pivot {p}, node {j}");
            }
        }
    }

    #[test]
    fn reused_blocks_match_direct_scans_and_counts() {
        let mut seed = 1337u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        };
        let mut buf = [0;1024];
        for depth in [8,10,12] {
            let mut h = Header { intra:true,save:true,..Header::default() };
            h.format.depth = depth;
            let mut m = symbol::Contexts::default().load(&h,&[0;8]).unwrap();
            for tx in 0..4 {
                let len = 16 << (2*tx);
                for kind in 0..if tx == 3 { 1 } else { 4 } {
                    for i in 0..96 {
                        let mut data: [u8;128] = std::array::from_fn(|_| random());
                        data[0] &= 127;
                        let data = &data[..if i < 8 { i+1 } else { 128 }];
                        let mut r = Bool::new(data).unwrap();
                        let mut other = Bool::new(data).unwrap();
                        let mut co = Coefficients::new(&h,0,i%2 == 0,i%4 < 2,tx);
                        co.kind = kind;
                        co.lossless = tx == 0 && kind == 0 && i%5 == 0;
                        for p in m.p[co.base..co.base+108].chunks_exact_mut(3) {
                            p.copy_from_slice(&[if i%3 == 0 { 8 } else { 128 },random().max(1),random().max(1)]);
                        }
                        let mut slow = m.clone();
                        let mut expected = vec![0;len];
                        let want = reference(&co,&mut other,&mut slow,i%3,&mut expected).map_err(|e| e.code);
                        buf[..len].fill(i32::MAX);
                        let got = co.decode(&mut r,&mut m,i%3,&mut buf[..len]).map_err(|e| e.code);
                        assert_eq!(got,want);
                        assert_eq!(r.position(),other.position());
                        assert_eq!(m.counts,slow.counts);
                        if let Ok(end) = got {
                            let used = if end == 0 || end == 1 && kind == 0 && !co.lossless { end } else { len };
                            assert_eq!(&buf[..used],&expected[..used]);
                        }
                    }
                }
            }
        }
    }
}
