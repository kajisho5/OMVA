//! Subsample interpolation, compound masks and overlapped prediction (§7.11.3).
use super::*;
use filters::*;

#[derive(Clone,Copy)]
pub(super) struct Region {
    pub p: usize, pub x: usize, pub y: usize, pub w: usize, pub h: usize,
    pub sx: usize, pub sy: usize,
}

fn axis(x: usize, delta: i32, sub: usize, src: u32, dst: u32) -> (i32,i32) {
    let scale = ((src as i64*16384+dst as i64/2)/dst as i64) as i32;
    let center = x as i32*16+(2*delta >> sub)+8;
    let base = center as i64*scale as i64-131072;
    ((base.signum()*((base.abs()+128) >> 8)) as i32+32,(scale+8) >> 4)
}

// Each input is a 12-bit sample or the rounded horizontal sum.
// The absolute tap sum is at most 256, so both sums fit i32.
// Explicit wrapping operations let LLVM vectorize with overflow checks on.
fn filter_row<T: Copy + Into<i32>>(dst: &mut [i32], src: &[T], step: usize, taps: &[i32;8], shift: u32) {
    let w = dst.len();
    if std::mem::size_of::<T>() == 1 {
        // All subpel taps are even. Halving them keeps an 8-bit
        // horizontal or vertical pass within signed 16-bit lanes.
        let mut sum = [0i16;128];
        let sum = &mut sum[..w];
        sum.fill(1 << (shift-2));
        for (k,&tap) in taps.iter().enumerate() {
            if tap == 0 { continue; }
            let factor = (tap>>1) as i16;
            for (v,&s) in sum.iter_mut().zip(&src[k*step..k*step+w]) {
                *v = v.wrapping_add(factor.wrapping_mul(s.into() as i16));
            }
        }
        for (d,&v) in dst.iter_mut().zip(sum.iter()) { *d = i32::from(v >> (shift-1)); }
        return;
    }
    // Slice all rows before entering the loop so no indexing checks
    // split the dot product. The filters have four, six or eight taps.
    let row = |k: usize| &src[k*step..k*step+w];
    let [a,b,c,d,e,f,g,h] = taps;
    let half = 1 << (shift-1);
    let mul = |x: T, t: &i32| t.wrapping_mul(x.into());
    let (r2,r3,r4,r5) = (row(2),row(3),row(4),row(5));
    if *a == 0 && *h == 0 {
        if *b == 0 && *g == 0 {
            for j in 0..w {
                dst[j] = mul(r2[j],c).wrapping_add(mul(r3[j],d))
                    .wrapping_add(mul(r4[j],e)).wrapping_add(mul(r5[j],f)).wrapping_add(half) >> shift;
            }
        } else {
            let (r1,r6) = (row(1),row(6));
            for j in 0..w {
                dst[j] = mul(r1[j],b).wrapping_add(mul(r2[j],c))
                    .wrapping_add(mul(r3[j],d)).wrapping_add(mul(r4[j],e))
                    .wrapping_add(mul(r5[j],f)).wrapping_add(mul(r6[j],g)).wrapping_add(half) >> shift;
            }
        }
    } else {
        let (r0,r1,r6,r7) = (row(0),row(1),row(6),row(7));
        for j in 0..w {
            dst[j] = mul(r0[j],a).wrapping_add(mul(r1[j],b))
                .wrapping_add(mul(r2[j],c)).wrapping_add(mul(r3[j],d))
                .wrapping_add(mul(r4[j],e)).wrapping_add(mul(r5[j],f))
                .wrapping_add(mul(r6[j],g)).wrapping_add(mul(r7[j],h)).wrapping_add(half) >> shift;
        }
    }
}

// Reuse the same block storage across both reference lists, planes and
// successive predictions. Each thread runs its own tile decoder.
struct Work {
    first: Vec<i32>,
    second: Vec<i32>,
    horizontal: Vec<i32>,
}

thread_local! {
    static WORK: std::cell::RefCell<Work> = const { std::cell::RefCell::new(Work {
        first: Vec::new(),second: Vec::new(),horizontal: Vec::new(),
    }) };
}

fn buffer(v: &mut Vec<i32>, n: usize) -> &mut [i32] {
    if v.len() < n { v.resize(n,0); }
    &mut v[..n]
}

fn subpel<T: Sample>(hdr: &Header, pic: &Frame<T>, area: Region, mv: Mv, filters: [u8;2], pair: bool, work: (&mut Vec<i32>,&mut Vec<i32>)) {
    let Region { p,x,y,w,h,sx,sy } = area;
    let (prediction,storage) = work;
    let out = buffer(prediction,w*h);
    let (x,dx) = axis(x,mv[1],sx,pic.width,hdr.width);
    let (y,dy) = axis(y,mv[0],sy,pic.height,hdr.height);
    let width = pic.width.div_ceil(1 << sx) as usize;
    let height = pic.height.div_ceil(1 << sy) as usize;
    let src = &pic.planes[p];
    let taps = |n: usize,i: u8| &SUBPEL_FILTERS[if n > 4 || i == 3 { i as usize } else { 4+(i == 1) as usize }];
    let (fx,fy) = (taps(w,filters[1]),taps(h,filters[0]));
    let a = if pic.depth == 12 { 5 } else { 3 };
    let b = if pair { 7 } else { 14-a };
    // With unit steps the filter is constant across a row. Separate
    // the identity phase so an integer motion vector needs no halo.
    if dx == 1024 && dy == 1024 {
        let (u,v) = (((x >> 6)&15) as usize,((y >> 6)&15) as usize);
        let (x,y) = (x >> 10,y >> 10);
        let margin = if u == 0 { 0 } else { 3 };
        let span = w+if u == 0 { 0 } else { 7 };
        let inside = x >= margin && (x-margin) as usize+span <= width;
        // Identity in x makes the first rounding exact. Fold its
        // remaining factor of 2^(7-a) into the vertical shift.
        if u == 0 && v != 0 && inside && y >= 3 && y as usize+h+4 <= height {
            let start = (y-3) as usize*width+x as usize;
            for (i,row) in out.chunks_exact_mut(w).enumerate() {
                filter_row(row,&src[start+i*width..],width,&fy[v],b+a-7);
            }
            return;
        }
        // If y is integral the horizontal pass writes the result. Only
        // fractional y needs seven halo rows of intermediate values.
        let rows = if v == 0 { h } else { h+7 };
        let tmp = if v == 0 { &mut *out } else { buffer(storage,rows*w) };
        // The widest block is 128 samples, with seven extra taps.
        let mut edge = [T::default();135];
        for (i,row) in tmp.chunks_exact_mut(w).enumerate() {
            let sy = y+i as i32-if v == 0 { 0 } else { 3 };
            let start = sy.clamp(0,height as i32-1) as usize*width;
            let window = if inside {
                let left = start+(x-margin) as usize;
                &src[left..left+span]
            } else {
                // AV1 extends the first and last sample of a scanline.
                // Clamp once per source sample, not once for each tap.
                for (k,dst) in edge[..span].iter_mut().enumerate() {
                    *dst = src[start+(x-margin+k as i32).clamp(0,width as i32-1) as usize];
                }
                &edge[..span]
            };
            if u == 0 {
                let shift = if v == 0 { 14-a-b } else { 7-a };
                for (d,&s) in row.iter_mut().zip(window) { *d = (s.word() as i32) << shift; }
            } else {
                filter_row(row,window,1,&fx[u],a);
                if v == 0 && b > 7 {
                    for d in row { *d = d.wrapping_add(1 << (b-8)) >> (b-7); }
                }
            }
        }
        if v != 0 {
            for (i,row) in out.chunks_exact_mut(w).enumerate() {
                filter_row(row,&storage[i*w..],w,&fy[v],b);
            }
        }
        return;
    }
    let rows = ((h-1)*dy as usize).div_ceil(1024)+8;
    let tmp = buffer(storage,w*rows);
    for j in 0..w {
        let pos = x+j as i32*dx;
        let filter = &fx[((pos >> 6)&15) as usize];
        let col: [usize;8] = std::array::from_fn(|k| ((pos >> 10)+k as i32-3).clamp(0,width as i32-1) as usize);
        for i in 0..rows {
            let row = ((y >> 10)+i as i32-3).clamp(0,height as i32-1) as usize;
            let mut v = 1 << (a-1);
            for k in 0..8 { v += filter[k]*src[row*width+col[k]].word() as i32; }
            tmp[i*w+j] = v >> a;
        }
    }
    for i in 0..h {
        let pos = (y&1023)+i as i32*dy;
        let filter = &fy[((pos >> 6)&15) as usize];
        let row = (pos >> 10) as usize;
        for j in 0..w {
            let mut v = 1 << (b-1);
            for k in 0..8 { v += filter[k]*tmp[(row+k)*w+j]; }
            out[i*w+j] = v >> b;
        }
    }
}

fn wedge(w: usize, h: usize, index: usize, sign: bool) -> Vec<i32> {
    let shape = if h > w { 0 } else if h < w { 1 } else { 2 };
    let [d,u,v] = WEDGE_CODEBOOK[shape][index];
    let sample = |x: usize,y: usize| {
        let x = x as i32+32-(u*w/8) as i32;
        let y = y as i32+32-(v*h/8) as i32;
        let (x,y) = if matches!(d,0|2|5) { (y,x) } else { (x,y) };
        let x = if d >= 4 { 63-x } else { x };
        let (pos,values) = if d < 2 { (x,[0,2,7,21,43,57,62,64]) }
            else if y&1 == 0 { (x-16+y/2,[1,4,11,27,46,58,62,63]) }
            else { (x-15+y/2,[1,2,6,18,37,53,60,63]) };
        let value = match pos { ..=27 => 0,36.. => 64,_ => values[(pos-28) as usize] };
        if d >= 4 { 64-value } else { value }
    };
    let sum = (0..w).map(|x| sample(x,0)).sum::<i32>()+(1..h).map(|y| sample(0,y)).sum::<i32>();
    let count = (w+h-1) as i32;
    let flip = (sum+count/2)/count < 32;
    (0..w*h).map(|i| {
        let v = sample(i%w,i/w);
        if sign == flip { v } else { 64-v }
    }).collect()
}

fn distance([a,b]: [i32;2]) -> i32 {
    let order = (b <= a) as usize;
    let (near,far) = (a.min(b),a.max(b));
    let i = [3,5,7].into_iter().position(|k| near*k > 2*far).unwrap_or(3);
    [[9,7],[11,5],[12,4],[13,3]][i][order]
}

fn mask_at(mask: &[i32], area: Region, x: usize, y: usize) -> i32 {
    let Region { sx,sy,w,.. } = area;
    let mut sum = (1 << (sx+sy)) >> 1;
    for j in 0..=sy {
        for i in 0..=sx { sum += mask[((y << sy)+j)*(w << sx)+(x << sx)+i]; }
    }
    sum >> (sx+sy)
}

fn overlap(n: usize) -> &'static [i32] {
    match n {
        2 => &[45,64],
        4 => &[39,50,59,64],
        8 => &[36,42,48,53,57,61,64,64],
        16 => &[34,37,40,43,46,49,52,54,56,58,60,61,64,64,64,64],
        _ => &[33,35,36,38,40,41,43,44,45,47,48,50,51,52,53,55,
            56,57,58,59,60,60,61,62,64,64,64,64,64,64,64,64],
    }
}

impl<'a, T: Sample> Tile<'a, T> {
    fn source(&self, r: u8) -> R<&'a Frame<T>> {
        require((1..=7).contains(&r),"invalid AV1 prediction reference")?;
        let saved = self.slots.get(self.h.refs[r as usize-1])?;
        require(self.s.format == saved.h.format,"incompatible AV1 prediction format")?;
        T::get(&saved.picture).ok_or_else(|| invalid("incompatible AV1 reference depth"))
    }

    fn obmc(&mut self, b: &Block, area: Region, work: &mut Work) -> R<()> {
        let Region { p,w,h,sx,sy,.. } = area;
        for col in [false,true] {
            let (limit,n,end) = if col {
                if b.x == self.left { continue; }
                (MI_HEIGHT_LOG2[b.size],b.h(),self.bottom-b.y)
            } else {
                if b.y == self.top || w.max(h) < 8 || w*h < 64 { continue; }
                (MI_WIDTH_LOG2[b.size],b.w(),self.right-b.x)
            };
            let mut count = 0;
            let mut i = 0;
            while count < limit.min(4) && i < n.min(end) {
                let (x,y) = if col { (b.x,b.y+i) } else { (b.x+i,b.y) };
                let info = if col { self.frame.info(x-1,y|4) } else { self.frame.info(x|4,y-1) };
                let step = 4*(if col { NUM_4X4_BLOCKS_HIGH } else { NUM_4X4_BLOCKS_WIDE })[info.size as usize].clamp(2,16);
                i += step;
                if info.refs[0] == 0 { continue; }
                count += 1;
                let (x,y) = (x >> sx,y >> sy);
                let (w,h) = if col { ((w/2).min(32 >> sx),h.min(step >> sy)) }
                    else { (w.min(step >> sx),(h/2).min(32 >> sy)) };
                let mask = overlap(if col { w } else { h });
                let pic = self.source(info.refs[0])?;
                subpel(self.h,pic,Region { x,y,w,h,..area },info.mv[0],info.filters,false,
                    (&mut work.first,&mut work.horizontal));
                let pred = &work.first;
                let plane = &mut self.frame.planes[p];
                for j in 0..h {
                    for k in 0..w {
                        let m = mask[if col { k } else { j }];
                        let v = pred[j*w+k].clamp(0,(1 << self.s.format.depth)-1);
                        let at = plane.index(x+k,y+j);
                        let dst = &mut plane.data[at];
                        *dst = T::clipped(((m*(dst.word() as i32)+(64-m)*v+32) >> 6) as u16);
                    }
                }
            }
        }
        Ok(())
    }

    fn region(&mut self, b: &Block, area: Region, info: Info, mask: &mut Vec<i32>, work: &mut Work) -> R<()> {
        let Region { p,x,y,w,h,.. } = area;
        let depth = self.s.format.depth;
        let max = (1 << depth)-1;
        let pair = info.refs[1] != 0;
        let post = if !pair { 0 } else if depth == 12 { 2 } else { 4 };
        let primary = self.source(info.refs[0])?;
        // For an unscaled integer translation the two identity filters
        // together have zero net shift in single-reference prediction.
        if !pair && b.ii.is_none() && b.motion == 0 && !matches!(b.mode[0],16|24) {
            let src = primary;
            let [dy,dx] = info.mv[0];
            let (ux,uy) = (3+area.sx,3+area.sy);
            if src.width == self.h.width && src.height == self.h.height && dx&((1 << ux)-1) == 0 && dy&((1 << uy)-1) == 0 {
                let (u,v) = (x as i32+(dx >> ux),y as i32+(dy >> uy));
                let stride = src.width.div_ceil(1 << area.sx) as usize;
                let height = src.height.div_ceil(1 << area.sy) as usize;
                let plane = &mut self.frame.planes[p];
                let at = plane.index(x,y);
                let input = &src.planes[p];
                if u >= 0 && v >= 0 && u as usize+w <= stride && v as usize+h <= height {
                    let from = v as usize*stride+u as usize;
                    for (dst,row) in plane.data[at..].chunks_mut(plane.stride)
                        .zip(input[from..].chunks(stride)).take(h) {
                        dst[..w].copy_from_slice(&row[..w]);
                    }
                } else {
                    for j in 0..h {
                        let start = (v+j as i32).clamp(0,height as i32-1) as usize*stride;
                        let left = at+j*plane.stride;
                        for (i,dst) in plane.data[left..left+w].iter_mut().enumerate() {
                            *dst = input[start+(u+i as i32).clamp(0,stride as i32-1) as usize];
                        }
                    }
                }
                return Ok(());
            }
        }
        let mut prediction = |list: usize, dst: &mut Vec<i32>| -> R<()> {
            let r = info.refs[list];
            let src = if list == 0 { primary } else { self.source(r)? };
            if w.min(h) >= 8 && !self.h.integer && (b.motion == 2 ||
                (matches!(b.mode[0],16|24) && self.h.params.types[r as usize-1] > 1 &&
                 src.width == self.h.width && src.height == self.h.height)) {
                let params = if b.motion == 2 { warp::local(b) } else { Some(self.h.params.motion[r as usize-1]) };
                if let Some(v) = params.and_then(|g| warp::warp(src,area,g,pair)) { *dst = v; return Ok(()); }
            }
            subpel(self.h,src,area,info.mv[list],info.filters,pair,(dst,&mut work.horizontal));
            Ok(())
        };
        prediction(0,&mut work.first)?;
        if pair { prediction(1,&mut work.second)?; }
        let first = &work.first[..w*h];
        let second = if pair { &work.second[..w*h] } else { &[] };
        let weight = if pair && b.mix == 0 {
            distance(info.refs.map(|r| self.s.distance(self.h.hints[r as usize-1],self.h.hint).abs().min(31)))
        } else { 8 };
        if p == 0 && b.mix == 3 {
            let shift = depth-8+post;
            mask.extend(first.iter().zip(second).map(|(v,u)| {
                let diff = ((v-u).abs()+(1 << (shift-1))) >> shift;
                let m = (38+diff/16).min(64);
                if b.invert { 64-m } else { m }
            }));
        }
        if let Some(mode) = b.ii {
            let tx = (0..19).find(|&t| TX_WIDTH[t] == w && TX_HEIGHT[t] == h)
                .ok_or_else(|| invalid("invalid AV1 inter-intra size"))?;
            let intra = Block { x:b.x,y:b.y,size:b.size,mode:[[0,1,2,9][mode];2],..Block::default() };
            self.predict(&intra,p,x,y,tx)?;
        }
        let plane = &mut self.frame.planes[p];
        for (j,row) in first.chunks_exact(w).enumerate() {
            let at = plane.index(x,y+j);
            let dest = &mut plane.data[at..at+w];
            if let Some(mode) = b.ii {
                for (i,(dst,&a)) in dest.iter_mut().zip(row).enumerate() {
                    let step = 128/w.max(h);
                    let m = if b.wedge.is_some() { mask_at(mask,area,i,j) }
                        else if mode == 0 { 32 }
                        else { II_WEIGHTS_1D[[0,j,i,i.min(j)][mode]*step] };
                    let v = (m*(dst.word() as i32)+(64-m)*a.clamp(0,max)+32) >> 6;
                    *dst = T::clipped(v as u16);
                }
            } else if !pair {
                for (dst,&a) in dest.iter_mut().zip(row) {
                    *dst = T::clipped(a.clamp(0,max) as u16);
                }
            } else {
                let other = &second[j*w..j*w+w];
                if b.mix <= 1 {
                    let round = 8 << post;
                    for ((dst,&a),&c) in dest.iter_mut().zip(row).zip(other) {
                        let v = a.wrapping_mul(weight).wrapping_add(c.wrapping_mul(16-weight))
                            .wrapping_add(round) >> (4+post);
                        *dst = T::clipped(v.clamp(0,max) as u16);
                    }
                } else {
                    for (i,((dst,&a),&c)) in dest.iter_mut().zip(row).zip(other).enumerate() {
                        let m = mask_at(mask,area,i,j);
                        let v = (m*a+(64-m)*c+(32 << post)) >> (6+post);
                        *dst = T::clipped(v.clamp(0,max) as u16);
                    }
                }
            }
        }
        if b.motion == 1 { self.obmc(b,area,work)?; }
        Ok(())
    }

    pub(super) fn compensate(&mut self, b: &Block) -> R<()> {
        WORK.with_borrow_mut(|work| self.compensate_with(b,work))
    }

    fn compensate_with(&mut self, b: &Block, work: &mut Work) -> R<()> {
        let mut mask = b.wedge.map_or_else(Vec::new,|i| wedge(b.w(),b.h(),i,b.invert));
        let current = Info { mv:b.mv, refs:b.refs, filters:b.filters,..Info::default() };
        for p in 0..if b.chroma { 3 } else { 1 } {
            let plane = &self.frame.planes[p];
            let (sx,sy) = (plane.sx,plane.sy);
            let (w,h) = b.dimensions(plane);
            let (x,y) = ((b.x >> sx)&!3,(b.y >> sy)&!3);
            let area = Region { p,x,y,w,h,sx,sy };
            let (pw,ph) = (b.w() >> sx,b.h() >> sy);
            if pw == w && ph == h {
                self.region(b,area,current,&mut mask,work)?;
                continue;
            }
            // A shared chroma block uses the last vector for the whole
            // region if any of its luma blocks was predicted intra.
            let mut pieces = Vec::new();
            for j in (0..h).step_by(ph) {
                for i in (0..w).step_by(pw) {
                    let (u,v) = ((x << sx)+4*(i/pw),(y << sy)+4*(j/ph));
                    let info = if (u,v) == (b.x,b.y) { current } else { self.frame.info(u,v) };
                    pieces.push((Region { x:x+i,y:y+j,w:pw,h:ph,..area },info));
                }
            }
            if pieces.iter().any(|(_,i)| i.refs[0] == 0) {
                self.region(b,area,current,&mut mask,work)?;
            } else {
                for (part,info) in pieces { self.region(b,part,info,&mut mask,work)?; }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation_centers_and_sums() {
        assert_eq!(axis(7,-1,0,128,128),(7*1024-128+32,1024));
        assert_eq!(axis(1,1,1,128,64),(2*1024+512+128+32,2048));
        assert_eq!(axis(0,0,0,64,128),(-256+32,512));
        for taps in SUBPEL_FILTERS.iter().flatten().chain(&WARPED_FILTERS) {
            assert_eq!(taps.iter().sum::<i32>(),128);
        }
    }

    #[test]
    fn fractional_rows_match_scalar_sums() {
        fn check<T: Copy + Into<i32>>(src: &[T], step: usize, taps: &[i32;8], shift: u32) {
            let mut out = [0;128];
            filter_row(&mut out,src,step,taps,shift);
            for (i,&actual) in out.iter().enumerate() {
                let mut sum = 1 << (shift-1);
                for k in 0..8 { sum += taps[k]*src[i+step*k].into(); }
                assert_eq!(actual,sum >> shift);
            }
        }
        let bytes: [u8;1024] = std::array::from_fn(|i| ((i*109)^(i/3)) as u8);
        let words = bytes.map(|b| u16::from(b)*16);
        let signed = bytes.map(|b| i32::from(b)*128-4096);
        for taps in SUBPEL_FILTERS.iter().flatten() {
            assert!(taps.iter().all(|&t| t%2 == 0));
            assert!(taps.iter().map(|t| t.abs()).sum::<i32>() <= 256);
            for step in [1,128] {
                for shift in [3,7] { check(&bytes,step,taps,shift); }
                check(&words,step,taps,5);
                check(&signed,step,taps,11);
            }
        }
    }

    #[test]
    fn masks_and_distance() {
        for (w,h) in [(8,8),(16,32),(32,8)] {
            for i in 0..16 {
                let normal = wedge(w,h,i,false);
                let other = wedge(w,h,i,true);
                for (a,b) in normal.iter().zip(other) { assert_eq!(a+b,64); }
                let top = normal[..w].iter().sum::<i32>();
                let side = normal.iter().step_by(w).skip(1).sum::<i32>();
                assert!((top+side)*2 >= 63*(w+h-1) as i32);
            }
        }
        assert_eq!(distance([1,4]),13);
        assert_eq!(distance([4,1]),3);
        assert_eq!(distance([2,4]),11);
    }
}
