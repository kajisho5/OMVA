//! T.800 Annex B and T.814 Annex B. Packet and precinct traversal.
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
        if style&64!=0 {
            // T.814 B.2–3. The first cleanup segment includes the
            // placeholder passes. Refinement may span two layers.
            let width = 3+self.growth;
            if self.segments.is_empty() {
                let last = (self.passes-1)/3*3+1;
                let len = self.passes-pass;
                let span = last.saturating_sub(pass).max(1);
                let n = bits.read(width+span.ilog2() as usize)?;
                if n==0 {
                    if bits.read((len.ilog2()-span.ilog2()) as usize)?!=0 {
                        return Err(bad("invalid HT placeholder length"));
                    }
                    return Ok(());
                }
                if n<2 || last<=pass { return Err(bad("invalid HT cleanup length")); }
                self.length = n;
                self.segments.push((n,last));
                pass = last;
            }
            if self.passes>pass {
                if self.passes>self.segments[0].1+2 { return Err(super::feature("multiple HT coding sets")); }
                let n = bits.read(width+(self.passes-pass).ilog2() as usize)?;
                if n>2046 { return Err(bad("oversized HT refinement")); }
                self.length += n;
            }
            return Ok(());
        }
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

    fn samples(&self, w: usize, h: usize, kind: u8, coding:&Coding, mb:usize,bound:usize) -> R<Vec<i32>> {
        let style = coding.style;
        if style&64!=0 {
            if self.data.is_empty() { return Err(super::feature("missing HT cleanup after placeholders")); }
            let &(n,passes) = self.segments.first().ok_or_else(|| bad("missing HT cleanup segment"))?;
            let coded = passes/3+1+usize::from(self.data.len()>n && self.passes==passes+2);

            if coded<self.planes { return Err(super::feature("incomplete HT magnitude precision")); }
            let mut out = tier1::cleanup(&self.data[..n],w,h,self.planes,passes,mb,bound)?;
            if self.data.len()>n {
                tier1::refine(&mut out,w,self.planes-1-passes/3,&self.data[n..],self.passes==passes+2,style&8!=0)?;
            }
            if coding.fractional {
                for v in &mut out { *v = 2*(*v)+v.signum(); }
            }
            return Ok(out);
        }
        if style & 5 == 0 {
            if coding.fractional {
                return tier1::coefficients(&[(&self.data,self.passes)],w,h,kind,self.planes,style,true);
            }
            return tier1::decode(&self.data,w,h,kind,self.planes,self.passes,style);
        }
        let mut body = self.data.as_slice();
        let mut segments = Vec::with_capacity(self.segments.len());
        for &(n,count) in &self.segments {
            segments.push((take(&mut body,n)?,count));
        }
        tier1::coefficients(&segments,w,h,kind,self.planes,style,coding.fractional)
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

fn bands(w: usize, h: usize, r: usize, c: &Coding) -> R<Vec<Band>> {
    area(w,h,r,c,0,0,&mut (1<<18))
}

fn extent(c:&Coding,r:usize) -> (usize,usize) {
    let exp = c.precincts.get(r).copied().unwrap_or(255);
    (1<<(exp&15),1<<(exp>>4))
}

fn area(mut w:usize,mut h:usize,r:usize,c:&Coding,px:usize,py:usize,budget:&mut usize) -> R<Vec<Band>> {
    let (pw,ph) = extent(c,r);
    let (pw,ph) = if r==0 { (pw,ph) } else { (pw/2,ph/2) };
    for _ in r..c.levels { w = w.div_ceil(2); h = h.div_ceil(2); }
    let mut result = Vec::new();
    let mut add = |kind, index: usize, x, y, width: usize, height: usize| {
        let (left,top) = (px*pw,py*ph);
        if width<=left || height<=top { return Ok(()); }
        let (width,height) = (pw.min(width-left),ph.min(height-top));
        let (x,y) = (x+left,y+top);
        let cols = width.div_ceil(c.block_w);
        let rows = height.div_ceil(c.block_h);
        *budget = budget.checked_sub(cols*rows).ok_or_else(|| super::feature("too many code-blocks"))?;
        result.push(Band {
            kind, mb: c.mb[index], x, y, width, height, cols,
            blocks: (0..cols*rows).map(|_| Block::default()).collect(),
            inclusion: Tree::new(cols,rows), missing: Tree::new(cols,rows),
        });
        Ok(())
    };
    if r == 0 {
        add(0, 0, 0, 0, w, h)?;
    } else {
        let i = 1 + 3*(r-1);
        let (x,y) = (w.div_ceil(2), h.div_ceil(2));
        add(1, i, x, 0, w-x, y)?;
        add(2, i+1, 0, y, x, h-y)?;
        add(3, i+2, x, y, w-x, h-y)?;
    }
    Ok(result)
}

// All components have the same resolutions and a single precinct at (0,0).
// Return a resolution-major precinct number and its layer (B.12).
#[cfg(test)]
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
    decode_tile(body, None, &vec![(w,h,c);components],None,&vec![0;components],30)
}

// A.6.6 and B.12. A progression may cover packets already sent.
// Store only new resolution/component groups, not a table per layer.
fn progression(poc:&[u8], components:usize, levels:usize, layers:usize) -> R<Vec<(usize,usize)>> {
    let mut slots = Vec::new();
    let wide = components>=257;
    let step = if wide {9} else {7};
    if !poc.len().is_multiple_of(step) { return Err(bad("POC record length")); }
    let mut seen = vec![false;(levels+1)*components];
    let mut work = 0;
    for row in poc.chunks_exact(step) {
        let start = if wide { super::get16(&row[1..]) } else { row[1] as usize };
        let i = if wide {3} else {2};
        let end = match if wide { super::get16(&row[6..]) } else { row[5] as usize } {
            0=>256, n=>n,
        };
        let order = row[step-1];
        let (first,last) = (usize::from(row[0]),usize::from(row[i+2]));
        if end<=start || first>=last || last>33 || order>4 || end>16384 { return Err(bad("POC range")); }
        if super::get16(&row[i..])<layers || (order==1 && layers>1) {
            return Err(super::feature("partial or interleaved POC layers"));
        }
        let offset = slots.len();
        let mut add = |c:usize,r:usize| -> R<()> {
            work += 1;
            if work>1<<20 { return Err(super::feature("POC traversal limit")); }
            let index = r*components+c;
            if !std::mem::replace(&mut seen[index],true) { slots.push((index,0)); }
            Ok(())
        };
        if order<=2 {
            for r in first..last.min(levels+1) { for c in start..end.min(components) { add(c,r)?; } }
        } else {
            for c in start..end.min(components) { for r in first..last.min(levels+1) { add(c,r)?; } }
        }
        if order==0 {
            let span = slots.len()-offset;
            for slot in &mut slots[offset..] { slot.1 = span; }
        }
    }
    if slots.len()!=seen.len() { return Err(bad("POC coverage")); }
    Ok(slots)
}

// H.1, E-6. A fractional magnitude has one more bit. Its midpoint
// belongs at the retained precision, including after stripping padding.
fn unshift(v:i32, shift:u8, fractional:bool) -> i32 {
    let m = v.unsigned_abs();
    if m < 1 << (shift+u8::from(fractional)) { return v; }
    let midpoint = fractional && m & ((1<<shift)-1) != 0;
    v.signum()*((m>>shift) | u32::from(midpoint)) as i32
}

#[test]
fn roi_keeps_the_midpoint_at_the_retained_precision() {
    assert_eq!(unshift(15,3,true),15);
    assert_eq!(unshift(-17,3,true),-3);
    assert_eq!(unshift(32,3,true),4);
    assert_eq!(unshift(16,3,false),2);
}

pub(super) fn decode_tile<'a>(mut body: &'a [u8], mut headers: Option<&'a [u8]>,
                              layout: &[(usize,usize,&Coding)], poc:Option<&[u8]>, shifts:&[u8],bound:usize) -> R<Vec<Vec<i32>>> {
    let components = layout.len();
    let c = layout[0].2;
    let mut levels = c.levels;
    for &(w,h,style) in layout {
        geometry(w,h,1,style)?;
        levels = levels.max(style.levels);
    }
    // B.6 and B.12. Store one entry per precinct. For LRCP all
    // precincts repeat together, for RLCP only a resolution repeats.
    let mut slots = Vec::new();
    let mut spatial = false;
    let max = headers.unwrap_or(body).len()/c.layers;
    for (i,&(w,h,style)) in layout.iter().enumerate() {
        for r in 0..=style.levels {
            let (pw,ph) = extent(style,r);
            let scale = 1<<(style.levels-r);
            let nx = w.div_ceil(scale).div_ceil(pw);
            let ny = h.div_ceil(scale).div_ceil(ph);
            if slots.len()+nx*ny>max { return Err(bad("fewer bytes than packets")); }
            if slots.len()+nx*ny>65536 { return Err(super::feature("more than 65536 precincts")); }
            if nx*ny>1 { spatial = true; }
            if nx*ny>1 && (poc.is_some() || matches!(c.order,2|3)) { return Err(super::feature("spatial progression with multiple precincts")); }
            for y in 0..ny { for x in 0..nx { slots.push((r*components+i,x,y,1)); } }
        }
    }
    if let Some(d) = poc {
        if layout.iter().any(|v| v.2.levels!=levels) { return Err(super::feature("POC with mixed resolutions")); }
        let changes = progression(d,components,levels,c.layers)?;
        for (slot,(index,span)) in slots.iter_mut().zip(changes) {
            *slot = (index,0,0,span.max(1));
        }
    } else if spatial && c.order==4 {
        slots.sort_by_key(|&(index,x,y,_)| {
            let component = index%components;
            let style = layout[component].2;
            let r = index/components;
            let (pw,ph) = extent(style,r);
            (component,(y*ph)<<(style.levels-r),(x*pw)<<(style.levels-r),r)
        });
    } else if c.order<=2 {
        slots.sort_by_key(|v| v.0);
        if c.order<2 {
            for block in slots.chunk_by_mut(|a,b| c.order==0 || a.0/components==b.0/components) {
                let span = block.len();
                for slot in block { slot.3 = span; }
            }
        }
    }
    let mut precincts: Vec<Vec<Band>> = (0..slots.len()).map(|_| Vec::new()).collect();
    let mut first = 0;
    let mut budget = 1usize<<18;
    for p in 0..slots.len()*c.layers {
        let span = slots[first].3;
        let offset = p-first*c.layers;
        let pos = first+offset%span;
        let (index,px,py,_) = slots[pos];
        let layer = offset/span;
        if offset+1==span*c.layers { first += span; }
        if c.sop && body.starts_with(&[255,145]) {
            let marker = take(&mut body, 6)?;
            if marker[2..4] != [0,4] || marker[4..] != (p as u16).to_be_bytes() {
                return Err(bad("wrong SOP length or sequence number"));
            }
        }
        let mut bits = Reader::new(headers.unwrap_or(body));
        let (w,h,c) = layout[index%components];
        let group = &mut precincts[pos];
        let present = bits.bit()?;
        if present {
            if group.is_empty() {
                *group = area(w,h,index/components,c,px,py,&mut budget)?;
                for band in group.iter_mut() {
                    band.mb += usize::from(shifts[index%components]);
                    if band.mb>30 { return Err(super::feature("ROI exceeds 30 magnitude bits")); }
                }
            }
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
    for ((index,_,_,_),group) in slots.into_iter().zip(precincts) {
        let plane = &mut out[index%components];
        let (w,_,c) = layout[index%components];
        for band in group {
            for (i,b) in band.blocks.iter().enumerate() {
                if b.passes == 0 { continue; }
                let (x,y,bw,bh) = band.rect(i,c);
                let mut block = b.samples(bw,bh,band.kind,c,band.mb,bound)?;
                let shift = shifts[index%components];
                if shift>0 {
                    // H.1 Maxshift. Discard the background extension bits
                    // only for coefficients with nonzero upper planes.
                    for v in &mut block {
                        *v = unshift(*v,shift,c.fractional);
                    }
                }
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
            let mut group = bands(w,h,r,c)?;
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
        Coding { levels, fractional:false, precincts:vec![], block_w: 4, block_h: 4, style: 0, order: 0,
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
        let mut group = bands(12,8,0,&coding(0)).unwrap();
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
