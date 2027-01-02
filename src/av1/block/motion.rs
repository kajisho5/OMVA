//! Motion vector syntax and spatial candidates (§§5.11, 7.10).
use super::*;

// Row, column in eighths of a luma sample.
pub(super) type Mv = [i32;2];

/// A component of a vector, for a block of `n` samples at `x`. It leads at most 16 samples
/// beyond the picture (context and clamping process, §7.10.2).
fn near(v: i32, x: usize, n: usize, end: usize) -> i32 {
    v.clamp(-128-8*(x+n) as i32,128+8*(end-x) as i32)
}

/// Whether the block at `to` may copy from one whose last sample is `from` (assign mv
/// semantics): four blocks of 64 samples lie between them, also if the rows of superblocks
/// are decoded side by side. `pitch` is the width of the tile in such blocks.
fn is_decoded(to: (i32,i32), from: (i32,i32), sb: i32, pitch: i32) -> bool {
    let (rows,cols) = (to.1/sb-from.1/sb,to.0/64-from.0/64);
    rows >= 0 && rows*pitch+cols > 4 && rows*(4+sb/64)+cols > 4
}

impl<T: Sample> Tile<'_, T> {
    pub(super) fn vector(&mut self, mut pred: Mv, copy: bool) -> R<Mv> {
        let k = copy as usize;
        let c = &mut self.c;
        let r = &mut self.r;
        let joint = r.read(&mut c.mv_joint[k])?;
        for (i,v) in pred.iter_mut().enumerate() {
            if joint & (2 >> i) == 0 { continue; }
            let negative = r.read(&mut c.mv_sign[k][i])? != 0;
            let class = r.read(&mut c.mv_class[k][i])?;
            let integer = if class == 0 { r.read(&mut c.mv_class0_bit[k][i])? } else {
                let mut bits = 1 << class;
                for j in 0..class { bits |= r.read(&mut c.mv_bit[k][i][j])? << j; }
                bits
            };
            let frac = if self.h.integer { 3 } else if class == 0 {
                r.read(&mut c.mv_class0_fr[k][i][integer])?
            } else { r.read(&mut c.mv_fr[k][i])? };
            let hp = if !self.h.high_precision { 1 } else if class == 0 {
                r.read(&mut c.mv_class0_hp[k][i])?
            } else { r.read(&mut c.mv_hp[k][i])? };
            let mag = (integer*8+frac*2+hp+1) as i32;
            *v += if negative { -mag } else { mag };
        }
        require(pred.iter().all(|v| v.abs() < 16384),"AV1 motion vector outside signed 15-bit range")?;
        Ok(pred)
    }

    fn scan_line(&self, b: &Block, col: bool, distance: usize, mut visit: impl FnMut(Info,usize)) {
        let (u,v,n,edge,start) = if col { (b.y,b.x,b.h(),self.bottom,self.left) }
            else { (b.x,b.y,b.w(),self.right,self.top) };
        let d = distance*4-if distance > 1 { v&4 } else { 0 };
        if v < start+d { return; }
        let first = if distance > 1 { u|4 } else { u };
        let min = if n >= 64 { 16 } else if distance > 1 { 8 } else { 4 };
        let mut pos = first;
        while pos < edge.min(first+n.min(64)) {
            let info = if col { self.frame.info(v-d,pos) } else { self.frame.info(pos,v-d) };
            let sizes = if col { &NUM_4X4_BLOCKS_HIGH } else { &NUM_4X4_BLOCKS_WIDE };
            let step = (sizes[info.size as usize]*4).min(n).max(min);
            visit(info,step/2);
            pos += step;
        }
    }

    fn clamp(&self, b: &Block, mv: Mv) -> Mv {
        let p = &self.frame.planes[0];
        [near(mv[0],b.y,b.h(),p.h),near(mv[1],b.x,b.w(),p.w)]
    }

    fn copy_predictor(&self, b: &Block) -> Mv {
        let mut stack = Vec::<(Mv,usize)>::new();
        let add = |stack: &mut Vec<(Mv,usize)>, info: Info, weight| {
            if !info.inter { return; }
            if let Some(entry) = stack.iter_mut().find(|entry| entry.0 == info.mv[0]) {
                entry.1 += weight;
            } else if stack.len() < 8 { stack.push((info.mv[0],weight)); }
        };
        self.scan_line(b,false,1,|i,w| add(&mut stack,i,w));
        self.scan_line(b,true,1,|i,w| add(&mut stack,i,w));
        if b.y > self.top && b.w().max(b.h()) <= 64 && b.x+b.w() < self.right {
            add(&mut stack,self.frame.info(b.x+b.w(),b.y-1),4);
        }
        // A legal copy vector is never zero. Distant candidates only
        // supply a predictor if the first group was empty, but repeated
        // vectors still add weight to that first group.
        let nearest = stack.len();
        if b.x > self.left && b.y > self.top { add(&mut stack,self.frame.info(b.x-1,b.y-1),4); }
        for d in [3,5] {
            if d == 3 || b.h() > 4 { self.scan_line(b,false,d,|i,w| add(&mut stack,i,w)); }
            if d == 3 || b.w() > 4 { self.scan_line(b,true,d,|i,w| add(&mut stack,i,w)); }
        }
        if nearest > 0 { stack.truncate(nearest); }
        if let Some(&(mv,_)) = stack.iter().rev().max_by_key(|e| e.1) { return self.clamp(b,mv); }
        let sb = self.s.sb as i32;
        if b.y-self.top < sb as usize { [0,-8*(sb+256)] } else { [-8*sb,0] }
    }

    pub(super) fn copy_block(&mut self, b: &mut Block) -> R<()> {
        b.inter = true;
        b.mv[0] = self.vector(self.copy_predictor(b),true)?;
        let [dy,dx] = b.mv[0].map(|v| v/8);
        let (x,y) = (b.x as i32+dx,b.y as i32+dy);
        let (right,bottom) = (x+b.w() as i32,y+b.h() as i32);
        let (sx,sy) = self.s.format.sub;
        let left = if b.chroma && b.w() == 4 && sx == 1 { x-4 } else { x };
        let top = if b.chroma && b.h() == 4 && sy == 1 { y-4 } else { y };
        require(left >= self.left as i32 && top >= self.top as i32 && right <= self.right as i32 &&
            bottom <= self.bottom as i32,"AV1 intra copy leaves tile")?;
        let pitch = (self.right-self.left).div_ceil(64) as i32;
        require(is_decoded((b.x as i32,b.y as i32),(right-1,bottom-1),self.s.sb as i32,pitch),
            "AV1 intra copy violates superblock delay")?;
        for p in &mut self.frame.planes[..if b.chroma { 3 } else { 1 }] {
            let (w,h) = b.dimensions(p);
            let (x,y) = ((b.x >> p.sx)&!3,(b.y >> p.sy)&!3);
            // Bilinear filtering at integer or half chroma positions.
            let (fx,fy) = ((dx & p.sx as i32) as usize,(dy & p.sy as i32) as usize);
            for j in y..y+h {
                for i in x..x+w {
                    let u = (i as i32+(dx >> p.sx)) as usize;
                    let v = (j as i32+(dy >> p.sy)) as usize;
                    let k = p.index(u,v);
                    let l = k+fy*p.stride;
                    let sum = p.data[k].word()+p.data[k+fx].word()+p.data[l].word()+p.data[l+fx].word();
                    let dst = p.index(i,j);
                    p.data[dst] = T::clipped((sum+2)/4);
                }
            }
        }
        Ok(())
    }
}

type Pair = [Mv;2];

#[derive(Default)]
struct Stack {
    entries: Vec<(Pair,usize)>,
    global: Pair,
    matches: [bool;2],
    nearest: usize,
    close: usize,
    new: bool,
    zero: usize,
}

impl Stack {
    fn add(&mut self, pair: Pair, weight: usize) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.0 == pair) { e.1 += weight; }
        else if self.entries.len() < 8 { self.entries.push((pair,weight)); }
    }

    fn drl(&self, i: usize) -> usize {
        if i >= self.nearest { 2 } else { (i+1 == self.nearest) as usize }
    }

    fn contexts(&self) -> (usize,usize) {
        let total = self.matches.iter().filter(|&&v| v).count();
        match self.close {
            0 => (total.min(1),total),
            1 => (3-self.new as usize,2+total),
            _ => (5-self.new as usize,5),
        }
    }
}

impl<T: Sample> Tile<'_, T> {
    fn lower(&self, mv: Mv) -> Mv {
        if self.h.high_precision { return mv; }
        if self.h.integer { mv.map(|v| v.signum()*((v.abs()+3)/8)*8) }
        else { mv.map(|v| v/2*2) }
    }

    fn global(&self, b: &Block, r: u8) -> Mv {
        if r == 0 { return [0;2]; }
        let i = r as usize-1;
        let g = self.h.params.motion[i];
        let x = (b.x+b.w()/2-1) as i32;
        let y = (b.y+b.h()/2-1) as i32;
        let shift = if self.h.high_precision { 13 } else { 14 };
        let round = |v: i32| v.signum()*((v.abs()+(1 << (shift-1))) >> shift)*(shift-12);
        self.lower(match self.h.params.types[i] {
            0 => [0;2],
            1 => [g[0] >> 13,g[1] >> 13],
            _ => [round(g[4]*x+(g[5]-65536)*y+g[1]),round((g[2]-65536)*x+g[3]*y+g[0])],
        })
    }

    fn spatial(&self, b: &Block, stack: &mut Stack, near: bool) {
        let mut visit = |v: Info, weight, col: bool| {
            if !v.inter { return; }
            let mut pair = [[0;2];2];
            let dual = b.refs[1] != 0;
            if dual {
                if v.refs != b.refs { return; }
                pair = v.mv;
            } else if let Some(i) = v.refs.iter().position(|&r| r == b.refs[0]) { pair[0] = v.mv[i]; }
            else { return; }
            stack.matches[col as usize] = true;
            if near && matches!(v.mode[0],17|20..=23|25) { stack.new = true; }
            let large = NUM_4X4_BLOCKS_WIDE[v.size as usize].min(NUM_4X4_BLOCKS_HIGH[v.size as usize]) >= 2;
            for (i,mv) in pair.iter_mut().enumerate().take(1+dual as usize) {
                if (large || dual) && matches!(v.mode[0],16|24) && self.h.params.types[b.refs[i] as usize-1] > 1 {
                    *mv = stack.global[i];
                }
                *mv = self.lower(*mv);
            }
            stack.add(pair,weight);
        };
        if near {
            self.scan_line(b,false,1,|i,w| visit(i,w,false));
            self.scan_line(b,true,1,|i,w| visit(i,w,true));
            if b.y > self.top && b.w().max(b.h()) <= 64 && b.x+b.w() < self.right {
                visit(self.frame.info(b.x+b.w(),b.y-1),4,false);
            }
        } else {
            if b.x > self.left && b.y > self.top { visit(self.frame.info(b.x-1,b.y-1),4,false); }
            for d in [3,5] {
                if d == 3 || b.h() > 4 { self.scan_line(b,false,d,|i,w| visit(i,w,false)); }
                if d == 3 || b.w() > 4 { self.scan_line(b,true,d,|i,w| visit(i,w,true)); }
            }
        }
    }

    fn temporal(&self, b: &Block, stack: &mut Stack) {
        let (w,h) = (b.w(),b.h());
        let mut point = |x: usize,y: usize| {
            if x < self.left || y < self.top || x >= self.right || y >= self.bottom { return; }
            let first = (x,y) == (b.x,b.y);
            if first { stack.zero = 1; }
            let Some(v) = self.field.at(x,y) else { return; };
            let pair = b.refs.map(|r| if r == 0 { [0;2] } else {
                self.lower(v.project(self.s.distance(self.h.hint,self.h.hints[r as usize-1])))
            });
            if first {
                stack.zero = pair.iter().flatten().zip(stack.global.iter().flatten())
                    .any(|(a,b)| (a-b).abs() >= 16) as usize;
            }
            stack.add(pair,2);
        };
        for y in (0..h.min(64)).step_by(if h >= 64 { 16 } else { 8 }) {
            for x in (0..w.min(64)).step_by(if w >= 64 { 16 } else { 8 }) {
                point(b.x+x,b.y+y);
            }
        }
        if (8..64).contains(&w) && (8..64).contains(&h) {
            for (x,y) in [(b.x.wrapping_sub(8),b.y+h),(b.x+w,b.y+h),(b.x+w,b.y+h-8)] {
                if x/64 == b.x/64 && y/64 == b.y/64 { point(x,y); }
            }
        }
    }

    fn extra(&self, b: &Block, stack: &mut Stack) {
        let count = b.w().min(b.h()).min(64).min(self.right-b.x).min(self.bottom-b.y);
        let mut same = [Vec::new(),Vec::new()];
        let mut other = [Vec::new(),Vec::new()];
        let future = |r: u8| self.s.distance(self.h.hints[r as usize-1],self.h.hint) > 0;
        let pair = b.refs[1] != 0;
        for col in [false,true] {
            if if col { b.x == self.left } else { b.y == self.top } { continue; }
            let mut i = 0;
            while i < count && stack.entries.len() < 2 {
                let v = if col { self.frame.info(b.x-1,b.y+i) } else { self.frame.info(b.x+i,b.y-1) };
                for (r,mv) in v.refs.into_iter().zip(v.mv) {
                    if r == 0 { continue; }
                    for k in 0..=pair as usize {
                        let m = if future(r) != future(b.refs[k]) { mv.map(|v| -v) } else { mv };
                        if !pair {
                            if !stack.entries.iter().any(|e| e.0[0] == m) { stack.entries.push(([m,[0;2]],2)); }
                        } else if r == b.refs[k] && same[k].len() < 2 { same[k].push(m); }
                        else if other[k].len() < 2 { other[k].push(m); }
                    }
                }
                i += 4*if col { NUM_4X4_BLOCKS_HIGH } else { NUM_4X4_BLOCKS_WIDE }[v.size as usize];
            }
        }
        if pair {
            let mut options = [stack.global;2];
            for k in 0..2 {
                for (out,&mv) in options.iter_mut().zip(same[k].iter().chain(&other[k])) { out[k] = mv; }
            }
            if stack.entries.is_empty() { stack.entries.push((options[0],2)); }
            stack.entries.push((options[(stack.entries[0].0 == options[0]) as usize],2));
        }
    }

    pub(super) fn assign(&mut self, b: &mut Block) -> R<()> {
        let mut stack = Stack { global:b.refs.map(|r| self.global(b,r)),..Stack::default() };
        self.spatial(b,&mut stack,true);
        stack.close = stack.matches[0] as usize+stack.matches[1] as usize;
        stack.nearest = stack.entries.len();
        if self.h.use_mvs { self.temporal(b,&mut stack); }
        self.spatial(b,&mut stack,false);
        let (near,far) = stack.entries.split_at_mut(stack.nearest);
        for group in [near,far] { group.sort_by_key(|e| std::cmp::Reverse(e.1)); }
        if stack.entries.len() < 2 { self.extra(b,&mut stack); }
        let (new,reference) = stack.contexts();
        let pair = b.refs[1] > 0;
        let f = self.h.params.features[b.segment];
        let mode = if b.skip_mode { 18 } else if f[6].is_some() || f[7].is_some() { 16 }
            else if pair {
                let ctx = [[0,1,1,1,1],[1,2,3,4,4],[4,4,5,6,7]][reference/2][new.min(4)];
                18+self.r.read(&mut self.c.compound_mode[ctx])?
            } else if self.r.read(&mut self.c.new_mv[new])? == 0 { 17 }
            else if self.r.read(&mut self.c.zero_mv[stack.zero])? == 0 { 16 }
            else { 14+self.r.read(&mut self.c.ref_mv[reference])? };
        b.mode[0] = mode;
        let mut idx = matches!(mode,15|19|22|23) as usize;
        if idx == 1 || mode == 17 || mode == 25 {
            for i in idx..idx+2 {
                if stack.entries.len() > i+1 && self.r.read(&mut self.c.drl_mode[stack.drl(i)])? != 0 {
                    idx = i+1;
                } else { break; }
            }
        }
        let kinds = [[14,14],[15,15],[16,16],[17,17],[14,14],[15,15],[14,17],[17,14],
            [15,17],[17,15],[16,16],[17,17]][mode-14];
        for (i,kind) in kinds.into_iter().enumerate().take(1+pair as usize) {
            let pos = if kind == 14 || (kind == 17 && stack.entries.len() <= 1) { 0 } else { idx };
            let pred = if kind == 16 { stack.global[i] } else {
                stack.entries.get(pos).map_or(stack.global[i],|e| self.clamp(b,e.0[i]))
            };
            b.mv[i] = if kind == 17 { self.vector(pred,false)? } else { pred };
            require(b.mv[i].iter().all(|v| v.abs() < 16384),"invalid AV1 predicted motion vector")?;
        }
        Ok(())
    }
}

#[test]
fn vectors_end_16_samples_beyond_the_picture() {
    // A block of 16 samples at 32 in a picture of 128, in eighths of a sample.
    assert_eq!([-9999,-512,-513,896,897].map(|v| near(v,32,16,128)),[-512,-512,-512,896,896]);
}

#[test]
fn copies_keep_their_distance() {
    // In the same row, four whole blocks lie between them.
    assert!(is_decoded((320,0),(63,63),64,10));
    assert!(!is_decoded((320,0),(64,63),64,10));
    // A row of superblocks further up, it can be at the same place.
    assert!(is_decoded((64,64),(64+63,63),64,10));
    assert!(!is_decoded((64,64),(128,63),64,10));
    assert!(is_decoded((64,128),(191,127),128,10));
    assert!(!is_decoded((64,128),(192,127),128,10));
    // In a narrow tile the order of decoding decides.
    assert!(!is_decoded((64,64),(64,63),64,3));
    assert!(!is_decoded((0,0),(0,64),64,10));
}
