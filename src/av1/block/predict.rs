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
    dst.fill(1 << (shift-1));
    for (k,&tap) in taps.iter().enumerate() {
        if tap == 0 { continue; }
        let start = k*step;
        for (d,&s) in dst.iter_mut().zip(&src[start..start+w]) {
            *d = d.wrapping_add(tap.wrapping_mul(s.into()));
        }
    }
    for d in dst { *d >>= shift; }
}

fn subpel<T: Sample>(hdr: &Header, pic: &Frame<T>, area: Region, mv: Mv, filters: [u8;2], pair: bool) -> Vec<i32> {
    let Region { p,x,y,w,h,sx,sy } = area;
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
        if x >= margin && x as usize+w+if u == 0 { 0 } else { 4 } <= width {
            let rows = if v == 0 { h } else { h+7 };
            let mut tmp = vec![0;rows*w];
            for (i,row) in tmp.chunks_exact_mut(w).enumerate() {
                let sy = y+i as i32-if v == 0 { 0 } else { 3 };
                let start = sy.clamp(0,height as i32-1) as usize*width+(x-margin) as usize;
                if u == 0 {
                    let shift = if v == 0 { 14-a-b } else { 7-a };
                    for (d,&s) in row.iter_mut().zip(&src[start..start+w]) {
                        *d = (s.word() as i32) << shift;
                    }
                } else {
                    filter_row(row,&src[start..start+w+7],1,&fx[u],a);
                    if v == 0 && b > 7 {
                        for d in row { *d = (*d+(1 << (b-8))) >> (b-7); }
                    }
                }
            }
            if v == 0 { return tmp; }
            let mut out = vec![0;w*h];
            for (i,row) in out.chunks_exact_mut(w).enumerate() {
                filter_row(row,&tmp[i*w..],w,&fy[v],b);
            }
            return out;
        }
    }
    let rows = ((h-1)*dy as usize).div_ceil(1024)+8;
    let mut tmp = vec![0;w*rows];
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
    let mut out = vec![0;w*h];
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
    out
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

    fn obmc(&mut self, b: &Block, area: Region) -> R<()> {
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
                let pred = subpel(self.h,pic,Region { x,y,w,h,..area },info.mv[0],info.filters,false);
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

    fn region(&mut self, b: &Block, area: Region, info: Info, mask: &mut Vec<i32>) -> R<()> {
        let Region { p,x,y,w,h,.. } = area;
        let depth = self.s.format.depth;
        let max = (1 << depth)-1;
        let pair = info.refs[1] != 0;
        let post = if !pair { 0 } else if depth == 12 { 2 } else { 4 };
        // For an unscaled integer translation the two identity filters
        // together have zero net shift in single-reference prediction.
        if !pair && b.ii.is_none() && b.motion == 0 && !matches!(b.mode[0],16|24) {
            let src = self.source(info.refs[0])?;
            let [dy,dx] = info.mv[0];
            let (ux,uy) = (8 << area.sx,8 << area.sy);
            if src.width == self.h.width && src.height == self.h.height && dx%ux == 0 && dy%uy == 0 {
                let (u,v) = (x as i32+dx/ux,y as i32+dy/uy);
                let stride = src.width.div_ceil(1 << area.sx) as usize;
                let height = src.height.div_ceil(1 << area.sy) as usize;
                if u >= 0 && v >= 0 && u as usize+w <= stride && v as usize+h <= height {
                    let plane = &mut self.frame.planes[p];
                    for j in 0..h {
                        let first = (v as usize+j)*stride+u as usize;
                        let at = plane.index(x,y+j);
                        plane.data[at..at+w].copy_from_slice(&src.planes[p][first..first+w]);
                    }
                    return Ok(());
                }
            }
        }
        let prediction = |list: usize| -> R<Vec<i32>> {
            let r = info.refs[list];
            let src = self.source(r)?;
            if w.min(h) >= 8 && !self.h.integer && (b.motion == 2 ||
                (matches!(b.mode[0],16|24) && self.h.params.types[r as usize-1] > 1 &&
                 src.width == self.h.width && src.height == self.h.height)) {
                let params = if b.motion == 2 { warp::local(b) } else { Some(self.h.params.motion[r as usize-1]) };
                if let Some(v) = params.and_then(|g| warp::warp(src,area,g,pair)) { return Ok(v); }
            }
            Ok(subpel(self.h,src,area,info.mv[list],info.filters,pair))
        };
        let first = prediction(0)?;
        let second = if pair { prediction(1)? } else { Vec::new() };
        let weight = if pair && b.mix == 0 {
            distance(info.refs.map(|r| self.s.distance(self.h.hints[r as usize-1],self.h.hint).abs().min(31)))
        } else { 8 };
        if p == 0 && b.mix == 3 {
            let shift = depth-8+post;
            mask.extend(first.iter().zip(&second).map(|(v,u)| {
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
        for j in 0..h {
            for i in 0..w {
                let idx = j*w+i;
                let at = plane.index(x+i,y+j);
                let dst = &mut plane.data[at];
                let a = first[idx];
                let v = if let Some(mode) = b.ii {
                    let step = 128/w.max(h);
                    let m = if b.wedge.is_some() { mask_at(mask,area,i,j) }
                        else if mode == 0 { 32 }
                        else { II_WEIGHTS_1D[[0,j,i,i.min(j)][mode]*step] };
                    (m*(dst.word() as i32)+(64-m)*a.clamp(0,max)+32) >> 6
                } else if !pair { a }
                else if b.mix <= 1 {
                    (weight*a+(16-weight)*second[idx]+(8 << post)) >> (4+post)
                } else {
                    let m = mask_at(mask,area,i,j);
                    (m*a+(64-m)*second[idx]+(32 << post)) >> (6+post)
                };
                *dst = T::clipped(v.clamp(0,max) as u16);
            }
        }
        if b.motion == 1 { self.obmc(b,area)?; }
        Ok(())
    }

    pub(super) fn compensate(&mut self, b: &Block) -> R<()> {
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
                self.region(b,area,current,&mut mask)?;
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
                self.region(b,area,current,&mut mask)?;
            } else {
                for (part,info) in pieces { self.region(b,part,info,&mut mask)?; }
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
