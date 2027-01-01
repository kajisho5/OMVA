//! Residual coding (§7.3.8.11). Sub-blocks and their coefficients are
//! visited backwards, starting at the signalled last nonzero coefficient.

use super::*;
use super::cabac::Cabac;
use super::tables::*;
use super::transform::scan;

fn last(c: &mut Cabac, log: usize, chroma: bool, vertical: bool) -> R<(usize, usize)> {
    let (offset, shift) = if chroma { (15, log - 2) } else { (3 * (log - 2) + ((log - 1) >> 2), (log + 1) >> 2) };
    let mut coords = [0, 0];
    for (value, base) in coords.iter_mut().zip([LAST_X, LAST_Y]) {
        while *value < 2 * log - 1 && c.bin(base + offset + (*value >> shift))? {
            *value += 1;
        }
    }
    for v in &mut coords {
        if *v > 3 {
            let len = (*v >> 1) - 1;
            *v = ((2 + (*v & 1)) << len) + c.fixed(len as u32)? as usize;
        }
    }
    if vertical { coords.swap(0, 1); }
    Ok((coords[0], coords[1]))
}

fn significant(x: usize, y: usize, n: usize, neighbours: usize, chroma: bool, direction: u8, special: bool) -> usize {
    let base = SIG + if chroma { 27 } else { 0 };
    if special { return SIG + 42 + chroma as usize; }
    if n == 4 {
        return base + [0,1,4,5,2,3,4,5,6,6,8,8,7,7,8,8][4*y+x];
    }
    if x + y == 0 { return base; }
    let (a, b) = (x % 4, y % 4);
    let ctx = match neighbours {
        0 => match a + b { 0 => 2, 1 | 2 => 1, _ => 0 },
        1 => 2usize.saturating_sub(b),
        2 => 2usize.saturating_sub(a),
        _ => 2,
    };
    let offset = if chroma {
        if n == 8 { 9 } else { 12 }
    } else {
        let group = if x >= 4 || y >= 4 { 3 } else { 0 };
        group + if n != 8 { 21 } else if direction == 0 { 9 } else { 15 }
    };
    base + ctx + offset
}

pub fn exp_golomb(c: &mut Cabac, order: u32, extended: Option<u32>) -> R<u32> {
    let limit = extended.map_or(31, |range| 28 - range);
    let prefix = c.unary(limit)?;
    let suffix = if prefix == limit { extended.unwrap_or(32) } else { prefix + order };
    require(prefix + order <= 30 && suffix <= 30, "overlong CABAC Exp-Golomb value")?;
    Ok((((1 << prefix) - 1) << order) + c.fixed(suffix)?)
}

struct Coding {
    chroma: bool,
    bypass: bool,
    hide: bool,
    align: bool,
    persistent: bool,
    extended: Option<u32>,
    previous_large: bool,
}

impl Coding {
    fn levels(&mut self, c: &mut Cabac, positions: &[usize], group: usize) -> R<[i32; 16]> {
        let set = 2 * (!self.chroma && group != 0) as usize + self.previous_large as usize;
        let mut state = 1;
        let mut first = None;
        let mut escape = positions.len() > 8;
        let mut levels = [1; 16];
        for (i, v) in levels.iter_mut().take(positions.len().min(8)).enumerate() {
            if c.bin(GT1 + 16 * self.chroma as usize + 4 * set + state)? {
                state = 0;
                *v = 2;
                if first.is_none() { first = Some(i); } else { escape = true; }
            } else if state != 0 { state = 3.min(state + 1); }
        }
        self.previous_large = state == 0;
        if let Some(at) = first {
            if c.bin(GT2 + 4 * self.chroma as usize + set)? {
                levels[at] = 3;
                escape = true;
            }
        }
        if escape && self.align { c.align_bypass()?; }
        let len = positions.len();
        let hidden = self.hide && positions[0] - positions[len-1] > 3;
        let signs = len - hidden as usize;
        let flags = c.fixed(signs as u32)?;
        let sb = 2 * !self.chroma as usize + self.bypass as usize;
        let mut rice = if self.persistent { c.contexts.rice[sb] / 4 } else { 0 };
        let mut initial = true;
        let mut sum = 0;
        for (i, value) in levels.iter_mut().take(len).enumerate() {
            let threshold = if i >= 8 { 1 } else if first == Some(i) { 3 } else { 2 };
            if *value == threshold {
                require(rice <= 22, "Rice parameter exceeds transform range")?;
                let prefix = c.unary(4)?;
                let tail = if prefix < 4 { c.fixed(rice)? } else { exp_golomb(c, rice + 1, self.extended)? };
                let extra = (prefix << rice) + tail;
                require(extra <= 1 << self.extended.unwrap_or(15), "coefficient magnitude exceeds transform range")?;
                if initial && self.persistent {
                    let stat = &mut c.contexts.rice[sb];
                    if extra >= 3 << rice { *stat += 1; }
                    else if 2 * extra < 1 << rice { *stat = stat.saturating_sub(1); }
                }
                initial = false;
                *value += extra as i32;
                if *value > 3 << rice && (rice < 4 || self.persistent) { rice += 1; }
            }
            sum += *value;
            let negative = if i == signs { sum & 1 != 0 } else { flags & (1 << (signs - 1 - i)) != 0 };
            if negative { *value = -*value; }
            let limit = 1 << self.extended.unwrap_or(15);
            require((-limit..limit).contains(value), "transform coefficient outside range")?;
        }
        Ok(levels)
    }
}

pub fn coefficients(c: &mut Cabac, s: &Sps, p: &Pps, n: usize, plane: usize, mode: Option<u8>,
                    lossless: bool, skip: bool, rdpcm: bool) -> R<Vec<i32>> {
    let chroma = plane != 0;
    let direction = if n == 4 || (n == 8 && (!chroma || s.format == 3)) {
        match mode { Some(6..=14) => 2, Some(22..=30) => 1, _ => 0 }
    } else { 0 };
    let (x, y) = last(c, n.ilog2() as usize, chroma, direction == 2)?;
    let side = n / 4;
    let groups = scan(side, direction);
    let order = scan(4, direction);
    let last_group = groups.iter().position(|&g| g == y / 4 * side + x / 4).ok_or_else(|| invalid("invalid last group"))?;
    let last_pos = order.iter().position(|&i| i == y % 4 * 4 + x % 4).ok_or_else(|| invalid("invalid last position"))?;
    let mut coding = Coding {
        chroma, bypass: lossless || skip, hide: p.sign_hiding && !lossless && !rdpcm, previous_large: false,
        align: s.range.align, persistent: s.range.rice,
        extended: s.range.extended.then_some(15.max(s.depths[chroma as usize] + 6)),
    };
    let mut seen = [false; 64];
    let mut block = vec![0; n*n];
    for index in (0..=last_group).rev() {
        let g = groups[index];
        let (gx, gy) = (g % side, g / side);
        let right = gx + 1 < side && seen[g+1];
        let below = gy + 1 < side && seen[g+side];
        let neighbours = right as usize + 2 * below as usize;
        let inferred = index != 0 && index != last_group;
        if inferred && !c.bin(GROUP + 2 * chroma as usize + (right || below) as usize)? { continue; }
        seen[g] = true;
        let at = |j: usize| (4 * gy + order[j] / 4) * n + 4 * gx + order[j] % 4;
        let mut positions = Vec::new();
        let count = if index == last_group {
            positions.push(last_pos);
            last_pos
        } else { 16 };
        for j in (0..count).rev() {
            let pos = at(j);
            if (j == 0 && inferred && positions.is_empty()) ||
                c.bin(significant(pos % n, pos / n, n, neighbours, chroma, direction, s.range.skip_context && coding.bypass))? {
                positions.push(j);
            }
        }
        if !positions.is_empty() {
            let levels = coding.levels(c, &positions, index)?;
            for (&j, value) in positions.iter().zip(levels) { block[at(j)] = value; }
        }
    }
    Ok(block)
}
