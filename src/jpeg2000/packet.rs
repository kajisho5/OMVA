//! T.800 Annex B. One default precinct per resolution and component.
use super::{tier1, Coding};
use crate::{corrupt, PErr, R};

fn bad(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("JPEG 2000 packet: {message}"))
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> R<&'a [u8]> {
    let (head, tail) = input.split_at_checked(n).ok_or_else(|| bad("truncated header or body"))?;
    *input = tail;
    Ok(head)
}

#[derive(Default)]
struct Writer {
    data: Vec<u8>,
    byte: u8,
    used: u8,
}

impl Writer {
    fn put(&mut self, value: usize, n: usize) {
        for i in (0..n).rev() {
            self.byte |= (((value >> i) & 1) as u8) << (7-self.used);
            self.used += 1;
            if self.used == 8 {
                self.data.push(self.byte);
                self.used = u8::from(self.byte == 255);
                self.byte = 0;
            }
        }
    }

    fn tag(&mut self, bit: bool) -> R<bool> {
        self.put(bit as usize, 1);
        Ok(bit)
    }

    fn passes(&mut self, count: usize) -> R<()> {
        match count {
            1 => self.put(0, 1),
            2 => self.put(2, 2),
            3..=5 => self.put(12 + count-3, 4),
            6..=36 => self.put(480 + count-6, 9),
            37..=164 => self.put(65408 + count-37, 16),
            _ => return Err(bad("invalid coding pass count")),
        }
        Ok(())
    }

    fn finish(mut self, out: &mut Vec<u8>) {
        // A final 0xff still requires a byte carrying the stuffed zero.
        if self.used != 0 { self.data.push(self.byte); }
        out.extend_from_slice(&self.data);
    }
}

struct Reader<'a> {
    input: &'a [u8],
    byte: u8,
    left: u8,
}

impl<'a> Reader<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self { input, byte: 0, left: 0 }
    }

    fn load(&mut self) -> R<()> {
        let stuffed = self.byte == 255;
        self.byte = take(&mut self.input, 1)?[0];
        if stuffed && self.byte & 128 != 0 { return Err(bad("missing stuffed zero after FF")); }
        self.left = if stuffed { 7 } else { 8 };
        Ok(())
    }

    fn bit(&mut self) -> R<bool> {
        if self.left == 0 { self.load()?; }
        self.left -= 1;
        Ok((self.byte >> self.left) & 1 != 0)
    }

    fn read(&mut self, n: usize) -> R<usize> {
        let mut value = 0_usize;
        for _ in 0..n {
            value = value.checked_mul(2).ok_or_else(|| bad("codeword length overflow"))?;
            value |= self.bit()? as usize;
        }
        Ok(value)
    }

    fn passes(&mut self) -> R<usize> {
        if !self.bit()? { return Ok(1); }
        if !self.bit()? { return Ok(2); }
        let a = self.read(2)?;
        if a < 3 { return Ok(3 + a); }
        let b = self.read(5)?;
        if b < 31 { return Ok(6 + b); }
        Ok(37 + self.read(7)?)
    }

    fn finish(mut self, eph: bool) -> R<&'a [u8]> {
        if self.byte == 255 { self.load()?; }
        if eph && take(&mut self.input, 2)? != [255,146] { return Err(bad("missing EPH")); }
        Ok(self.input)
    }
}

// A node remembers a lower bound until a one fixes its value. Only the
// encoder knows the target minimum in advance (B.10.2).
#[derive(Clone)]
struct Node {
    low: u16,
    target: u16,
    known: bool,
}

struct Tree {
    width: usize,
    nodes: Vec<Node>,
    parent: Option<Box<Tree>>,
}

impl Tree {
    fn new(w: usize, h: usize) -> Self {
        let parent = (w > 1 || h > 1).then(|| Box::new(Self::new(w.div_ceil(2), h.div_ceil(2))));
        Self { width: w, nodes: vec![Node { low: 0, target: u16::MAX, known: false }; w*h], parent }
    }

    fn set(&mut self, i: usize, value: u16) {
        self.nodes[i].target = self.nodes[i].target.min(value);
        if let Some(p) = &mut self.parent {
            p.set((i/self.width/2)*p.width + i%self.width/2, value);
        }
    }

    fn query(&mut self, i: usize, limit: u16, bit: &mut impl FnMut(bool) -> R<bool>) -> R<u16> {
        let node = &mut self.nodes[i];
        if node.known { return Ok(node.low); }
        if let Some(p) = &mut self.parent {
            let above = p.query((i/self.width/2)*p.width + i%self.width/2, limit, bit)?;
            node.low = node.low.max(above);
        }
        while node.low < limit {
            if bit(node.low == node.target)? {
                node.known = true;
                break;
            }
            node.low += 1;
        }
        Ok(node.low)
    }
}

#[derive(Default)]
struct Block {
    data: Vec<u8>,
    planes: usize,
    passes: usize,
    growth: usize,
    length: usize,
    segments: Vec<(usize,usize)>,
}

impl Block {
    fn contribution(&mut self, bits: &mut Reader<'_>, style: u8) -> R<()> {
        let mut pass = self.passes;
        self.passes += bits.passes()?;
        if self.passes > 3*self.planes - 2 { return Err(bad("too many coding passes for bit-planes")); }
        while bits.bit()? { self.growth += 1; }
        // B.10.7.2 counts only the passes added in this packet, including
        // when the same codeword segment began in an earlier layer.
        while pass < self.passes {
            let (capacity, continuation) = if style & 4 != 0 {
                (1, false)
            } else if style & 1 == 0 {
                (self.passes-pass, false)
            } else if pass < 10 {
                (10-pass, pass != 0)
            } else {
                // Table D.9. Raw significance and refinement share a segment.
                (if pass%3 == 1 { 2 } else { 1 }, pass%3 == 2)
            };
            let count = capacity.min(self.passes-pass);
            let n = bits.read(3 + self.growth + count.ilog2() as usize)?;
            self.length = self.length.checked_add(n).ok_or_else(|| bad("block length overflow"))?;
            if continuation {
                let last = self.segments.last_mut().ok_or_else(|| bad("missing codeword segment"))?;
                last.0 = last.0.checked_add(n).ok_or_else(|| bad("segment length overflow"))?;
                last.1 += count;
            } else if style & 5 != 0 {
                self.segments.push((n,count));
            }
            pass += count;
        }
        Ok(())
    }

    fn samples(&self, w: usize, h: usize, kind: u8, style: u8) -> R<Vec<i32>> {
        if style & 5 == 0 {
            return tier1::decode(&self.data,w,h,kind,self.planes,self.passes,style);
        }
        let mut body = self.data.as_slice();
        let mut segments = Vec::with_capacity(self.segments.len());
        for &(n,count) in &self.segments {
            segments.push((take(&mut body,n)?,count));
        }
        tier1::decode_segments(&segments,w,h,kind,self.planes,style)
    }
}

struct Band {
    kind: u8,
    mb: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    cols: usize,
    blocks: Vec<Block>,
    inclusion: Tree,
    missing: Tree,
}

impl Band {
    fn rect(&self, index: usize, c: &Coding) -> (usize,usize,usize,usize) {
        let x = index%self.cols * c.block_w;
        let y = index/self.cols * c.block_h;
        (self.x+x, self.y+y, c.block_w.min(self.width-x), c.block_h.min(self.height-y))
    }

    fn header(&mut self, bits: &mut Reader<'_>, layer: u16, style: u8) -> R<()> {
        for (i,b) in self.blocks.iter_mut().enumerate() {
            if b.passes == 0 {
                let first = self.inclusion.query(i, layer+1, &mut |_| bits.bit())?;
                if first > layer { continue; }
                if first < layer { return Err(bad("inconsistent first inclusion layer")); }
                let skip = self.missing.query(i, self.mb as u16, &mut |_| bits.bit())?;
                if usize::from(skip) >= self.mb { return Err(bad("no bit-planes in included block")); }
                b.planes = self.mb - usize::from(skip);
            } else if !bits.bit()? {
                continue;
            }
            b.contribution(bits, style)?;
        }
        Ok(())
    }

    fn write(&mut self, bits: &mut Writer) -> R<()> {
        for (i,b) in self.blocks.iter().enumerate() {
            if self.inclusion.query(i, 1, &mut |v| bits.tag(v))? != 0 { continue; }
            self.missing.query(i, self.mb as u16, &mut |v| bits.tag(v))?;
            bits.passes(b.passes)?;
            let mut width = 3 + b.passes.ilog2() as usize;
            while width < usize::BITS as usize && b.data.len() >> width != 0 {
                bits.put(1, 1);
                width += 1;
            }
            bits.put(0, 1);
            bits.put(b.data.len(), width);
        }
        Ok(())
    }
}

fn geometry(w: usize, h: usize, components: usize, c: &Coding) -> R<()> {
    if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) || components == 0
        || components > (1 << 22)/(w*h) || c.levels > 32 || c.mb.len() != 1+3*c.levels
        || c.mb.iter().any(|&n| n > 30) || c.block_w == 0 || c.block_h == 0
        || !(1..=65535).contains(&c.layers) || c.order > 4
    {
        return Err(bad("invalid tile dimensions, code-blocks or coding parameters"));
    }
    Ok(())
}

fn bands(mut w: usize, mut h: usize, r: usize, c: &Coding) -> Vec<Band> {
    for _ in r..c.levels { w = w.div_ceil(2); h = h.div_ceil(2); }
    let mut result = Vec::new();
    let mut add = |kind, index: usize, x, y, width: usize, height: usize| {
        if width == 0 || height == 0 { return; }
        let cols = width.div_ceil(c.block_w);
        let rows = height.div_ceil(c.block_h);
        result.push(Band {
            kind, mb: c.mb[index], x, y, width, height, cols,
            blocks: (0..cols*rows).map(|_| Block::default()).collect(),
            inclusion: Tree::new(cols,rows), missing: Tree::new(cols,rows),
        });
    };
    if r == 0 {
        add(0, 0, 0, 0, w, h);
    } else {
        let i = 1 + 3*(r-1);
        let (x,y) = (w.div_ceil(2), h.div_ceil(2));
        add(1, i, x, 0, w-x, y);
        add(2, i+1, 0, y, x, h-y);
        add(3, i+2, x, y, w-x, h-y);
    }
    result
}

// All components have the same resolutions and a single precinct at (0,0).
// Return a resolution-major precinct number and its layer (B.12).
fn order(p: usize, components: usize, c: &Coding) -> (usize,usize) {
    let resolutions = c.levels + 1;
    let groups = resolutions * components;
    match c.order {
        0 => (p%groups, p/groups),
        1 => ((p/components/c.layers)*components + p%components, p/components%c.layers),
        2 => (p/c.layers, p%c.layers),
        _ => {
            let v = p/c.layers;
            ((v%resolutions)*components + v/resolutions, p%c.layers)
        }
    }
}

#[cfg(test)]
fn decode(body: &[u8], w: usize, h: usize, components: usize, c: &Coding) -> R<Vec<Vec<i32>>> {
    geometry(w,h,components,c)?;
    decode_tile(body, None, &vec![(w,h,c);components])
}

pub(super) fn decode_tile<'a>(mut body: &'a [u8], mut headers: Option<&'a [u8]>,
                              layout: &[(usize,usize,&Coding)]) -> R<Vec<Vec<i32>>> {
    let components = layout.len();
    let c = layout[0].2;
    let mut slots = Vec::new();
    let mut levels = c.levels;
    for &(w,h,style) in layout {
        geometry(w,h,1,style)?;
        levels = levels.max(style.levels);
    }
    let mixed = layout.iter().any(|v| v.2.levels != levels);
    if mixed {
        for (i,entry) in layout.iter().enumerate() {
            for r in 0..=entry.2.levels { slots.push(r*components+i); }
        }
        if c.order <= 2 { slots.sort_unstable(); }
    }
    let groups = if mixed { slots.len() } else { (c.levels+1)*components };
    if groups > headers.unwrap_or(body).len()/c.layers { return Err(bad("fewer bytes than packets")); }
    let mut precincts: Vec<Vec<Band>> = (0..(levels+1)*components).map(|_| Vec::new()).collect();
    for p in 0..groups*c.layers {
        let (index,layer) = if !mixed { order(p,components,c) }
        else if c.order == 0 { (slots[p%groups],p/groups) }
        else if c.order == 1 {
            let mut offset = p;
            let mut found = None;
            for r in 0..=levels {
                let group: Vec<_> = slots.iter().filter(|&&v| v/components == r).collect();
                if offset < group.len()*c.layers {
                    found = Some((*group[offset%group.len()],offset/group.len()));
                    break;
                }
                offset -= group.len()*c.layers;
            }
            found.ok_or_else(|| bad("missing layer or resolution"))?
        } else { (slots[p/c.layers], p%c.layers) };
        if c.sop && body.starts_with(&[255,145]) {
            let marker = take(&mut body, 6)?;
            if marker[2..4] != [0,4] || marker[4..] != (p as u16).to_be_bytes() {
                return Err(bad("wrong SOP length or sequence number"));
            }
        }
        let mut bits = Reader::new(headers.unwrap_or(body));
        let (w,h,c) = layout[index%components];
        let group = &mut precincts[index];
        let present = bits.bit()?;
        if present {
            if group.is_empty() { *group = bands(w,h,index/components,c); }
            for band in group.iter_mut() { band.header(&mut bits, layer as u16, c.style)?; }
        }
        let more = bits.finish(c.eph)?;
        if headers.is_some() { headers = Some(more); } else { body = more; }
        if !present { continue; }
        for band in group {
            for b in &mut band.blocks {
                let n = std::mem::take(&mut b.length);
                b.data.extend_from_slice(take(&mut body,n)?);
            }
        }
    }
    if !body.is_empty() || headers.is_some_and(|d| !d.is_empty()) { return Err(bad("bytes after last packet")); }
    // Validate packet boundaries before allocating the coefficient planes.
    let mut out: Vec<_> = layout.iter().map(|&(w,h,_)| vec![0; w*h]).collect();
    for (index,group) in precincts.into_iter().enumerate() {
        let plane = &mut out[index%components];
        let (w,_,c) = layout[index%components];
        for band in group {
            for (i,b) in band.blocks.iter().enumerate() {
                if b.passes == 0 { continue; }
                let (x,y,bw,bh) = band.rect(i,c);
                let block = b.samples(bw,bh,band.kind,c.style)?;
                if block.len() != bw*bh { return Err(bad("wrong decoded code-block dimensions")); }
                for row in 0..bh {
                    let dst = (y+row)*w+x;
                    plane[dst..dst+bw].copy_from_slice(&block[row*bw..(row+1)*bw]);
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn encode(planes: &[Vec<i32>], w: usize, h: usize, c: &Coding) -> R<Vec<u8>> {
    geometry(w,h,planes.len(),c)?;
    if c.layers != 1 || c.order != 0 || c.style != 0 || planes.iter().any(|a| a.len() != w*h) {
        return Err(bad("encoder expects one LRCP layer and full components"));
    }
    let mut out = Vec::new();
    for r in 0..=c.levels {
        for (component,plane) in planes.iter().enumerate() {
            let mut group = bands(w,h,r,c);
            let mut any = false;
            for band in &mut group {
                for i in 0..band.blocks.len() {
                    let (x,y,bw,bh) = band.rect(i,c);
                    let mut samples = Vec::with_capacity(bw*bh);
                    for row in y..y+bh {
                        samples.extend_from_slice(&plane[row*w+x..row*w+x+bw]);
                    }
                    let (data,passes) = tier1::encode(&samples,bw,bh,band.kind)?;
                    if passes == 0 { continue; }
                    let planes = 1 + (passes-1)/3;
                    if planes > band.mb || passes != planes*3-2 {
                        return Err(bad("encoded block exceeds sub-band precision"));
                    }
                    band.inclusion.set(i,0);
                    band.missing.set(i,(band.mb-planes) as u16);
                    band.blocks[i].data = data;
                    band.blocks[i].passes = passes;
                    any = true;
                }
            }
            if c.sop {
                out.extend_from_slice(&[255,145,0,4]);
                out.extend_from_slice(&((r*planes.len()+component) as u16).to_be_bytes());
            }
            let mut bits = Writer::default();
            bits.put(any as usize, 1);
            if any {
                for band in &mut group { band.write(&mut bits)?; }
            }
            bits.finish(&mut out);
            if c.eph { out.extend_from_slice(&[255,146]); }
            for band in group {
                for b in band.blocks { out.extend_from_slice(&b.data); }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coding(levels: usize) -> Coding {
        Coding { levels, block_w: 4, block_h: 4, style: 0, order: 0,
            layers: 1, sop: false, eph: false, mb: vec![12; 1+3*levels] }
    }

    #[test]
    fn table_b4_pass_counts_and_stuffing() -> R<()> {
        let mut out = Writer::default();
        for count in 1..=164 { out.passes(count)?; }
        let mut bytes = Vec::new();
        out.finish(&mut bytes);
        let mut r = Reader::new(&bytes);
        for count in 1..=164 { assert_eq!(r.passes()?, count); }
        assert!(r.finish(false)?.is_empty());
        let mut last = Writer::default();
        last.put(255, 8);
        bytes.clear();
        last.finish(&mut bytes);
        assert_eq!(bytes, [255,0]);
        for stream in [&[255][..], &[255,128]] {
            let mut r = Reader::new(stream);
            assert_eq!(r.read(8)?, 255);
            assert!(r.finish(false).is_err());
        }
        Ok(())
    }

    #[test]
    fn table_b5_partial_tag_trees_across_layers() -> R<()> {
        // The two portions of Table B.5, ending before the next sub-band.
        let mut group = bands(12,8,0,&coding(0));
        let band = &mut group[0];
        let mut r = Reader::new(&[0xf1,0xf0,0x96,0x88,0]);
        assert!(r.bit()?);
        band.header(&mut r,0,0)?;
        assert_eq!(band.blocks.iter().map(|b| b.length).collect::<Vec<_>>(), [4,4,0,0,0,0]);
        assert_eq!(band.blocks[1].growth,1);
        for b in &mut band.blocks { b.length = 0; }
        let mut r = Reader::new(&[0xf1,0x49,0x86,0x31,0]);
        assert!(r.bit()?);
        band.header(&mut r,1,0)?;
        assert_eq!(band.blocks.iter().map(|b| b.length).collect::<Vec<_>>(), [10,0,0,0,1,2]);
        assert_eq!(band.blocks.iter().map(|b| b.planes).collect::<Vec<_>>(), [9,8,0,0,9,6]);
        assert_eq!(band.blocks.iter().map(|b| b.passes).collect::<Vec<_>>(), [6,2,0,0,1,1]);
        Ok(())
    }

    #[test]
    fn bypass_groups_continue_across_layers() -> R<()> {
        let mut b = Block { planes: 6, ..Block::default() };
        for (passes,lengths) in [(9, &[(9,6)][..]), (2,&[(2,3),(3,3)]), (3,&[(4,3),(5,3),(6,3)])] {
            let mut bits = Writer::default();
            bits.passes(passes)?;
            bits.put(0,1);
            for &(n,width) in lengths { bits.put(n,width); }
            let mut data = Vec::new();
            bits.finish(&mut data);
            b.contribution(&mut Reader::new(&data),1)?;
        }
        assert_eq!(b.segments, [(11,10),(7,2),(5,1),(6,1)]);
        assert_eq!(b.length,29);
        Ok(())
    }

    #[test]
    fn single_precinct_progressions() {
        let mut c = coding(1);
        c.layers = 2;
        for (i,sequence) in ["02461357","02134657","01234567","01452367","01452367"].iter().enumerate() {
            c.order = i as u8;
            for (p,v) in sequence.bytes().enumerate() {
                let (group,layer) = order(p,2,&c);
                assert_eq!(2*group+layer,usize::from(v-b'0'));
            }
        }
    }

    #[test]
    fn partial_blocks_and_all_subbands() -> R<()> {
        for &(w,h) in &[(1,1),(1,9),(7,1),(13,17),(32,24),(53,37)] {
            let mut c = coding(3);
            c.sop = true;
            c.eph = true;
            let a = (0..w*h).map(|i| ((i*57 + i*i*3)%2047) as i32 - 1023).collect();
            let b = (0..w*h).map(|i| if i%37 == 2 { -1 } else { 0 }).collect();
            let planes = vec![a,b,vec![0;w*h]];
            let encoded = encode(&planes,w,h,&c)?;
            assert_eq!(decode(&encoded,w,h,planes.len(),&c)?, planes);
            assert!(decode(&encoded[..encoded.len()-1],w,h,planes.len(),&c).is_err());
        }
        Ok(())
    }

    #[test]
    fn empty_packet_and_boundaries() -> R<()> {
        let mut c = coding(0);
        c.layers = 2;
        c.sop = true;
        c.eph = true;
        // SOP is optional, and the sequence number counts even omitted SOPs.
        let bytes = [0,255,146,255,145,0,4,0,1,0,255,146];
        assert_eq!(decode(&bytes,2,2,1,&c)?, [vec![0;4]]);
        for offset in [2,6,8,11] {
            let mut wrong = bytes;
            wrong[offset] ^= 1;
            assert!(decode(&wrong,2,2,1,&c).is_err());
        }
        assert!(decode(&[0,255,146,0,255,146,0],2,2,1,&c).is_err());
        assert!(decode(&[],usize::MAX,2,1,&c).is_err());
        Ok(())
    }
}
