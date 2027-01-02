//! Lossless WebP image data, RFC 9649 §3. Pixels here are in RGBA order.

use crate::{PErr, R};
use std::{cmp::Reverse, collections::{BTreeMap, BinaryHeap}};

type Pixel = [u8; 4];

#[derive(Clone,Default)]
struct Bits {
    bytes: Vec<u8>,
    tail: u32,
    used: u32,
}

impl Bits {
    // At most 18 new bits per call. At most seven are pending.
    fn put(&mut self, value: usize, width: u32) {
        self.tail |= (value as u32 & ((1 << width)-1)) << self.used;
        self.used += width;
        while self.used >= 8 {
            self.bytes.push(self.tail as u8);
            self.tail >>= 8;
            self.used -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.used != 0 { self.bytes.push(self.tail as u8); }
        self.bytes
    }
}

// Build a complete binary tree. Raise the minimum nonzero frequency
// until all lengths fit the field. Equal frequencies need at most nine
// bits in the main alphabet and five in the code-length alphabet.
fn lengths(hist: &[u32], limit: u8) -> Vec<u8> {
    let n = hist.len();
    let mut floor = 1u64;
    loop {
        let mut queue = BinaryHeap::new();
        for (i,&count) in hist.iter().enumerate() {
            if count != 0 { queue.push(Reverse((u64::from(count).max(floor),i))); }
        }
        let mut lens = vec![0u8; n];
        if queue.len() < 2 {
            let leaf = queue.pop().map_or(0, |Reverse((_,i))| i);
            lens[leaf] = 1;
            return lens;
        }
        let mut pairs = Vec::new();
        while let (Some(Reverse((a,i))), Some(Reverse((b,j)))) = (queue.pop(),queue.pop()) {
            queue.push(Reverse((a+b,n+pairs.len())));
            pairs.push((i,j));
        }
        lens.resize(n+pairs.len(),0);
        for (node,(a,b)) in pairs.into_iter().enumerate().rev() {
            let depth = lens[n+node]+1;
            lens[a] = depth;
            lens[b] = depth;
        }
        lens.truncate(n);
        if lens.iter().all(|&bits| bits <= limit) { return lens; }
        floor *= 2;
    }
}

struct Tree(Vec<(u16,u8)>);

impl Tree {
    fn new(lens: &[u8]) -> Self {
        let mut words = vec![(0,0); lens.len()];
        if lens.iter().filter(|&&v| v != 0).count() > 1 {
            // Canonical codewords are transmitted from their highest bit.
            let mut next = 0u32;
            for len in 1..=15 {
                next <<= 1;
                for (i,&bits) in lens.iter().enumerate() {
                    if bits == len {
                        words[i] = ((next.reverse_bits() >> (32-bits)) as u16,bits);
                        next += 1;
                    }
                }
            }
        }
        Self(words)
    }

    fn put(&self, out: &mut Bits, symbol: usize) {
        let (word,bits) = self.0[symbol];
        out.put(word as usize,u32::from(bits));
    }
}

fn repeats(lens: &[u8]) -> Vec<(usize,usize,u32)> {
    let mut symbols = Vec::new();
    let mut i = 0;
    while i < lens.len() {
        let len = lens[i] as usize;
        let count = lens[i..].iter().take_while(|&&v| v as usize == len).count();
        let mut left = count;
        if len != 0 {
            symbols.push((len,0,0));
            left -= 1;
        }
        while left >= 3 {
            let (symbol,base,bits) = if len != 0 { (16,3,2) }
                else if left >= 11 { (18,11,7) } else { (17,3,3) };
            let run = left.min(base + (1 << bits) - 1);
            symbols.push((symbol,run-base,bits));
            left -= run;
        }
        for _ in 0..left { symbols.push((len,0,0)); }
        i += count;
    }
    symbols
}

fn write_tree(out: &mut Bits, hist: &[u32]) -> Tree {
    let lens = lengths(hist,15);
    let used: Vec<_> = (0..lens.len()).filter(|&i| lens[i] != 0).collect();
    if used.len() <= 2 && used.iter().all(|&s| s < 256) {
        out.put(1,1);
        out.put(used.len()-1,1);
        out.put(usize::from(used[0] > 1),1);
        out.put(used[0],if used[0] > 1 { 8 } else { 1 });
        if used.len() == 2 { out.put(used[1],8); }
    } else {
        // The normal representation codes a sequence of lengths and
        // repeat commands with its own small prefix tree (§3.7.2.1.2).
        const ORDER: [usize;19] = [17,18,0,1,2,3,4,5,16,6,7,8,9,10,11,12,13,14,15];
        let commands = repeats(&lens);
        let mut counts = [0;19];
        for &(symbol,_,_) in &commands { counts[symbol] += 1; }
        let sizes = lengths(&counts,7);
        let tree = Tree::new(&sizes);
        let mut n = ORDER.len();
        while n > 4 && sizes[ORDER[n-1]] == 0 { n -= 1; }
        out.put(0,1);
        out.put(n-4,4);
        for &s in &ORDER[..n] { out.put(sizes[s] as usize,3); }
        out.put(0,1); // Full alphabet.
        for (symbol,value,bits) in commands {
            tree.put(out,symbol);
            out.put(value,bits);
        }
    }
    Tree::new(&lens)
}

// For values above four, the top two bits of value-1 select a
// prefix; the remaining bits are sent verbatim (Table 4).
fn prefix(value: usize) -> (usize,u32) {
    if value <= 4 { return (value-1,0); }
    let bits = (value-1).ilog2()-1;
    (2*bits as usize + ((value-1) >> bits),bits)
}

fn distance(d: usize, width: usize) -> usize {
    // Use the nearest offsets in Figure 20. All other offsets are
    // represented by the general scan-line distance code.
    if d == width { 1 } else if d == 1 { 2 }
    else if d == width+1 { 3 } else if d+1 == width { 4 }
    else if d == width*2 { 5 } else if d == 2 { 6 }
    else { d+120 }
}

enum Token {
    Literal(Pixel),
    Copy(usize,usize),
}

// Remember one previous pixel pair in each hash slot. A hash collision
// only affects the search, since every candidate is compared in full.
fn tokens(pixels: &[Pixel], width: usize, mut emit: impl FnMut(Token)) {
    let n = pixels.len();
    if pixels.iter().all(|p| *p == pixels[0]) {
        // Singleton trees consume no data bits, however many pixels
        // are present. Back references would only add overhead.
        emit(Token::Literal(pixels[0]));
        return;
    }
    let slots = n.next_power_of_two().min(65536);
    let mut positions = vec![usize::MAX;slots];
    let mut i = 0;
    while i < n {
        let mut best = (0,0);
        let limit = (n-i).min(4096);
        if limit >= 3 {
            let a = u32::from_le_bytes(pixels[i]);
            let b = u32::from_le_bytes(pixels[i+1]);
            let key = (a ^ b.rotate_left(11)).wrapping_mul(0x9e37_79b9);
            let hash = (key >> 16) as usize & (slots-1);
            let previous = positions[hash];
            positions[hash] = i;
            for pos in [i.wrapping_sub(width),i.wrapping_sub(1),previous] {
                if pos >= i || i-pos > (1 << 20)-120 { continue; }
                let mut count = 0;
                while count < limit && pixels[pos+count] == pixels[i+count] { count += 1; }
                if count > best.0 { best = (count,i-pos); }
                if count == limit { break; }
            }
        }
        if best.0 >= 3 {
            emit(Token::Copy(best.0,distance(best.1,width)));
            i += best.0;
        } else {
            emit(Token::Literal(pixels[i]));
            i += 1;
        }
    }
}

fn image(out: &mut Bits, pixels: &[Pixel], width: usize, main: bool) {
    out.put(0,1); // No color cache.
    if main { out.put(0,1); } // One prefix group throughout the image.
    let mut counts = [vec![0;280],vec![0;256],vec![0;256],vec![0;256],vec![0;40]];
    // Repeat the bounded search instead of retaining a token per pixel.
    tokens(pixels,width,|token| match token {
        Token::Literal([r,g,b,a]) => {
            for (hist,v) in counts.iter_mut().zip([g,r,b,a]) { hist[v as usize] += 1; }
        }
        Token::Copy(len,dist) => {
            counts[0][256+prefix(len).0] += 1;
            counts[4][prefix(dist).0] += 1;
        }
    });
    let trees = counts.map(|hist| write_tree(out,&hist));
    tokens(pixels,width,|token| match token {
        Token::Literal([r,g,b,a]) => {
            for (tree,v) in trees.iter().zip([g,r,b,a]) { tree.put(out,v as usize); }
        }
        Token::Copy(len,dist) => {
            let (p,n) = prefix(len);
            trees[0].put(out,256+p);
            out.put(len-1,n);
            let (p,n) = prefix(dist);
            trees[4].put(out,p);
            out.put(dist-1,n);
        }
    });
}

fn subtract(p: Pixel, base: Pixel) -> Pixel {
    std::array::from_fn(|i| p[i].wrapping_sub(base[i]))
}

fn green([r,g,b,a]: Pixel) -> Pixel {
    [r.wrapping_sub(g),g,b.wrapping_sub(g),a]
}

fn residual(data: &[Pixel], width: usize, i: usize, mode: u8, sub_green: bool) -> Pixel {
    let get = |i: usize| if sub_green { green(data[i]) } else { data[i] };
    let p = get(i);
    if mode == 0 { return p; } // Predictor transform omitted.
    let pred = if i == 0 {
        [0,0,0,255]
    } else if i < width {
        get(i-1)
    } else if i.is_multiple_of(width) {
        get(i-width)
    } else if mode == 1 {
        get(i-1)
    } else if mode == 2 {
        get(i-width)
    } else {
        // Mode 12, per-component clamped planar prediction.
        std::array::from_fn(|k| {
            let value = i16::from(get(i-1)[k]) + i16::from(get(i-width)[k])
                - i16::from(get(i-width-1)[k]);
            value.clamp(0,255) as u8
        })
    };
    subtract(p,pred)
}

// Estimate entropy on a bounded sample. Maximize sum(c log2 c) over
// the four channel histograms. Integer logs keep the choice deterministic.
fn predictor(data: &[Pixel], width: usize, sub_green: bool) -> (u8,u32) {
    let step = (data.len()/4096) | 1;
    let mut best = (0,0);
    for mode in [0,1,2,12] {
        let mut hist = [[0u32;256];4];
        for i in (0..data.len()).step_by(step) {
            for (counts,v) in hist.iter_mut().zip(residual(data,width,i,mode,sub_green)) {
                counts[v as usize] += 1;
            }
        }
        let score = hist.iter().flatten().filter(|&&n| n > 1).map(|n| n*n.ilog2()).sum();
        if score > best.1 { best = (mode,score); }
    }
    best
}

// Separate the first column and row. The interior byte differences
// can then be evaluated independently without divisions or edge tests.
fn predict_rows(pixels: &[Pixel], width: usize, mode: u8) -> Vec<Pixel> {
    let mut data = vec![[0;4];pixels.len()];
    for (x,dst) in data[..width].iter_mut().enumerate() { *dst = residual(pixels,width,x,mode,false); }
    let stride = width*4;
    let src = pixels.as_flattened();
    for (y,row) in data.chunks_exact_mut(width).enumerate().skip(1) {
        row[0] = subtract(pixels[y*width],pixels[(y-1)*width]);
        let top = &src[(y-1)*stride..y*stride];
        let now = &src[y*stride..(y+1)*stride];
        let out = row.as_flattened_mut();
        for i in 4..stride {
            let pred = match mode {
                1 => now[i-4],
                2 => top[i],
                _ => (i16::from(now[i-4])+i16::from(top[i])-i16::from(top[i-4])).clamp(0,255) as u8,
            };
            out[i] = now[i].wrapping_sub(pred);
        }
    }
    data
}

fn spatial(mut out: Bits, pixels: &[Pixel], width: usize) -> Vec<u8> {
    let (plain,score) = predictor(pixels,width,false);
    let (subtracted,other) = predictor(pixels,width,true);
    let mode = if other > score {
        out.put(1,1);
        out.put(2,2); // Subtract green.
        subtracted
    } else {
        plain
    };
    let mut data = Vec::new();
    if other > score { data.extend(pixels.iter().copied().map(green)); }
    if mode != 0 {
        out.put(1,1);
        out.put(0,2);
        out.put(7,3); // 512-square predictor blocks, all using the chosen mode.
        let cols = width.div_ceil(512);
        let rows = (pixels.len()/width).div_ceil(512);
        image(&mut out,&vec![[0,mode,0,255]; cols*rows],cols,false);
        if data.is_empty() {
            data = predict_rows(pixels,width,mode);
        } else {
            // Keep the green-subtracted buffer and filter it in place.
            for i in (0..data.len()).rev() { data[i] = residual(&data,width,i,mode,false); }
        }
    }
    out.put(0,1);
    image(&mut out,if data.is_empty() { pixels } else { &data },width,true);
    out.finish()
}

fn indexed(mut out: Bits, pixels: &[Pixel], width: usize) -> Option<Vec<u8>> {
    let mut lookup = BTreeMap::new();
    let mut colors = Vec::new();
    let mut indices = Vec::new();
    for &p in pixels {
        let index = *lookup.entry(p).or_insert_with(|| {
            colors.push(p);
            colors.len()-1
        });
        if index == 256 { return None; }
        indices.push(index as u8);
    }
    let bits = match colors.len() {
        1..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    };
    out.put(1,1);
    out.put(3,2);
    out.put(colors.len()-1,8);
    for i in (1..colors.len()).rev() { colors[i] = subtract(colors[i],colors[i-1]); }
    image(&mut out,&colors,colors.len(),false);
    out.put(0,1);
    // Pixel bundling starts afresh at each scanline. The leftmost
    // index occupies the least significant bits of the green channel.
    let per = 8/bits;
    let stride = width.div_ceil(per);
    let mut packed = Vec::with_capacity(stride*(pixels.len()/width));
    for row in indices.chunks_exact(width) {
        for group in row.chunks(per) {
            let mut value = 0;
            for (i,&index) in group.iter().enumerate() { value |= index << (bits*i); }
            packed.push([0,value,0,255]);
        }
    }
    image(&mut out,&packed,stride,true);
    Some(out.finish())
}

pub(super) fn lossless(w: usize, h: usize, rgba: &[u8]) -> R<Vec<u8>> {
    if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) || rgba.len() != w*h*4 {
        return Err(PErr::new("invalid_argument","invalid_request",
            "WebP needs an RGBA image of 1..16384 pixels on each axis"));
    }
    let pixels = rgba.as_chunks::<4>().0;
    let mut header = Bits::default();
    header.put(0x2f,8);
    header.put(w-1,14);
    header.put(h-1,14);
    header.put(usize::from(pixels.iter().any(|p| p[3] != 255)),1);
    header.put(0,3);
    if pixels.iter().all(|p| *p == pixels[0]) {
        header.put(0,1);
        image(&mut header,pixels,w,true);
        return Ok(header.finish());
    }
    let mut best = spatial(header.clone(),pixels,w);
    if let Some(candidate) = indexed(header,pixels,w) {
        if candidate.len() < best.len() { best = candidate; }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_black_and_header_limits() {
        // Three zero flags followed by five single-symbol trees for
        // G, R, B, A and distance. No data bits or RIFF padding.
        let one = lossless(1,1,&[0,0,0,255]).unwrap();
        assert_eq!(one, [0x2f,0,0,0,0,0x88,0x88,0xfe,7]);
        let wide = lossless(16384,1,&[1,2,3,0].repeat(16384)).unwrap();
        assert_eq!(&wide[..5], &[0x2f,0xff,0x3f,0,0x10]);
        assert!(lossless(0,1,&[]).is_err());
        assert!(lossless(16385,1,&[]).is_err());
        assert!(lossless(1,1,&[0;3]).is_err());
    }

    #[test]
    fn prefix_ranges_and_overlapping_copies() {
        for (value,expected) in [(1,(0,0)),(4,(3,0)),(5,(4,1)),(8,(5,1)),
            (9,(6,2)),(3073,(23,10)),(4096,(23,10)),(1048576,(39,18))] {
            assert_eq!(prefix(value),expected);
        }
        let pixels = [[11;4],[12;4]].repeat(2500);
        let mut matches = Vec::new();
        tokens(&pixels,2,|token| if let Token::Copy(n,d) = token { matches.push((n,d)); });
        assert_eq!(matches,[(4096,1),(902,1)]);
    }

    #[test]
    fn length_limits_preserve_a_complete_tree() {
        for (n,limit) in [(19,7),(280,15)] {
            let mut hist = vec![1; n];
            for i in 2..n.min(40) { hist[i] = hist[i-2]+hist[i-1]; }
            let lens = lengths(&hist,limit);
            assert!(lens.iter().all(|&v| v > 0 && v <= limit));
            let slots: u32 = lens.iter().map(|v| 1 << (limit-v)).sum();
            assert_eq!(slots,1 << limit);
        }
        let tree = Tree::new(&[1,2,3,3]);
        assert_eq!(tree.0,[(0,1),(1,2),(3,3),(7,3)]);
    }

    #[test]
    fn prediction_borders_and_component_wrap() {
        let data = [[10,90,0,255], [250,1,1,255], [100,3,3,255], [1,2,3,0]];
        assert_eq!(residual(&data,2,0,12,false),[10,90,0,0]);
        assert_eq!(residual(&data,2,1,12,false),[240,167,1,0]);
        assert_eq!(residual(&data,2,2,12,false),[90,169,3,0]);
        assert_eq!(residual(&data,2,3,12,false),[2,2,255,1]);
        assert_eq!(green([4,9,3,2]),[251,9,250,2]);
        for mode in [1,2,12] {
            let expected: [Pixel;4] = std::array::from_fn(|i| residual(&data,2,i,mode,false));
            assert_eq!(predict_rows(&data,2,mode),expected);
        }
    }
}
