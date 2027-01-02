//! In-loop deblocking, first vertical edges and then horizontal ones (§7.14).
use super::*;

fn strength(h: &Header, v: &Info, i: usize) -> i32 {
    let p = &h.params;
    let delta = v.delta[if p.multi { i } else { 0 }] as i32;
    let base = (p.level[i]+delta).clamp(0,63);
    let level = (base+p.features[v.segment as usize][1+i].unwrap_or(0)).clamp(0,63);
    if !p.lf_enabled { return level; }
    let r = v.refs[0] as usize;
    let motion = !matches!(v.mode[0],16|24);
    let offset = p.deltas[r]+if r == 0 { 0 } else { p.deltas[8+motion as usize] };
    (level+(offset << (level >> 5))).clamp(0,63)
}

struct Edge {
    span: usize,
    step: usize,
    scale: i32,
    limit: i32,
    boundary: i32,
    threshold: i32,
}

impl Edge {
    // Start at each outermost output and move inward. The box sum loses
    // one copy of the repeated endpoint for each opposite-side sample.
    #[inline]
    fn flat<const N: usize, T: Sample>(&self, data: &mut [T], at: usize, p: &[i32;7], q: &[i32;7]) {
        let bits = if N == 6 { 4 } else { 3 };
        let mut left = (1 << (bits-1)) + N as i32*p[N] + q[0];
        let mut right = (1 << (bits-1)) + N as i32*q[N] + p[0];
        for i in 0..N {
            left += p[i];
            right += q[i];
        }
        for i in (0..N).rev() {
            let mut a = left+p[i];
            let mut b = right+q[i];
            if N != 3 {
                a += p[i+1] + if i == 0 { q[0] } else { p[i-1] };
                b += q[i+1] + if i == 0 { p[0] } else { q[i-1] };
            }
            data[at-(i+1)*self.step] = T::clipped((a >> bits) as u16);
            data[at+i*self.step] = T::clipped((b >> bits) as u16);
            left += q[N-i]-p[N];
            right += p[N-i]-q[N];
        }
    }

    #[inline]
    fn filter<T: Sample>(&self, data: &mut [T], at: usize) {
        let step = self.step;
        let mut p = [0i32;7];
        let mut q = [0i32;7];
        let read = |i: usize| (data[at-(i+1)*step].word() as i32,data[at+i*step].word() as i32);
        (p[0],q[0]) = read(0);
        (p[1],q[1]) = read(1);
        let near = (p[1]-p[0]).abs().max((q[1]-q[0]).abs());
        if near > self.limit || (p[0]-q[0]).abs()*2+(p[1]-q[1]).abs()/2 > self.boundary { return; }
        if self.span > 2 {
            (p[2],q[2]) = read(2);
            let mut diff = (p[2]-p[1]).abs().max((q[2]-q[1]).abs());
            let mut flat = near.max((p[2]-p[0]).abs()).max((q[2]-q[0]).abs());
            if self.span >= 4 {
                (p[3],q[3]) = read(3);
                diff = diff.max((p[3]-p[2]).abs()).max((q[3]-q[2]).abs());
                flat = flat.max((p[3]-p[0]).abs()).max((q[3]-q[0]).abs());
            }
            if diff > self.limit { return; }
            if flat <= self.scale {
                if self.span == 7 {
                    let mut outer = flat;
                    for i in 4..7 {
                        (p[i],q[i]) = read(i);
                        outer = outer.max((p[i]-p[0]).abs()).max((q[i]-q[0]).abs());
                    }
                    if outer <= self.scale {
                        if outer == 0 && p[0] == q[0] { return; }
                        return self.flat::<6,T>(data,at,&p,&q);
                    }
                }
                if flat == 0 && p[0] == q[0] { return; }
                if self.span == 3 { return self.flat::<2,T>(data,at,&p,&q); }
                return self.flat::<3,T>(data,at,&p,&q);
            }
        }
        let high = near > self.threshold;
        let clamp = |v: i32| v.clamp(-128*self.scale,128*self.scale-1);
        let clip = |v: i32| T::clipped(v.clamp(0,256*self.scale-1) as u16);
        let d = if high { clamp(p[1]-q[1]) } else { 0 };
        let delta = clamp(d+3*(q[0]-p[0]));
        // Both signed rounding rules give zero in this interval.
        if (-3..=3).contains(&delta) { return; }
        let f = clamp(delta+4) >> 3;
        data[at] = clip(q[0]-f);
        data[at-step] = clip(p[0]+(clamp(delta+3) >> 3));
        if !high {
            let half = (f+1) >> 1;
            data[at+step] = clip(q[1]-half);
            data[at-2*step] = clip(p[1]+half);
        }
    }
}

impl<T: Sample> Data<T> {
    pub(super) fn deblock(&mut self, h: &Header) {
        let param = &h.params;
        if param.level[..2] == [0,0] { return; }
        let scale = 1 << (h.format.depth-8);
        let sharp = param.sharpness;
        let limits: [_;64] = std::array::from_fn(|level| {
            let level = level as i32;
            let limit = if sharp == 0 { level } else {
                (level >> (1+(sharp > 4) as u32)).clamp(1,9-sharp as i32)
            };
            (limit*scale,(2*(level+2)+limit)*scale,(level >> 4)*scale)
        });
        for (p,plane) in self.planes.iter_mut().enumerate() {
            if p > 0 && param.level[p+1] == 0 { continue; }
            let (sx,sy) = (plane.sx,plane.sy);
            let info = |x: usize,y: usize| {
                let id = self.blocks[((y/4 << sy)|sy)*(self.stride/4)+((x/4 << sx)|sx)];
                &self.records[id as usize]
            };
            for pass in 0..2 {
                let i = if p == 0 { pass } else { p+1 };
                let (dx,dy) = (1-pass,pass);
                let lengths = if pass == 0 { &TX_WIDTH } else { &TX_HEIGHT };
                let step = dx+dy*plane.stride;
                let along = dy+dx*plane.stride;
                for y in (dy*4..(h.height as usize).div_ceil(1 << sy)).step_by(4) {
                    for x in (dx*4..(h.width as usize).div_ceil(1 << sx)).step_by(4) {
                        let pos = if pass == 0 { x } else { y };
                        let tx = lengths[plane.cell(x,y).tx as usize];
                        if pos & (tx-1) != 0 { continue; }
                        let v = info(x,y);
                        if v.skip && v.refs[0] != 0 {
                            let size = v.size as usize;
                            let block = if pass == 0 { 4*NUM_4X4_BLOCKS_WIDE[size] >> sx }
                                else { 4*NUM_4X4_BLOCKS_HIGH[size] >> sy };
                            if pos & (block.max(4)-1) != 0 { continue; }
                        }
                        let (u,t) = (x-dx*4,y-dy*4);
                        let mut level = strength(h,v,i);
                        if level == 0 { level = strength(h,info(u,t),i); }
                        if level == 0 { continue; }
                        let n = tx.min(lengths[plane.cell(u,t).tx as usize]);
                        let span = if n == 4 { 2 } else if p > 0 { 3 } else if n == 8 { 4 } else { 7 };
                        let (limit,boundary,threshold) = limits[level as usize];
                        let edge = Edge { span,step,scale,limit,boundary,threshold };
                        let at = y*plane.stride+x;
                        for k in 0..4 { edge.filter(&mut plane.data,at+k*along); }
                    }
                }
            }
        }
    }
}

#[test]
fn flat_step_and_high_variance() {
    let edge = Edge { span:4,step:1,scale:1,limit:12,boundary:56,threshold:2 };
    let mut row = [32u8,32,32,32,40,40,40,40];
    edge.filter(&mut row,4);
    assert_eq!(row,[32,33,34,35,37,38,39,40]);
    let mut row = [32u8,32,32,35,40,40,40,40];
    edge.filter(&mut row,4);
    assert_eq!(row,[32,32,32,36,39,40,40,40]);
}

#[test]
fn narrow_rounding_and_outer_flatness() {
    let edge = Edge { span:2,step:1,scale:4,limit:16,boundary:88,threshold:0 };
    for (first,left,right) in [(508,511,512),(509,512,512),(515,512,512),(516,512,511)] {
        let mut row = [first,512u16,512,512];
        edge.filter(&mut row,2);
        assert_eq!(row,[first,left,right,512]);
    }
    // The outer samples rule out the longest filter. The inner eight
    // samples still form a flat step, with weights in eighths.
    let edge = Edge { span:7, ..edge };
    let mut row = [160u16,128,128,128,128,128,128,160,160,160,160,160,160,160];
    edge.filter(&mut row,7);
    assert_eq!(row,[160,128,128,128,132,136,140,148,152,156,160,160,160,160]);
}

#[test]
fn sliding_sum_matches_the_flat_kernel() {
    for span in [3,4,7] {
        let n = span-1;
        let edge = Edge { span,step:1,scale:1,limit:12,boundary:56,threshold:2 };
        for mask in 0..1usize << (2*span) {
            let input: [u8;14] = std::array::from_fn(|i| {
                (if i < span { 32 } else { 40 }) + ((mask >> i)&1) as u8
            });
            let mut actual = input;
            edge.filter(&mut actual,span);
            for i in 1..2*span-1 {
                let bits = if span == 7 { 4 } else { 3 };
                let mut expected = 1 << (bits-1);
                for j in 0..=2*n {
                    let k = (i+j).saturating_sub(n).min(2*span-1);
                    let weight = 1+u32::from(j.abs_diff(n) <= usize::from(span != 4));
                    expected += weight*u32::from(input[k]);
                }
                assert_eq!(u32::from(actual[i]),expected >> bits);
            }
        }
    }
}
