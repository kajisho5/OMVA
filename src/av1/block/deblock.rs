//! In-loop deblocking, first vertical edges and then horizontal ones (§7.14).
use super::*;

fn strength(h: &Header, v: Info, i: usize) -> i32 {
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
    fn filter<T: Sample>(&self, data: &mut [T], at: usize) {
        let step = self.step;
        let mut p = [0i32;7];
        let mut q = [0i32;7];
        let mut flat = true;
        let mut outer = true;
        for i in 0..self.span {
            p[i] = data[at-(i+1)*step].word() as i32;
            q[i] = data[at+i*step].word() as i32;
            if i == 0 { continue; }
            let level = (p[i]-p[0]).abs().max((q[i]-q[0]).abs());
            if i < 4 {
                if (p[i]-p[i-1]).abs().max((q[i]-q[i-1]).abs()) > self.limit { return; }
                flat &= level <= self.scale;
            } else { outer &= level <= self.scale; }
        }
        if (p[0]-q[0]).abs()*2+(p[1]-q[1]).abs()/2 > self.boundary { return; }
        if self.span == 2 || !flat {
            let high = (p[1]-p[0]).abs().max((q[1]-q[0]).abs()) > self.threshold;
            let clamp = |v: i32| v.clamp(-128*self.scale,128*self.scale-1);
            let clip = |v: i32| T::clipped(v.clamp(0,256*self.scale-1) as u16);
            let d = if high { clamp(p[1]-q[1]) } else { 0 };
            let delta = clamp(d+3*(q[0]-p[0]));
            let f = clamp(delta+4) >> 3;
            data[at] = clip(q[0]-f);
            data[at-step] = clip(p[0]+(clamp(delta+3) >> 3));
            if !high {
                let half = (f+1) >> 1;
                data[at+step] = clip(q[1]-half);
                data[at-2*step] = clip(p[1]+half);
            }
        } else {
            let n = if self.span == 7 && !outer { 3 } else { self.span as i32-1 };
            let bits = if n == 6 { 4 } else { 3 };
            // Each successive window loses one value and gains one. The
            // centre contribution is doubled over one or three samples.
            let sample = |k: i32| {
                let k = k.clamp(-n-1,n);
                if k < 0 { p[(-k-1) as usize] } else { q[k as usize] }
            };
            let mut sum = (1 << (bits-1)) + (-2*n..=0).map(sample).sum::<i32>();
            for i in -n..n {
                let mut v = sum + sample(i);
                if n != 3 { v += sample(i-1) + sample(i+1); }
                data[at.wrapping_add_signed(i as isize*step as isize)] = T::clipped((v >> bits) as u16);
                sum += sample(i+n+1) - sample(i-n);
            }
        }
    }
}

impl<T: Sample> Data<T> {
    pub(super) fn deblock(&mut self, h: &Header) {
        let param = &h.params;
        if param.level[..2] == [0,0] { return; }
        let scale = 1 << (h.format.depth-8);
        for (p,plane) in self.planes.iter_mut().enumerate() {
            if p > 0 && param.level[p+1] == 0 { continue; }
            let (sx,sy) = (plane.sx,plane.sy);
            let info = |x: usize,y: usize| self.blocks[((y/4 << sy)|sy)*(self.stride/4)+((x/4 << sx)|sx)];
            for pass in 0..2 {
                let i = if p == 0 { pass } else { p+1 };
                let (dx,dy) = (1-pass,pass);
                let lengths = if pass == 0 { &TX_WIDTH } else { &TX_HEIGHT };
                for y in (dy*4..(h.height as usize).div_ceil(1 << sy)).step_by(4) {
                    for x in (dx*4..(h.width as usize).div_ceil(1 << sx)).step_by(4) {
                        let pos = x*dx+y*dy;
                        let tx = lengths[plane.cell(x,y).tx as usize];
                        if pos%tx != 0 { continue; }
                        let v = info(x,y);
                        let size = v.size as usize;
                        let block = if pass == 0 { 4*NUM_4X4_BLOCKS_WIDE[size] >> sx }
                            else { 4*NUM_4X4_BLOCKS_HIGH[size] >> sy };
                        if v.skip && v.refs[0] != 0 && pos%block.max(4) != 0 { continue; }
                        let (u,t) = (x-dx*4,y-dy*4);
                        let mut level = strength(h,v,i);
                        if level == 0 { level = strength(h,info(u,t),i); }
                        if level == 0 { continue; }
                        let n = tx.min(lengths[plane.cell(u,t).tx as usize]);
                        let span = if n == 4 { 2 } else if p > 0 { 3 } else if n == 8 { 4 } else { 7 };
                        let sharp = param.sharpness;
                        let limit = if sharp == 0 { level } else {
                            (level >> (1+(sharp > 4) as u32)).clamp(1,9-sharp as i32)
                        };
                        let edge = Edge { span,step:dx+dy*plane.stride,scale,limit:limit*scale,
                            boundary:(2*(level+2)+limit)*scale,threshold:(level >> 4)*scale };
                        for k in 0..4 {
                            edge.filter(&mut plane.data,(y+k*dx)*plane.stride+x+k*dy);
                        }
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
