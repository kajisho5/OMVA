//! RFC 1950 zlib streams with RFC 1951 fixed, dynamic and stored blocks.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

const WINDOW: usize = 32768;
const BLOCK: usize = 65535;
const END: usize = 256;
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

struct Writer {
    bytes: Vec<u8>,
    bits: u32,
    pending: u8,
}

impl Writer {
    fn put(&mut self, value: u16, width: u8) {
        self.bits |= u32::from(value) << self.pending;
        self.pending += width;
        while self.pending >= 8 {
            self.bytes.push(self.bits as u8);
            self.bits >>= 8;
            self.pending -= 8;
        }
    }

    fn align(&mut self) {
        if self.pending != 0 {
            self.put(0, 8 - self.pending);
        }
    }
}

// RFC 1951 §3.2.2. Only Huffman codes go into the bit stream MSB first.
fn codes(lengths: &[u8]) -> Vec<(u16, u8)> {
    let mut next = [0u16; 16];
    for &n in lengths {
        if n != 0 {
            next[n as usize] += 1;
        }
    }
    let mut code = 0;
    for count in &mut next[1..] {
        let n = *count;
        *count = code << 1;
        code = *count + n;
    }
    lengths.iter().map(|&n| {
        if n == 0 {
            return (0, 0);
        }
        let value = &mut next[n as usize];
        let reversed = value.reverse_bits() >> (16 - n);
        *value += 1;
        (reversed, n)
    }).collect()
}

// Merge the two lightest subtrees, breaking ties by symbol then creation
// order. If the tree is too tall, halve weights rounding up and retry.
// Eventually all live symbols have weight one and the tree fits.
fn lengths(freq: &[u32], limit: u8) -> Vec<u8> {
    let mut weights = freq.to_vec();
    let mut heap = BinaryHeap::new();
    let mut parent = vec![0; 2 * freq.len()];
    loop {
        for (i, &weight) in weights.iter().enumerate() {
            if weight > 0 {
                heap.push(Reverse((weight, i)));
            }
        }
        if heap.len() <= 1 {
            return weights.iter().map(|&v| u8::from(v > 0)).collect();
        }
        let mut root = weights.len();
        while heap.len() > 1 {
            let Reverse((a, i)) = heap.pop().unwrap();
            let Reverse((b, j)) = heap.pop().unwrap();
            parent[i] = root;
            parent[j] = root;
            heap.push(Reverse((a + b, root)));
            root += 1;
        }
        heap.clear();
        let mut depth = vec![0; root];
        for i in (0..root - 1).rev() {
            if i >= weights.len() || weights[i] > 0 {
                depth[i] = depth[parent[i]] + 1;
            }
        }
        depth.truncate(weights.len());
        if depth.iter().all(|&n| n <= limit) {
            return depth;
        }
        for w in &mut weights {
            *w = w.div_ceil(2);
        }
    }
}

fn fixed() -> Vec<u8> {
    let mut lengths = vec![8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    lengths
}

// The length and distance tables (§3.2.5) double the span of a symbol
// every four and two entries respectively, after the initial unit spans.
fn slot(value: u16, group_bits: u32) -> (usize, u16, u8) {
    let n = (16 - value.leading_zeros()).saturating_sub(group_bits + 1);
    let symbol = (n << group_bits) + u32::from(value >> n);
    (symbol as usize, value & ((1 << n) - 1), n as u8)
}

fn length_slot(len: u16) -> (usize, u16, u8) {
    if len == 258 {
        return (285, 0, 0);
    }
    let (index, value, bits) = slot(len - 3, 2);
    (257 + index, value, bits)
}

// A zero distance denotes a literal. Otherwise value is a match length.
#[derive(Clone, Copy)]
struct Token {
    value: u16,
    distance: u16,
}

struct Matches {
    heads: Vec<usize>,
    links: Vec<u16>,
}

impl Matches {
    fn new(size: usize) -> Self {
        let buckets = size.clamp(64, 65536).next_power_of_two();
        Self { heads: vec![0; buckets], links: vec![0; size.min(WINDOW)] }
    }

    fn bucket(&self, data: &[u8], pos: usize) -> usize {
        let key = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], 0]);
        (key.wrapping_mul(0x9e37_79b1) >> 16) as usize & (self.heads.len() - 1)
    }

    fn insert(&mut self, data: &[u8], pos: usize) {
        let bucket = self.bucket(data, pos);
        let last = self.heads[bucket];
        // Positions are biased by one so the first byte can be matched.
        let gap = pos + 1 - last;
        self.links[pos % WINDOW] = if last > 0 && gap <= WINDOW { gap as u16 } else { 0 };
        self.heads[bucket] = pos + 1;
    }

    fn longest(&self, data: &[u8], pos: usize, end: usize) -> Token {
        let limit = (end - pos).min(258);
        let mut best = Token { value: 2, distance: 0 };
        let mut candidate = self.heads[self.bucket(data, pos)];
        // RFC 1951 §4. Visit recent candidates first, with bounded work
        // even on an input deliberately producing long hash chains.
        for _ in 0..24 {
            if candidate == 0 || pos + 1 - candidate > WINDOW {
                break;
            }
            let at = candidate - 1;
            let n = best.value as usize;
            if data[at + n] == data[pos + n] && data[at..at + 2] == data[pos..pos + 2] {
                let mut len = 2;
                while len + 8 <= limit && data[at + len..at + len + 8] == data[pos + len..pos + len + 8] {
                    len += 8;
                }
                while len < limit && data[at + len] == data[pos + len] {
                    len += 1;
                }
                if len > n {
                    best = Token { value: len as u16, distance: (pos - at) as u16 };
                    if len == limit || len >= 128 {
                        break;
                    }
                }
            }
            let gap = self.links[at % WINDOW];
            if gap == 0 {
                break;
            }
            candidate -= usize::from(gap);
        }
        // A distant three-byte match can cost more than the literals.
        if best.value == 3 && best.distance > 4096 {
            best.distance = 0;
        }
        best
    }

    fn parse(&mut self, data: &[u8], mut pos: usize, end: usize, tokens: &mut Vec<Token>) {
        tokens.clear();
        let mut saved = None;
        while pos < end {
            let mut consumed = 1;
            let mut token = Token { value: u16::from(data[pos]), distance: 0 };
            if pos + 3 <= end {
                let found = saved.take().unwrap_or_else(|| self.longest(data, pos, end));
                self.insert(data, pos);
                if found.distance != 0 {
                    // One step of lazy matching for short strings.
                    if found.value < 32 && pos + 4 <= end {
                        let next = self.longest(data, pos + 1, end);
                        if next.value > found.value {
                            saved = Some(next);
                        }
                    }
                    if saved.is_none() {
                        token = found;
                        consumed = usize::from(found.value);
                    }
                }
            } else if pos + 3 <= data.len() {
                self.insert(data, pos);
            }
            for i in pos + 1..(pos + consumed).min(data.len().saturating_sub(2)) {
                self.insert(data, i);
            }
            tokens.push(token);
            pos += consumed;
        }
    }
}

fn run_lengths(lengths: &[u8]) -> Vec<(usize, u16, u8)> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < lengths.len() {
        let n = lengths[i];
        let start = i;
        while i < lengths.len() && lengths[i] == n {
            i += 1;
        }
        let mut left = i - start;
        if n != 0 {
            runs.push((n as usize, 0, 0));
            left -= 1;
        }
        while left >= 3 {
            let (symbol, base, max, extra) = if n != 0 {
                (16, 3, 6, 2)
            } else if left >= 11 {
                (18, 11, 138, 7)
            } else {
                (17, 3, 10, 3)
            };
            let count = left.min(max);
            runs.push((symbol, (count - base) as u16, extra));
            left -= count;
        }
        for _ in 0..left {
            runs.push((n as usize, 0, 0));
        }
    }
    runs
}

// Return the header as (wire value, width) pairs, so its exact cost
// can be included when choosing the block type.
fn header(lit: &[u8], dist: &[u8]) -> Vec<(u16, u8)> {
    let hlit = lit.iter().rposition(|&n| n > 0).unwrap_or(END) + 1;
    let hdist = dist.iter().rposition(|&n| n > 0).unwrap_or(0) + 1;
    let runs = run_lengths(&[&lit[..hlit], &dist[..hdist]].concat());
    let mut freq = [0; 19];
    for &(symbol, _, _) in &runs {
        freq[symbol] += 1;
    }
    // The code-length tree must be complete even in a degenerate case.
    if freq.iter().filter(|&&n| n > 0).count() == 1 {
        freq[0] += 1;
        freq[16] += 1;
    }
    let lens = lengths(&freq, 7);
    let tree = codes(&lens);
    let hclen = (ORDER.iter().rposition(|&i| lens[i] != 0).unwrap_or(0) + 1).max(4);
    let mut fields = vec![((hlit - 257) as u16, 5), ((hdist - 1) as u16, 5),
                          ((hclen - 4) as u16, 4)];
    for &i in &ORDER[..hclen] {
        fields.push((u16::from(lens[i]), 3));
    }
    for (symbol, value, bits) in runs {
        fields.push(tree[symbol]);
        if bits != 0 {
            fields.push((value, bits));
        }
    }
    fields
}

fn cost(freq: &[u32], lens: &[u8]) -> usize {
    freq.iter().zip(lens).map(|(&n, &len)| n as usize * len as usize).sum()
}

fn block(out: &mut Writer, source: &[u8], tokens: &[Token], last: bool) {
    let mut literals = [0; 286];
    let mut distances = [0; 30];
    let mut extra = 0;
    literals[END] = 1;
    for t in tokens {
        if t.distance == 0 {
            literals[t.value as usize] += 1;
        } else {
            let (l, _, lb) = length_slot(t.value);
            let (d, _, db) = slot(t.distance - 1, 1);
            literals[l] += 1;
            distances[d] += 1;
            extra += usize::from(lb + db);
        }
    }
    let lit = lengths(&literals, 15);
    let dist = lengths(&distances, 15);
    let fields = header(&lit, &dist);
    let dynamic_bits = cost(&literals, &lit) + cost(&distances, &dist) + extra
        + fields.iter().map(|&(_, n)| n as usize).sum::<usize>();
    let fixed_lit = fixed();
    let fixed_dist = [5; 32];
    let fixed_bits = cost(&literals, &fixed_lit) + cost(&distances, &fixed_dist) + extra;
    out.put(u16::from(last), 1);
    let pad = (8 - (out.pending as usize + 2) % 8) % 8;
    let stored_bits = pad + 32 + source.len() * 8;
    if stored_bits <= fixed_bits.min(dynamic_bits) {
        out.put(0, 2);
        out.align();
        let n = source.len() as u16;
        out.bytes.extend_from_slice(&n.to_le_bytes());
        out.bytes.extend_from_slice(&(!n).to_le_bytes());
        out.bytes.extend_from_slice(source);
        return;
    }
    let (lc, dc) = if dynamic_bits < fixed_bits {
        out.put(2, 2);
        for (v, n) in fields {
            out.put(v, n);
        }
        (codes(&lit), codes(&dist))
    } else {
        out.put(1, 2);
        (codes(&fixed_lit), codes(&fixed_dist))
    };
    for t in tokens {
        if t.distance == 0 {
            let (code, width) = lc[t.value as usize];
            out.put(code, width);
        } else {
            let (l, lv, lb) = length_slot(t.value);
            let (d, dv, db) = slot(t.distance - 1, 1);
            let (code, width) = lc[l];
            out.put(code, width);
            out.put(lv, lb);
            let (code, width) = dc[d];
            out.put(code, width);
            out.put(dv, db);
        }
    }
    let (code, width) = lc[END];
    out.put(code, width);
}

pub(super) fn compress(data: &[u8]) -> Vec<u8> {
    // CM=8, CINFO=7, no dictionary, normal compression and FCHECK=28.
    let mut out = Writer { bytes: vec![0x78, 0x9c], bits: 0, pending: 0 };
    let mut matches = Matches::new(data.len());
    let mut tokens = Vec::with_capacity(data.len().min(BLOCK));
    let mut start = 0;
    loop {
        // Each input block fits a stored block. The dictionary survives
        // across all block types, including stored blocks.
        let end = (start + BLOCK).min(data.len());
        matches.parse(data, start, end, &mut tokens);
        block(&mut out, &data[start..end], &tokens, end == data.len());
        if end == data.len() {
            break;
        }
        start = end;
    }
    out.align();
    out.bytes.extend_from_slice(&super::adler(data).to_be_bytes());
    out.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_empty_stream() {
        // RFC 1951 §3.2.6. Writer values have the prefix bits reversed.
        let table = codes(&fixed());
        assert_eq!(table[0], (0b00001100, 8));
        assert_eq!(table[143], (0b11111101, 8));
        assert_eq!(table[144], (0b000010011, 9));
        assert_eq!(table[255], (0b111111111, 9));
        assert_eq!(table[256], (0, 7));
        assert_eq!(compress(&[]), [0x78, 0x9c, 3, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn ranges_and_full_window() {
        assert_eq!(length_slot(3), (257, 0, 0));
        assert_eq!(length_slot(258), (285, 0, 0));
        assert_eq!(length_slot(257), (284, 30, 5));
        assert_eq!(length_slot(35), (273, 0, 3));
        assert_eq!(slot(32768 - 1, 1), (29, 8191, 13));
        let mut data = vec![0; WINDOW + 258];
        data[0] = 1;
        data[WINDOW] = 1;
        let mut m = Matches::new(data.len());
        let mut tokens = Vec::new();
        m.parse(&data, 0, WINDOW, &mut tokens);
        m.parse(&data, WINDOW, data.len(), &mut tokens);
        assert_eq!(tokens.len(), 1);
        assert_eq!((tokens[0].value, tokens[0].distance), (258, 32768));
    }

    #[test]
    fn tree_depth_and_code_length_repeats() {
        let freq: Vec<u32> = (0..16).map(|i| 1 << i).collect();
        let lens = lengths(&freq, 7);
        assert!(lens.iter().all(|&n| (1..=7).contains(&n)));
        assert_eq!(lens.iter().map(|n| 128 >> n).sum::<usize>(), 128);
        assert_eq!(run_lengths(&[0; 148]), [(18, 127, 7), (17, 7, 3)]);
        assert_eq!(run_lengths(&[8; 12]), [(8, 0, 0), (16, 3, 2), (16, 2, 2)]);
    }

    #[test]
    fn stored_and_dynamic_blocks() {
        let unique: Vec<_> = (0..=255).collect();
        let stored = compress(&unique);
        assert_eq!(&stored[2..7], &[1, 0, 1, 255, 254]);
        assert_eq!(&stored[7..263], &unique);
        let repeated = compress(&vec![b'x'; 100_000]);
        assert_eq!(repeated[2] & 7, 4); // Dynamic, non-final
        assert!(repeated.len() < 200);
    }
}
