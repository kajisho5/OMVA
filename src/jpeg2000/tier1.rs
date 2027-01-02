//! T.800 Annex D, coefficient bit modelling for one code-block.

use crate::{corrupt, unsupported, PErr, R};

#[path = "mq.rs"]
mod mq;

const RUN: usize = 17;
const UNIFORM: usize = 18;

// The model visits the same decisions in both directions. The encoder
// codes and returns its input. The decoder ignores it and returns a bit.
trait Coder {
    const RAW: bool = false;
    fn bit(&mut self, label: usize, input: bool) -> bool;
    fn reset(&mut self);
}

#[derive(Clone, Copy, Default)]
struct Cell {
    source: i32,
    value: i32,
    visited: u32,
    // Significant neighbours: H + 4 V + 16 D, with H,V <= 2 and D <= 4.
    neighbours: u8,
}

impl Cell {
    fn bit(self, mask: u32) -> bool {
        self.source.unsigned_abs() & mask != 0
    }
}

// Table D.1. The horizontal high-pass band swaps the two axes.
fn significance(n: u8, band: u8) -> usize {
    let (mut h, mut v, d) = (n & 3, (n >> 2) & 3, n >> 4);
    if band == 3 {
        return match d {
            0 => (h + v).min(2) as usize,
            1 => 3 + (h + v).min(2) as usize,
            2 => 6 + usize::from(h + v != 0),
            _ => 8,
        };
    }
    if band == 1 {
        std::mem::swap(&mut h, &mut v);
    }
    match (h, v, d) {
        (0, 0, _) => d.min(2) as usize,
        (0, 1, _) => 3,
        (0, _, _) => 4,
        (1, 0, 0) => 5,
        (1, 0, _) => 6,
        (1, _, _) => 7,
        _ => 8,
    }
}

// Tables D.2 and D.3. Opposite signs cancel. Neighbours with the same
// sign contribute only once.
fn sign_label(h: i32, v: i32) -> (usize, bool) {
    let negative = h < 0 || (h == 0 && v < 0);
    let label = if h == 0 { 9 + v.signum().abs() } else { 12 + h.signum() * v.signum() };
    (label as usize, negative)
}

struct Block {
    cells: Vec<Cell>,
    stride: usize,
    height: usize,
    band: u8,
    style: u8,
}

impl Block {
    fn new(w: usize, h: usize, band: u8, style: u8) -> Self {
        // The one-cell border represents the insignificant exterior.
        Self {
            cells: vec![Cell::default(); (w + 2) * (h + 2)],
            stride: w + 2, height: h, band, style,
        }
    }

    fn sign<C: Coder>(&mut self, coder: &mut C, i: usize, mask: u32, row: usize) {
        let s = self.stride;
        let cells = &mut self.cells;
        let h = cells[i - 1].value.signum() + cells[i + 1].value.signum();
        let mut v = cells[i - s].value.signum();
        if row != 3 || self.style & 8 == 0 {
            v += cells[i + s].value.signum();
        }
        let (label, xor) = sign_label(h, v);
        let xor = xor && !C::RAW; // Equation D-2
        let negative = coder.bit(label, (cells[i].source < 0) ^ xor) ^ xor;
        // Keep the midpoint of the remaining interval after every
        // decision, so a pass boundary can stop anywhere in a plane.
        let magnitude = (mask | (mask >> 1)) as i32;
        cells[i].value = if negative { -magnitude } else { magnitude };
        cells[i - 1].neighbours += 1;
        cells[i + 1].neighbours += 1;
        cells[i + s].neighbours += 4;
        cells[i + s - 1].neighbours += 16;
        cells[i + s + 1].neighbours += 16;
        // D.7: the next stripe must not contribute to the current one.
        if row != 0 || self.style & 8 == 0 {
            cells[i - s].neighbours += 4;
            cells[i - s - 1].neighbours += 16;
            cells[i - s + 1].neighbours += 16;
        }
    }

    fn pass(&mut self, coder: &mut impl Coder, pass: usize, planes: usize) -> R<()> {
        let mask = 1u32 << (planes - 1 - pass.div_ceil(3));
        let kind = pass % 3; // cleanup, propagation, refinement
        let s = self.stride;
        for y in (0..self.height).step_by(4) {
            let rows = (self.height - y).min(4);
            for x in 1..s - 1 {
                let top = (y + 1) * s + x;
                let mut start = 0;
                if kind == 0 && rows == 4 && (0..4).all(|r| {
                    let c = self.cells[top + r * s];
                    c.neighbours == 0 && c.value == 0 && c.visited != mask
                }) {
                    // Table D.5: the first significant bit is implicit.
                    let first = (0..4).find(|&r| self.cells[top + r * s].bit(mask)).unwrap_or(4);
                    if !coder.bit(RUN, first != 4) {
                        continue;
                    }
                    let hi = coder.bit(UNIFORM, first & 2 != 0);
                    let lo = coder.bit(UNIFORM, first & 1 != 0);
                    let row = 2 * usize::from(hi) + usize::from(lo);
                    self.sign(coder, top + row * s, mask, row);
                    start = row + 1;
                }
                for row in start..rows {
                    let i = top + row * s;
                    let c = self.cells[i];
                    if c.visited == mask {
                        continue;
                    }
                    if kind == 2 {
                        if c.value == 0 {
                            continue;
                        }
                        let old = c.value.unsigned_abs();
                        let label = if old >> 2 >= mask {
                            16
                        } else {
                            14 + usize::from(c.neighbours != 0)
                        };
                        let bit = coder.bit(label, c.bit(mask));
                        let magnitude = (if bit { old } else { old & !mask }) | (mask >> 1);
                        self.cells[i].value = c.value.signum() * magnitude as i32;
                    } else if c.value == 0 && (kind == 0 || c.neighbours != 0) {
                        if kind == 1 {
                            self.cells[i].visited = mask;
                        }
                        if coder.bit(significance(c.neighbours, self.band), c.bit(mask)) {
                            self.sign(coder, i, mask, row);
                        }
                    }
                }
            }
        }
        if kind == 0 && self.style & 32 != 0 {
            for expected in [true, false, true, false] {
                if coder.bit(UNIFORM, expected) != expected {
                    return Err(corrupt("invalid_bitstream", "wrong JPEG 2000 segmentation symbol"));
                }
            }
        }
        if self.style & 2 != 0 {
            coder.reset();
        }
        Ok(())
    }
}

fn valid(w: usize, h: usize, band: u8) -> bool {
    (1..=1024).contains(&w) && (1..=1024).contains(&h) && w * h <= 4096 && band <= 3
}

pub(super) fn encode(samples: &[i32], w: usize, h: usize, band: u8) -> R<(Vec<u8>, usize)> {
    if !valid(w, h, band) || samples.len() != w * h {
        return Err(PErr::new("invalid_argument", "invalid_request", "invalid JPEG 2000 code-block"));
    }
    let max = samples.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let planes = (32 - max.leading_zeros()) as usize;
    if planes == 0 {
        return Ok((Vec::new(), 0));
    }
    if planes > 31 {
        return Err(unsupported("unsupported_profile", "JPEG 2000 magnitude exceeds 31 bit-planes"));
    }
    let passes = 3 * planes - 2;
    let mut b = Block::new(w, h, band, 0);
    for (y, row) in samples.chunks_exact(w).enumerate() {
        for (x, &v) in row.iter().enumerate() {
            b.cells[(y + 1) * b.stride + x + 1].source = v;
        }
    }
    let mut coder = mq::Encoder::new();
    for pass in 0..passes {
        b.pass(&mut coder, pass, planes)?;
    }
    Ok((coder.finish(), passes))
}

pub(super) fn decode(bytes: &[u8], w: usize, h: usize, band: u8, planes: usize,
                     passes: usize, style: u8) -> R<Vec<i32>> {
    if passes == 0 && bytes.is_empty() {
        return decode_segments(&[], w, h, band, planes, style);
    }
    decode_segments(&[(bytes, passes)], w, h, band, planes, style)
}

// D.6 packs raw bits MSB first, skipping one stuffed bit after FF.
struct Raw<'a> {
    bytes: &'a [u8],
    current: u8,
    left: u8,
}

impl Coder for Raw<'_> {
    const RAW: bool = true;

    fn bit(&mut self, _: usize, _: bool) -> bool {
        if self.left == 0 {
            self.left = if self.current == 0xff { 7 } else { 8 };
            if let Some((&next, rest)) = self.bytes.split_first() {
                self.current = next;
                self.bytes = rest;
            } else {
                self.current = 0xff;
            }
        }
        self.left -= 1;
        self.current & (1 << self.left) != 0
    }

    fn reset(&mut self) {}
}

// Each entry spans one arithmetic or raw coding segment, including
// contributions from successive quality layers to that same segment.
pub(super) fn decode_segments(segments: &[(&[u8], usize)], w: usize, h: usize, band: u8,
                              planes: usize, style: u8) -> R<Vec<i32>> {
    coefficients(segments,w,h,band,planes,style,false)
}

pub(super) fn coefficients(segments:&[(&[u8],usize)],w:usize,h:usize,band:u8,planes:usize,
                           style:u8,fractional:bool) -> R<Vec<i32>> {
    if !valid(w,h,band) || (fractional && planes>30) { return Err(super::bad("invalid block or precision")); }
    if style & !0x3f != 0 || planes > 31 {
        return Err(unsupported("unsupported_profile", "unsupported JPEG 2000 coding style or precision"));
    }
    let mut b = Block::new(w, h, band, style);
    let mut coder = mq::Decoder::new(&[]);
    let mut pass = 0;
    let limit = (3 * planes).saturating_sub(2);
    for (i, &(bytes, count)) in segments.iter().enumerate() {
        // Tables D.8 and D.9. Bypass starts after the fourth cleanup.
        let bypass = style & 1 != 0;
        let raw = bypass && pass >= 10 && pass % 3 != 0;
        let capacity = if style & 4 != 0 {
            1
        } else if !bypass {
            limit
        } else if pass == 0 {
            10
        } else if raw {
            2
        } else {
            1
        };
        if count == 0 || count > limit - pass || count > capacity
            || (i + 1 != segments.len() && count < capacity)
        {
            return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 segment pass count"));
        }
        let threshold = if raw { 0x80 } else { 0x90 };
        if bytes.windows(2).any(|p| p[0] == 0xff && p[1] >= threshold) {
            return Err(corrupt("invalid_bitstream", "invalid JPEG 2000 segment byte stuffing"));
        }
        if raw {
            let mut reader = Raw { bytes, current: 0, left: 0 };
            for n in pass..pass + count {
                b.pass(&mut reader, n, planes)?;
            }
        } else {
            coder.restart(bytes);
            for n in pass..pass + count {
                b.pass(&mut coder, n, planes)?;
            }
        }
        pass += count;
    }
    let mut result = Vec::with_capacity(w * h);
    for row in b.cells.chunks_exact(b.stride).skip(1).take(h) {
        result.extend(row[1..=w].iter().map(|c| {
            if !fractional { return c.value; }
            // E-6, r=1/2. A truncated pass already carries the midpoint
            // in the integer magnitude. Only add half a unit when the
            // last plane was actually coded for this coefficient.
            let full = pass+1>=limit || (pass+2==limit && c.visited==1);
            2*c.value + if full { c.value.signum() } else { 0 }
        }));
    }
    Ok(result)
}

// T.814 §§7.1–7.3. The prefix grows forward, MEL and VLC share
// suffix bytes but approach from opposite directions.
struct Bits {
    bytes: Vec<u8>,
    index: usize,
}

impl Bits {
    fn get(&mut self, n:usize) -> R<u32> {
        let end = self.index+n;
        let bits = self.bytes.get(self.index..end).ok_or_else(|| super::bad("short HT bitstream"))?;
        self.index = end;
        Ok(bits.iter().rev().fold(0,|v,&b| 2*v+u32::from(b)))
    }

    fn prefix(&mut self) -> R<usize> {
        for n in 1..=3 {
            if self.get(1)?!=0 { return Ok(n); }
        }
        Ok(5)
    }

    fn symbol(&mut self, context:usize) -> R<usize> {
        static TABLE: std::sync::OnceLock<[[usize;128];16]> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut result = [[0;128];16];
            for &entry in VLC {
                let value = entry as usize;
                let len = (value>>20)&7;
                for code in ((value>>13)&127..128).step_by(1<<len) {
                    result[value>>23][code] = (len<<13)|(value&8191);
                }
            }
            result
        });
        let mut code = 0;
        for (i,&bit) in self.bytes[self.index..].iter().take(7).enumerate() { code |= usize::from(bit)<<i; }
        let entry = table[context][code];
        self.get(entry>>13)?;
        Ok(entry&8191)
    }
}

struct Runs {
    bits: Bits,
    zeros: usize,
    one: bool,
    state: usize,
}

impl Runs {
    fn next(&mut self) -> R<bool> {
        if self.zeros==0 && !self.one {
            let e = [0,0,0,1,1,1,2,2,2,3,3,4,5][self.state];
            if self.bits.get(1)?!=0 {
                self.zeros = 1<<e;
                self.state = (self.state+1).min(12);
            } else {
                self.one = true;
                self.state = self.state.saturating_sub(1);
                for _ in 0..e { self.zeros = 2*self.zeros+self.bits.get(1)? as usize; }
            }
        }
        if self.zeros>0 { self.zeros -= 1; Ok(false) }
        else { self.one = false; Ok(true) }
    }
}

fn streams(data:&[u8]) -> R<(Bits,Runs,Bits)> {
    let n = data.len();
    if !(2..65535).contains(&n) || data[n-1]==255 || data.windows(2).any(|v| v[0]==255 && v[1]>143) {
        return Err(super::bad("invalid HT cleanup segment"));
    }
    let suffix = usize::from(data[n-1])*16+usize::from(data[n-2]&15);
    if !(2..=n.min(4079)).contains(&suffix) { return Err(super::bad("invalid HT suffix length")); }
    let (prefix,tail) = data.split_at(n-suffix);
    if prefix.last()==Some(&255) { return Err(super::bad("unterminated HT prefix")); }
    let mut signs = Vec::new();
    let mut last = 0;
    for &b in prefix.iter().chain([255].iter()) {
        if last==255 && b>=128 { return Err(super::bad("HT magnitude stuffing")); }
        signs.extend((0..if last==255 {7} else {8}).map(|i| (b>>i)&1));
        last = b;
    }
    let mut mel = Vec::new();
    last = 0;
    for (i,&byte) in tail.iter().enumerate() {
        let b = match suffix-i { 1=>255,2=>byte|15,_=>byte };
        mel.extend((0..if last==255 {7} else {8}).rev().map(|j| (b>>j)&1));
        last = b;
    }
    let mut reverse = Vec::new();
    last = data[n-2]|15;
    reverse.extend((4..if last&112==112 {7} else {8}).map(|i| (last>>i)&1));
    for &b in tail[..suffix-2].iter().rev() {
        reverse.extend((0..if last>143 && b&127==127 {7} else {8}).map(|i| (b>>i)&1));
        last = b;
    }
    let bits = |bytes| Bits {bytes,index:0};
    Ok((bits(signs),Runs {bits:bits(mel),zeros:0,one:false,state:0},bits(reverse)))
}

pub(super) fn cleanup(data:&[u8],w:usize,h:usize,planes:usize,passes:usize,mb:usize,bmax:usize) -> R<Vec<i32>> {
    if !valid(w,h,0) || passes==0 || passes%3!=1 || planes>30 || passes/3>=planes {
        return Err(super::bad("invalid HT cleanup dimensions or precision"));
    }
    let (mut signs,mut runs,mut vlc) = streams(data)?;
    let low = planes-1-passes/3;
    let mut out = vec![0;w*h];
    let cols = w.div_ceil(2);
    let mut exponents = vec![[0usize;4];cols+2];
    let mut next = exponents.clone();
    for y in (0..h).step_by(2) {
        let mut west = 0usize;
        for start in (1..=cols).step_by(2) {
            let mut pair = [0usize;2];
            let count = (cols+1-start).min(2);
            for (j,symbol) in pair.iter_mut().take(count).enumerate() {
                let x = start+j;
                let ctx = if y==0 {
                    usize::from(west&3!=0)+(west>>2)*2
                } else {
                    usize::from(exponents[x-1][3]|exponents[x][1]!=0)
                        +2*usize::from(west&12!=0)+4*usize::from(exponents[x][3]|exponents[x+1][1]!=0)
                };
                if ctx!=0 || runs.next()? { *symbol = vlc.symbol(ctx+8*usize::from(y>0))?; }
                west = (*symbol>>8)&15;
            }
            let both = y==0 && pair.iter().all(|v| v&4096!=0);
            let extra = both && runs.next()?;
            let mut residual = [0usize;2];
            for j in 0..count {
                if pair[j]&4096!=0 {
                    residual[j] = if both && !extra && j==1 && residual[0]>2 { vlc.get(1)? as usize+1 }
                        else { vlc.prefix()? };
                }
            }
            for value in &mut residual[..count] {
                let bits = match *value {3=>1,5=>5,_=>0};
                *value += vlc.get(bits)? as usize + 2*usize::from(extra);
            }
            for j in 0..count {
                let x = start+j;
                let symbol = pair[j];
                let rho = (symbol>>8)&15;
                let mut prediction = 1;
                if y!=0 && rho.count_ones()>1 {
                    let a = exponents[x-1][3].max(exponents[x][1]);
                    let b = exponents[x][3].max(exponents[x+1][1]);
                    prediction = a.max(b).saturating_sub(1).max(1);
                }
                let bound = prediction+residual[j];
                if bound>31 { return Err(super::bad("HT coefficient exceeds precision")); }
                let mut e = [0usize;4];
                for (k,exp) in e.iter_mut().enumerate() {
                    if rho&(1<<k)==0 { continue; }
                    let (col,row) = (2*(x-1)+k/2,y+k%2);
                    if col>=w || row>=h { return Err(super::bad("significant HT padding")); }
                    let bits = bound-((symbol>>(4+k))&1);
                    let v = signs.get(bits)? | ((((symbol>>k)&1) as u32)<<bits);
                    let magnitude = 1+(v>>1);
                    if magnitude>=1<<(mb-low).min(bmax) { return Err(super::bad("HT magnitude out of range")); }
                    *exp = (32-(2*magnitude-1).leading_zeros()) as usize;
                    let sample = ((magnitude<<low)+((1<<low)>>1)) as i32;
                    out[row*w+col] = if v&1==0 { sample } else { -sample };
                }
                if residual[j]!=0 && !e.contains(&bound) { return Err(super::bad("inconsistent HT exponent")); }
                next[x] = e;
            }
        }
        std::mem::swap(&mut next,&mut exponents);
    }
    Ok(out)
}

// T.814 §§7.4–7.6. Propagate only from already significant samples
// and earlier scan positions. Newly significant samples have their
// sign coded at the end of each four-column group.
pub(super) fn refine(out:&mut [i32],w:usize,low:usize,data:&[u8],mag:bool,causal:bool) -> R<()> {
    if low==0 || data.len()>=2047 || data.last()==Some(&255) || data.windows(2).any(|v| v[0]==255 && v[1]>143) {
        return Err(super::bad("invalid HT refinement segment"));
    }
    let h = out.len()/w;
    let mut sp = Vec::new();
    let mut stuffed = usize::MAX;
    let mut mr = Vec::new();
    let mut last = 0;
    for &b in data {
        if last==255 && b>=128 { stuffed = stuffed.min(sp.len()); }
        sp.extend((0..if last==255 {7} else {8}).map(|i| (b>>i)&1));
        last = b;
    }
    last = 255;
    for &b in data.iter().rev() {
        mr.extend((0..if last>143 && b&127==127 {7} else {8}).map(|i| (b>>i)&1));
        last = b;
    }
    let count = sp.len();
    let mut signs = sp.into_iter();
    let mut bits = mr.into_iter().chain(std::iter::repeat(0));
    let mask = 1i32<<(low-1);
    let initial = out.iter().map(|&v| v!=0).collect::<Vec<_>>();
    for row in (0..h).step_by(4) {
        let end = (row+4).min(h);
        for col in (0..w).step_by(4) {
            let mut found = Vec::new();
            for x in col..(col+4).min(w) {
                for y in row..end {
                    let i = y*w+x;
                    if initial[i] {
                        if mag {
                            let delta = if bits.next()==Some(1) { 0 } else { -mask };
                            out[i] += out[i].signum()*(delta+(mask>>1));
                        }
                        continue;
                    }
                    let bottom = if causal { end } else { h };
                    let adjacent = (y.saturating_sub(1)..(y+2).min(bottom)).any(|r|
                        (x.saturating_sub(1)..(x+2).min(w)).any(|c| out[r*w+c]!=0));
                    if !adjacent { return Err(super::feature("incomplete HT propagation coverage")); }
                    if signs.next()==Some(1) {
                        out[i] = mask+(mask>>1);
                        found.push(i);
                    }
                }
            }
            for i in found { if signs.next()==Some(1) { out[i] = -out[i]; } }
        }
    }
    if count-signs.len()>stuffed { return Err(super::bad("HT refinement stuffing")); }
    Ok(())
}

// T.814 Annex C. Pack each normative tuple in context, length,
// little-endian codeword, offset, significance, known, implicit order.
// Bits 0..12 hold the decoded symbols. Bits 13..19 hold the codeword.
const VLC: &[u32] = &[
    0x040c100,0x077f111,0x0300200,0x07ff222,0x0522300,0x07bf322,0x073f331,0x0304400,
    0x0627444,0x051c500,0x0647544,0x071f551,0x0606600,0x07df600,0x075e700,0x079f722,
    0x061b720,0x0308800,0x067b888,0x063a900,0x065b900,0x0502a00,0x066ba88,0x07efaa2,
    0x076eb00,0x07afb11,0x0613b10,0x053cc00,0x072fccc,0x062bcc4,0x064bcc8,0x07ced00,
    0x074fd11,0x078fd54,0x070fdd8,0x07f6e00,0x0797e22,0x060bea8,0x0777ee4,0x07b6f00,
    0x0737f99,0x07d7fba,0x0757ffc,0x0673ff8,0x07e7fe6,0x0633fe2,0x0717ff5,0x0653ff4,
    0x0767ff1,0x0a00000,0x0c1c100,0x0f3f111,0x0c0c200,0x0e77222,0x0e36300,0x0e7b300,
    0x0c14400,0x0e57444,0x0e16500,0x0e67544,0x0fff551,0x0e26600,0x0e47600,0x0f7e700,
    0x0fbf722,0x0e07720,0x0c04800,0x0e3b888,0x0e5a900,0x0e1b900,0x0e6aa00,0x0e2ba88,
    0x0fdfaa2,0x0f5eb00,0x0f9fb11,0x0e23b10,0x0d02c00,0x0e4bc88,0x0e0bcc4,0x0f1ed00,
    0x0f2fd11,0x0e73d54,0x0fefdd8,0x0f6ee00,0x0fafe22,0x0e33ea8,0x0fcfee4,0x0f0ef00,
    0x0e53fb8,0x0f4ff88,0x0e13fa2,0x0e63fe4,0x0f8fff1,0x1200000,0x141c100,0x1637111,
    0x140c200,0x177f222,0x1656300,0x1667311,0x17ff332,0x1414400,0x1617444,0x1502500,
    0x175f555,0x1627551,0x1647554,0x1606600,0x17bf600,0x173e700,0x17df722,0x1623731,
    0x176f774,0x1404800,0x179f888,0x167a900,0x163b900,0x165aa00,0x161ba00,0x171eb00,
    0x17efb22,0x166bb20,0x162ac00,0x164bc44,0x17afcc8,0x172ed00,0x160bd88,0x1673dc4,
    0x17cfdd1,0x174ee00,0x17f7e22,0x1633e20,0x178ef00,0x1653ff1,0x1613f11,0x170ff32,
    0x1663f74,0x1777ff8,0x1b00000,0x1c08100,0x1e7b111,0x1d18200,0x1f9f222,0x1e3a300,
    0x1e0b311,0x1fff332,0x1d2c400,0x1e5b444,0x1d0c500,0x1d35555,0x1e1b551,0x1e6b554,
    0x1f7e600,0x1fbf644,0x1f3f662,0x1fde700,0x1f5f766,0x1e2b764,0x1fef773,0x1e4b771,
    0x1f1f772,0x1d14800,0x1f0f888,0x1e72900,0x1f6f911,0x1faf998,0x1e32a00,0x1e53a88,
    0x1f2faa2,0x1fceb00,0x1f4fbb1,0x1f8fb11,0x1e13b32,0x1ff7bb8,0x1e62c00,0x1e23c44,
    0x1f77cc8,0x1fb6d00,0x1f37d99,0x1f57dd5,0x1e43dd1,0x1fd7ddc,0x1e03dd4,0x1f97dd8,
    0x1f16e00,0x1fe7ee4,0x1f27e44,0x1e7dec8,0x1f67ee2,0x1fa6f00,0x1e1dfaa,0x1fc7fb9,
    0x1f07ffc,0x1d25ff8,0x1f47fe6,0x1e3dff5,0x1d05ff4,0x1f87ff3,0x1d39ff1,0x1e5dff2,
    0x2200000,0x241c100,0x277f111,0x240c200,0x2637222,0x2656300,0x267b322,0x27ff331,
    0x2414400,0x27bf444,0x2616500,0x2667500,0x2626600,0x2647600,0x273e700,0x27df744,
    0x2607740,0x2404800,0x263b888,0x2622900,0x27ef900,0x2502a00,0x275faaa,0x265baa2,
    0x261baa8,0x279eb00,0x271fbb2,0x266bb00,0x262ac00,0x264bc88,0x276fcc4,0x27aed00,
    0x270fd11,0x260bd10,0x272ee00,0x2673e44,0x2633ec8,0x27cfee2,0x274ef00,0x278ff99,
    0x2653f91,0x27f7f76,0x2613f72,0x2663fb8,0x2777ff4,0x2b00000,0x2d34100,0x2fff111,
    0x2d14200,0x2e3b222,0x2e5a300,0x2fbf333,0x2e73332,0x2f7f331,0x2d24400,0x2f3f444,
    0x2e1a500,0x2e6b544,0x2fdf551,0x2e2a600,0x2e4b622,0x2f5f664,0x2f9e700,0x2faf766,
    0x2e0b764,0x2f1f773,0x2fef772,0x2f6f771,0x2d04800,0x2e33888,0x2e4c900,0x2f2f988,
    0x2fcf991,0x2d38a00,0x2e53aaa,0x2e13aa2,0x2e63aa8,0x2f4eb00,0x2f0fb99,0x2e23b98,
    0x2f8fbb3,0x2e43bb2,0x2ff7bb1,0x2e02c00,0x2e7dc88,0x2f77cc4,0x2fb6d00,0x2fd7d99,
    0x2e3dd98,0x2f37dd5,0x2e5ddd4,0x2f57dd1,0x2f96e00,0x2f17e66,0x2f67eea,0x2e1dee2,
    0x2fe7eec,0x2e6dee8,0x2fa7ee4,0x2f26f00,0x2f87f77,0x2e2df76,0x2fc7f75,0x2f47ffc,
    0x2d19ff4,0x2f07fd9,0x2f7bffa,0x2d29ff8,0x2ffbff3,0x2d09ff2,0x2e0dff1,0x3300000,
    0x3408100,0x3607111,0x3518200,0x361b222,0x3534300,0x367b333,0x363b331,0x365b332,
    0x3514400,0x377f444,0x366a500,0x362b511,0x37ff554,0x364a600,0x37bf622,0x373f664,
    0x37de700,0x379f766,0x360b764,0x375f773,0x366d771,0x37ef772,0x3524800,0x371f888,
    0x3672900,0x376f911,0x37af998,0x3632a00,0x3653a22,0x372faa8,0x37ceb00,0x378fb99,
    0x3613b91,0x374fbba,0x3663bb2,0x37f7bb8,0x3622c00,0x370fccc,0x3643cc8,0x3777cc4,
    0x37b6d00,0x3767d55,0x3603d54,0x3737dc8,0x37d7dd1,0x3756e00,0x3797ee2,0x3717e22,
    0x37e7eec,0x367dee8,0x37a7ee4,0x3726f00,0x363df66,0x365dfea,0x361dff3,0x3505ff2,
    0x37c7fb9,0x362dffc,0x360dff8,0x3747ff5,0x3539ff1,0x364dff4,0x3d24000,0x3e0a100,
    0x3fff111,0x3e72200,0x3f7f222,0x3fbe300,0x3f3f333,0x3fdf332,0x3f5f331,0x3f9e400,
    0x3f1f444,0x3fae500,0x3e33511,0x3fef554,0x3f6e600,0x3e53600,0x3f2e700,0x3fcf766,
    0x3f4f773,0x3f8f772,0x3f37775,0x3e13771,0x3f0f774,0x3ff6800,0x3f77888,0x3fb6900,
    0x3e63900,0x3fa6a00,0x3e23a22,0x3fd7aa8,0x3f56b00,0x3f97b99,0x3f17bb3,0x3fe7bb1,
    0x3f67bba,0x3e43bb2,0x3f27bb8,0x3fc6c00,0x3f47c88,0x3f87cc4,0x3f06d00,0x3ffbd99,
    0x3fbbdd5,0x3e03dd1,0x3f7bddc,0x3e7ddd4,0x3f3bdd8,0x3fdae00,0x3f5be66,0x3f1beea,
    0x3e3dee2,0x3f9beec,0x3e1dee8,0x3febee4,0x3f2af00,0x3d0dfff,0x3f6bffd,0x3fabff7,
    0x3d35ff5,0x3f4bffb,0x3d15ff3,0x3e5dff9,0x3c01ff1,0x3fcbffe,0x3e6dff6,0x3d05ffa,
    0x3c19ff2,0x3e2dffc,0x3c09ff8,0x3c11ff4,
    0x4300100,0x464f111,0x430c200,0x462f222,0x451a300,0x4677300,0x4304400,0x460f444,
    0x452a500,0x4657500,0x4502600,0x47ff600,0x473e700,0x4637700,0x4308800,0x450b888,
    0x4532900,0x4627900,0x4512a00,0x4617a88,0x477faa2,0x47beb00,0x4667b00,0x4522c00,
    0x4647c88,0x47dfcc4,0x471ed00,0x4607d00,0x475ee00,0x479fe44,0x467be40,0x47eef00,
    0x476ff11,0x463bf10,0x4900000,0x4c0a100,0x4fff111,0x4c12200,0x4f3f222,0x4d3a300,
    0x4f7f311,0x4fbf332,0x4d1a400,0x4f6f444,0x4e06500,0x4fdf500,0x4f5e600,0x4f9f600,
    0x4f1e700,0x4fef700,0x4c02800,0x4f2f888,0x4e16900,0x4faf900,0x4e66a00,0x4fcfa00,
    0x4f4eb00,0x4f57b00,0x4e26c00,0x4f8fc00,0x4f0ed00,0x4ff7d00,0x4f76e00,0x4fb7e00,
    0x4f36f00,0x4fd7f44,0x4e47f40,0x5100000,0x5412100,0x57ff111,0x5402200,0x5647222,
    0x567a300,0x577f322,0x573f331,0x552a400,0x57bf444,0x5606500,0x57df500,0x575e600,
    0x579f600,0x571e700,0x572f700,0x550a800,0x57ef888,0x576e900,0x57af900,0x563aa00,
    0x57f7aaa,0x565baa2,0x57cfaa8,0x574eb00,0x578fbb2,0x570fb00,0x561ac00,0x5777c00,
    0x57b6d00,0x5737d00,0x57d6e00,0x5757e44,0x5797e40,0x5716f00,0x57e7f44,0x5767f51,
    0x57a7f72,0x5727ff8,0x5a00000,0x5c14100,0x5e17111,0x5c04200,0x5e47222,0x5d1c300,
    0x5fff333,0x5e67332,0x5e27331,0x5d2c400,0x5f7f444,0x5e06500,0x5e7b511,0x5f3f554,
    0x5e3a600,0x5fbf600,0x5e5a700,0x5f5f744,0x5e3d751,0x5fdf772,0x5d0c800,0x5f9f888,
    0x5e1a900,0x5e6b900,0x5e2aa00,0x5e4ba22,0x5f1faa8,0x5e0ab00,0x5e73b88,0x5f2fbb3,
    0x5e33bb2,0x5fefbb1,0x5e52c00,0x5e13c00,0x5f6ed00,0x5fafd44,0x5e63d40,0x5fcee00,
    0x5f4fe44,0x5f8fec8,0x5fd7ee2,0x5e22f00,0x5f0ff66,0x5ff7f73,0x5f77ffa,0x5e43ff2,
    0x5e03ff8,0x5fb7fa8,0x5f37ff5,0x5e7dff1,0x5f57ff4,0x6100000,0x651a100,0x67ff111,
    0x652a200,0x677f222,0x67be300,0x67df300,0x6412400,0x6647444,0x6666500,0x673f500,
    0x6626600,0x675f600,0x679e700,0x67af700,0x6402800,0x671f888,0x67ee900,0x676f900,
    0x663aa00,0x672fa00,0x67ceb00,0x67d7b00,0x650ac00,0x674fccc,0x678fcc8,0x670fcc4,
    0x67f6d00,0x6777d00,0x67b6e00,0x6737e22,0x6607e20,0x6756f00,0x6797f11,0x6717f32,
    0x667bf30,0x6a00000,0x6d3c100,0x6e77111,0x6d14200,0x6f7f222,0x6e36300,0x6e17300,
    0x6c04400,0x6e57444,0x6d1c500,0x6e67544,0x6fff551,0x6e26600,0x6fdf600,0x6e46700,
    0x6fbf722,0x6e2b720,0x6d2c800,0x6e07888,0x6e7a900,0x6f3f900,0x6e3aa00,0x6e5ba00,
    0x6e1ab00,0x6f9fb11,0x6e6bb10,0x6d0cc00,0x6e4bc44,0x6f5fcc8,0x6e0ad00,0x6fefd11,
    0x6e73d54,0x6f1fdd8,0x6e32e00,0x6fafe22,0x6e03ea8,0x6f6fee4,0x6d34f00,0x6f2ff99,
    0x6fcffd5,0x6f0fff3,0x6e53ff1,0x6f4ff76,0x6e13ffc,0x6e63ff4,0x6f8fffa,0x6e23ff8,
    0x6e43ff2,0x7300000,0x7404100,0x7607111,0x7418200,0x767b222,0x763a300,0x761b322,
    0x77ff331,0x7408400,0x765b444,0x7514500,0x766b544,0x775f551,0x762a600,0x777f622,
    0x77bf664,0x764a700,0x7653722,0x773f731,0x77df774,0x752c800,0x760b888,0x7672900,
    0x7633900,0x750ca00,0x771faaa,0x7613aa2,0x779faa8,0x761cb00,0x77efbb2,0x776fb22,
    0x77afba8,0x778fbb1,0x7534c00,0x772fccc,0x77cfcc8,0x774fcc4,0x7662d00,0x770fdd4,
    0x77f7d44,0x7777dc8,0x7757dd1,0x7622e00,0x77b7ee4,0x7737e44,0x77d7eea,0x7643ee8,
    0x7767ee2,0x7602f00,0x7797f33,0x7717f76,0x77e7ffa,0x767dff2,0x77a7fb9,0x77c7ffc,
    0x763dff8,0x7727ff5,0x765dff4,0x7747ff1,0x7c08000,0x7e66100,0x7e27111,0x7e46200,
    0x7fff222,0x7e06300,0x7f7f311,0x7fdf332,0x7e5a400,0x7fbf444,0x7d2c500,0x7e7b511,
    0x7f3f554,0x7e3a600,0x7fef600,0x7d0c700,0x7f5f774,0x7f9f744,0x7f1f773,0x7e1b771,
    0x7faf772,0x7e6a800,0x7f6f888,0x7e2a900,0x7f4f900,0x7e4aa00,0x7e53a00,0x7d34b00,
    0x7f2fbb1,0x7fcfb11,0x7e0bb32,0x7ff7bb8,0x7e72c00,0x7e33c00,0x7d18d00,0x7f8fdd1,
    0x7f0fd11,0x7e13d54,0x7f37dd8,0x7e62e00,0x7f77ee2,0x7fb7e22,0x7e7dea8,0x7f17ee4,
    0x7b00f00,0x7fd7fff,0x7f57ff7,0x7f97ffb,0x7e23ff3,0x7e43f76,0x7e03ffa,0x7d15ff2,
    0x7e3dfb9,0x7e1dffc,0x7d25ff8,0x7e5dff5,0x7d05ff1,0x7d39ff4,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ht_single_quad_and_refinement() {
        // T.814 Table C.1, context 0, rho=1. Two suffix bytes.
        for sign in [0,1] {
            let block = cleanup(&[sign,0x62,0],1,1,1,1,1,8).unwrap();
            assert_eq!(block,[if sign==0 {1} else {-1}]);
        }
        assert!(cleanup(&[0,0x61,0],1,1,1,1,1,8).is_err());
        let mut block = [3,0];
        refine(&mut block,2,1,&[3,0],true,false).unwrap();
        assert_eq!(block,[2,-1]);
    }

    #[test]
    fn fractional_midpoint_is_applied_once() {
        let data = [0x15,0,0x14,0x1f];
        for (passes,twice) in [(1,[24,0,0,0]),(8,[22,3,6,-14]),(10,[21,3,7,-15])] {
            assert_eq!(coefficients(&[(&data,passes)],1,4,0,4,0,true).unwrap(),twice);
        }
    }

    #[test]
    fn table_d6_and_midpoints() {
        // Table D.6 expressed as one column in an otherwise empty block.
        // The four bytes were also checked with a one-resolution grayscale
        // codestream from an independent encoder.
        let samples = [10, 1, 3, -7];
        let (bytes, passes) = encode(&samples, 1, 4, 0).unwrap();
        assert_eq!(passes, 10);
        assert_eq!(bytes, [0x15, 0, 0x14, 0x1f]);
        for (count, expected) in [
            (1, [12, 0, 0, 0]),
            (3, [10, 0, 0, 0]),
            (4, [10, 0, 0, -6]),
            (5, [10, 0, 3, -6]),
            (6, [11, 0, 3, -7]),
            (8, [11, 1, 3, -7]),
            (10, samples),
        ] {
            assert_eq!(decode(&bytes, 1, 4, 0, 4, count, 0).unwrap(), expected);
        }
    }

    #[test]
    fn context_orientations_and_causal_stripes() {
        assert_eq!(significance(2, 0), 8);
        assert_eq!(significance(2, 1), 4);
        assert_eq!(significance(2, 2), 8);
        assert_eq!(significance(2, 3), 2);
        assert_eq!(significance(16 * 2 + 4, 3), 7);
        assert_eq!(sign_label(-2, 1), (11, true));
        assert_eq!(sign_label(0, -1), (10, true));
        for (style, expected) in [(0, 4), (8, 0)] {
            let mut b = Block::new(1, 5, 0, style);
            let i = 5 * b.stride + 1;
            b.sign(&mut mq::Encoder::new(), i, 1, 0);
            assert_eq!(b.cells[i - b.stride].neighbours, expected);
        }
    }

    #[test]
    fn partial_stripes_full_precision_and_empty() {
        let empty = encode(&[0; 12], 4, 3, 0).unwrap();
        assert_eq!(empty, (vec![], 0));
        assert_eq!(decode(&[], 4, 3, 0, 0, 0, 0).unwrap(), [0; 12]);
        let samples: Vec<_> = (0..4096i32).map(|n| match n % 97 {
            0 => i32::MAX,
            1 => -i32::MAX,
            _ => (n * 117 % 201) - 100,
        }).collect();
        for band in 0..4 {
            for (w, h) in [(64, 64), (41, 17), (3, 2)] {
                let src = &samples[..w * h];
                let (bytes, count) = encode(src, w, h, band).unwrap();
                assert_eq!(count, 91);
                assert!(bytes.windows(2).all(|p| p[0] != 0xff || p[1] < 0x90));
                assert_ne!(bytes.last(), Some(&0xff));
                assert_eq!(decode(&bytes, w, h, band, 31, count, 0).unwrap(), src);
            }
        }
    }

    #[test]
    fn bypass_has_unpredicted_sign_and_stuffed_bit() {
        let mut b = Block::new(2, 1, 0, 1);
        b.cells[5].source = -16;
        b.cells[6].source = -1;
        let mut enc = mq::Encoder::new();
        for n in 0..10 {
            b.pass(&mut enc, n, 5).unwrap();
        }
        // The fifth plane contributes raw significance 1, sign 1 and
        // refinement 0. The last cleanup has no decisions.
        let first = enc.finish();
        let segments: &[(&[u8], usize)] = &[(&first, 10), (&[0xc0], 2), (&[], 1)];
        assert_eq!(decode_segments(segments, 2, 1, 0, 5, 1).unwrap(), [-16, -1]);
        let mut raw = Raw { bytes: &[0xff, 0x40], current: 0, left: 0 };
        for _ in 0..9 {
            assert!(raw.bit(0, false));
        }
        assert!(!raw.bit(0, false));
    }

    #[test]
    fn pass_termination_reset_and_segmentation() {
        let mut b = Block::new(1, 4, 0, 2 | 4 | 32);
        for (i, v) in [10, 1, 3, -7].into_iter().enumerate() {
            b.cells[(i + 1) * 3 + 1].source = v;
        }
        let mut parts = Vec::new();
        for n in 0..10 {
            let mut coder = mq::Encoder::new();
            b.pass(&mut coder, n, 4).unwrap();
            parts.push(coder.finish());
        }
        let segments: Vec<_> = parts.iter().map(|s| (s.as_slice(), 1)).collect();
        assert_eq!(decode_segments(&segments, 1, 4, 0, 4, b.style).unwrap(), [10, 1, 3, -7]);
        let mut bad = mq::Encoder::new();
        bad.bit(0, true);
        bad.bit(9, false);
        for v in [true, false, true, true] {
            bad.bit(UNIFORM, v);
        }
        assert!(decode(&bad.finish(), 1, 1, 0, 1, 1, 32).is_err());
    }

    #[test]
    fn bounds_and_marker_emulation() {
        assert!(encode(&[i32::MIN], 1, 1, 0).is_err());
        assert!(decode(&[0xff, 0x90], 1, 1, 0, 1, 1, 0).is_err());
        assert!(decode(&[], usize::MAX, 11, 0, 1, 1, 0).is_err());
        assert!(decode(&[], 11, 11, 4, 1, 1, 0).is_err());
        assert!(decode(&[], 11, 11, 0, 2, usize::MAX, 0).is_err());
        assert!(decode(&[], 1, 1, 0, 2, 4, 4).is_err());
    }
}
