//! Intra prediction (§7.11.2) and chroma from luma (§7.11.5).

use super::*;

struct Edge {
    // Index zero is the corner. After upsampling the first sample
    // following it lies halfway between the corner and sample zero.
    samples: [i32;129],
    up: bool,
    end: usize,
}

fn strength(size: usize, d: i32, smooth: bool) -> usize {
    let thresholds = match (smooth,size) {
        (false,0..=8) => [56,256,256],
        (false,9..=16) => [40,256,256],
        (false,17..=24) => [8,16,32],
        (false,25..=32) => [0,4,32],
        (true,0..=8) => [40,64,256],
        (true,9..=16) => [20,48,256],
        (true,17..=24) => [4,4,4],
        _ => [0;3],
    };
    thresholds.into_iter().filter(|&t| d >= t).count()
}

impl Edge {
    fn filter(&mut self, count: usize, level: usize) {
        if level == 0 { return; }
        let kernel = [[0,4,8,4,0],[0,5,6,5,0],[2,4,4,4,2]][level-1];
        let copy = self.samples;
        for i in 1..=count {
            let mut sum = 8;
            for (j,k) in kernel.iter().enumerate() {
                sum += k*copy[(i+j).saturating_sub(2).min(count)];
            }
            self.samples[i] = sum >> 4;
        }
    }

    fn upsample(&mut self, n: usize, max: i32) {
        let v = self.samples;
        for i in 0..n {
            let sum = 9*(v[i]+v[i+1])-v[i.saturating_sub(1)]-v[(i+2).min(n)];
            self.samples[2*i+1] = ((sum+8) >> 4).clamp(0,max);
            self.samples[2*i+2] = v[i+1];
        }
        self.end = 2*n;
        self.up = true;
    }

    fn project(&self, position: i32) -> i32 {
        let z = (position+64).max(0) << self.up as u32;
        let i = (z >> 6) as usize;
        if i >= self.end { return self.samples[self.end]; }
        let shift = (z >> 1) & 31;
        (self.samples[i]*(32-shift)+self.samples[i+1]*shift+16) >> 5
    }
}

fn weights(size: usize) -> &'static [i32] {
    match size {
        4 => &SM_WEIGHTS_TX_4X4, 8 => &SM_WEIGHTS_TX_8X8,
        16 => &SM_WEIGHTS_TX_16X16, 32 => &SM_WEIGHTS_TX_32X32,
        _ => &SM_WEIGHTS_TX_64X64,
    }
}

fn basic(mode: usize, top: &[i32], left: &[i32], w: usize, h: usize, out: &mut [i32]) {
    let (wx,wy) = (weights(w),weights(h));
    for y in 0..h {
        for x in 0..w {
            let (a,l,c) = (top[x+1],left[y+1],top[0]);
            let v = wy[y]*a+(256-wy[y])*left[h];
            let u = wx[x]*l+(256-wx[x])*top[w];
            out[y*w+x] = match mode {
                9 => (u+v+256) >> 9,
                10 => (v+128) >> 8,
                11 => (u+128) >> 8,
                _ => {
                    let p = a+l-c;
                    let (dl,da,dc) = ((p-l).abs(),(p-a).abs(),(p-c).abs());
                    if dl <= da && dl <= dc { l } else if da <= dc { a } else { c }
                }
            };
        }
    }
}

fn recursive(filter: usize, top: &[i32], left: &[i32], w: usize, h: usize, out: &mut [i32], max: i32) {
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(4) {
            let mut edge = [0;7];
            for i in 0..5 {
                edge[i] = if y == 0 { top[x+i] } else if x+i == 0 { left[y] } else { out[(y-1)*w+x+i-1] };
            }
            for i in 0..2 { edge[5+i] = if x == 0 { left[y+i+1] } else { out[(y+i)*w+x-1] }; }
            for (i,taps) in INTRA_FILTER_TAPS[filter].iter().enumerate() {
                let v: i32 = taps.iter().zip(edge).map(|(a,b)| a*b).sum();
                out[(y+i/4)*w+x+i%4] = ((v+8) >> 4).clamp(0,max);
            }
        }
    }
}

fn direction(angle: i32, top: &Edge, left: &Edge, w: usize, h: usize, out: &mut [i32]) {
    let d = |a: i32| DR_INTRA_DERIVATIVE[a as usize];
    for y in 0..h {
        for x in 0..w {
            let (i,j) = (y as i32,x as i32);
            out[y*w+x] = match angle {
                90 => top.samples[x+1],
                180 => left.samples[y+1],
                ..=89 => top.project(64*j+(i+1)*d(angle)),
                181.. => left.project(64*i+(j+1)*d(270-angle)),
                _ => {
                    let a = 64*j-(i+1)*d(180-angle);
                    if a >= -64 { top.project(a) } else { left.project(64*i-(j+1)*d(angle-90)) }
                }
            };
        }
    }
}

impl<T: Sample> Tile<'_, T> {
    fn smooth(&self, b: &Block, plane: &Plane<T>, p: usize) -> bool {
        let x = b.x & !(plane.sx*4);
        let y = b.y & !(plane.sy*4);
        let test = |v: Info| !v.inter && (9..=11).contains(&v.mode[p]);
        (y > self.top && test(self.frame.info(x+plane.sx*4,y-1))) ||
            (x > self.left && test(self.frame.info(x-1,y+plane.sy*4)))
    }

    fn cfl(&self, plane: &Plane<T>, x: usize, y: usize, w: usize, h: usize, alpha: i32, out: &mut [i32]) {
        let (sx,sy) = (plane.sx,plane.sy);
        let luma = &self.frame.planes[0];
        let (right,bottom) = self.max_luma;
        let mut sum = 0;
        let dc = out[0];
        for i in 0..h {
            for j in 0..w {
                let u = ((x+j) << sx).min(right-(1 << sx));
                let v = ((y+i) << sy).min(bottom-(1 << sy));
                let mut l = 0;
                for dy in 0..=sy {
                    for dx in 0..=sx { l += luma.data[luma.index(u+dx,v+dy)].word() as i32; }
                }
                l <<= 3-sx-sy;
                sum += l;
                out[i*w+j] = l;
            }
        }
        let mean = (sum+(w*h/2) as i32)/(w*h) as i32;
        for v in out {
            let d = alpha*(*v-mean);
            *v = dc+d.signum()*((d.abs()+32) >> 6);
        }
    }

    pub(super) fn predict(&mut self, b: &Block, p: usize, x: usize, y: usize, tx: usize) -> R<()> {
        let plane = &self.frame.planes[p];
        let (sx,sy) = (plane.sx,plane.sy);
        let (w,h) = (TX_WIDTH[tx],TX_HEIGHT[tx]);
        let (have_a,have_l) = (y > self.top >> sy,x > self.left >> sx);
        let right = self.right >> sx;
        let bottom = self.bottom >> sy;
        let next_a = have_a && x+w < right && plane.cell(x+w,y-1).ready;
        let next_l = have_l && y+h < bottom && ((y+h) << sy)%self.s.sb as usize != 0 && plane.cell(x-1,y+h).ready;
        let sample = |x,y| plane.data[plane.index(x,y)].word() as i32;
        let mid = 1 << (self.s.format.depth-1);
        let max = 2*mid-1;
        let corner = if have_a || have_l { sample(x-have_l as usize,y-have_a as usize) } else { mid };
        let mut a = Edge { samples:[if have_l { corner } else { mid-1 };129], up:false,end:w+h };
        let mut l = Edge { samples:[if have_a { corner } else { mid+1 };129], up:false,end:w+h };
        a.samples[0] = corner;
        l.samples[0] = corner;
        if have_a {
            let end = (x+w*(1+next_a as usize)).min(right)-1;
            for i in 0..w+h { a.samples[i+1] = sample((x+i).min(end),y-1); }
        }
        if have_l {
            let end = (y+h*(1+next_l as usize)).min(bottom)-1;
            for i in 0..w+h { l.samples[i+1] = sample(x-1,(y+i).min(end)); }
        }
        let pt = (p != 0) as usize;
        let mode = b.mode[pt];
        let mut out = vec![0;w*h];
        if !b.colors[p].is_empty() {
            let (bw,_) = b.dimensions(plane);
            let start = (y-(b.y >> (2+sy))*4)*bw + (x-(b.x >> (2+sx))*4);
            for i in 0..h {
                for j in 0..w { out[i*w+j] = b.colors[p][b.maps[pt][start+i*bw+j]] as i32; }
            }
        } else if let Some(f) = b.filter.filter(|_| p == 0) {
            recursive(f,&a.samples,&l.samples,w,h,&mut out,max);
        } else if (1..=8).contains(&mode) {
            let angle = MODE_TO_ANGLE[mode]+3*b.angle[pt];
            if self.s.edge_filter && angle != 90 && angle != 180 {
                if (91..180).contains(&angle) && w+h >= 24 {
                    let c = (5*l.samples[1]+6*corner+5*a.samples[1]+8) >> 4;
                    l.samples[0] = c;
                    a.samples[0] = c;
                }
                let smooth = self.smooth(b,plane,pt);
                let edge = |e: &mut Edge,delta: i32,len: usize,extra: usize,room: usize,have| {
                    let d = delta.abs();
                    if have { e.filter(len.min(room)+extra,strength(w+h,d,smooth)); }
                    if d > 0 && d < 40 && w+h <= if smooth { 8 } else { 16 } {
                        e.upsample(len+extra,max);
                    }
                };
                edge(&mut a,angle-90,w,if angle < 90 { h } else { 0 },plane.w-x,have_a);
                edge(&mut l,angle-180,h,if angle > 180 { w } else { 0 },plane.h-y,have_l);
            }
            direction(angle,&a,&l,w,h,&mut out);
        } else if mode == 0 || mode == 13 {
            let n = (w*have_a as usize+h*have_l as usize) as i32;
            let sum = a.samples[1..=w].iter().sum::<i32>()*have_a as i32 +
                l.samples[1..=h].iter().sum::<i32>()*have_l as i32;
            out.fill(if n == 0 { mid } else { (sum+n/2)/n });
            if mode == 13 { self.cfl(plane,x,y,w,h,b.alpha[p-1],&mut out); }
        } else {
            basic(mode,&a.samples,&l.samples,w,h,&mut out);
        }
        let plane = &mut self.frame.planes[p];
        for (i,row) in out.chunks_exact(w).enumerate() {
            let start = plane.index(x,y+i);
            for (d,v) in plane.data[start..start+w].iter_mut().zip(row) { *d = T::clipped((*v).clamp(0,max) as u16); }
        }
        if p == 0 { self.max_luma = (x+w,y+h); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_projections() {
        let mut top = Edge { samples:[0;129], up:false, end:8 };
        let mut left = Edge { samples:[0;129], up:false, end:8 };
        for i in 0..=8 { top.samples[i] = 50+i as i32; left.samples[i] = 50-i as i32; }
        let mut out = [0;16];
        for angle in [45,90,135,180,225] {
            direction(angle,&top,&left,4,4,&mut out);
            for i in 0..4 {
                for j in 0..4 {
                    let (x,y) = (j as i32+1,i as i32+1);
                    let delta = match angle { 45 => x+y,90 => x,135 => x-y,180 => -y,_ => -x-y };
                    assert_eq!(out[i*4+j],50+delta);
                }
            }
        }
        basic(12,&top.samples,&left.samples,4,4,&mut out);
        assert_eq!(out[0],50);
        assert_eq!(out[3],54);
        assert_eq!(out[12],46);
    }

    #[test]
    fn flat_prediction() {
        let a = [113;129];
        let mut out = [0;64];
        for mode in 9..=12 {
            basic(mode,&a,&a,8,8,&mut out);
            assert_eq!(out,[113;64]);
        }
        for f in 0..5 {
            recursive(f,&a,&a,8,8,&mut out,255);
            assert_eq!(out,[113;64]);
        }
    }
}
