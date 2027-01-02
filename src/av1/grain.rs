//! Film grain synthesis on display pictures only (§7.18.3).
use super::*;
use params::Grain;
use tables::GAUSSIAN_SEQUENCE;

fn random(state: &mut u32, bits: u32) -> usize {
    let r = *state;
    let feedback = (r^(r >> 1)^(r >> 3)^(r >> 12))&1;
    *state = (r >> 1)|(feedback << 15);
    (*state >> (16-bits)) as usize
}

fn round(x: i32, bits: u32) -> i32 { (x+((1 << bits) >> 1)) >> bits }

fn curve(points: &[(i32,i32)], shift: u32) -> Vec<i32> {
    let mut values = [0;256];
    if let Some(&(x,v)) = points.first() { values[..x as usize].fill(v); }
    if let Some(&(x,v)) = points.last() { values[x as usize..].fill(v); }
    for pair in points.windows(2) {
        let (x,y) = pair[0];
        let length = pair[1].0-x;
        let delta = (pair[1].1-y)*((65536+length/2)/length);
        for i in 0..length { values[(x+i) as usize] = y+round(i*delta,16); }
    }
    (0..256 << shift).map(|i: i32| {
        let x = (i >> shift) as usize;
        let rem = i&((1 << shift)-1);
        values[x]+round((values[(x+1).min(255)]-values[x])*rem,shift)
    }).collect()
}

fn blend(old: i32, new: i32, sub: u32, pos: usize, center: i32) -> i32 {
    let (a,b) = if sub == 1 { (23,22) } else if pos == 0 { (27,17) } else { (17,27) };
    round(a*old+b*new,5).clamp(-center,center-1)
}

impl Grain {
    fn noise(&self, p: usize, depth: u32, (sx,sy): (u32,u32), luma: &[i32]) -> Vec<i32> {
        let w = if sx == 0 { 82 } else { 44 };
        let h = if sy == 0 { 73 } else { 38 };
        let mut state = self.seed^[0,0xb524,0x49d8][p];
        let mut noise: Vec<_> = (0..w*h).map(|_| {
            round(GAUSSIAN_SEQUENCE[random(&mut state,11)] as i32,12-depth+self.scale)
        }).collect();
        let center = 1 << (depth-1);
        let lag = self.lag as usize;
        for y in 3..h {
            for x in 3..w-3 {
                let mut sum = 0;
                let mut pos = 0;
                for v in y-lag..=y {
                    let end = if v == y { x } else { x+lag+1 };
                    for u in x-lag..end {
                        sum += noise[v*w+u]*self.ar[p][pos];
                        pos += 1;
                    }
                }
                if p > 0 && !luma.is_empty() {
                    let u = ((x-3) << sx)+3;
                    let v = ((y-3) << sy)+3;
                    let mut avg = 0;
                    for j in 0..=sy as usize {
                        for i in 0..=sx as usize { avg += luma[(v+j)*82+u+i]; }
                    }
                    sum += round(avg,sx+sy)*self.ar[p][pos];
                }
                noise[y*w+x] = (noise[y*w+x]+round(sum,self.shift)).clamp(-center,center-1);
            }
        }
        noise
    }

    pub(super) fn apply<T: Sample>(&self, frame: &mut Frame<T>) {
        let shift = frame.depth-8;
        let center = 128 << shift;
        let max = 2*center-1;
        let luma = if self.points[0].is_empty() { Vec::new() } else { self.noise(0,frame.depth,(0,0),&[]) };
        // Chroma is scaled against original luma, so process luma last.
        for p in (0..frame.planes.len()).rev() {
            let pts = &self.points[if self.from_y { 0 } else { p }];
            if pts.is_empty() { continue; }
            let sub = if p == 0 { (0,0) } else { frame.subsampling };
            let (sx,sy) = sub;
            let chroma;
            let noise = if p == 0 { &luma } else {
                chroma = self.noise(p,frame.depth,sub,&luma);
                &chroma
            };
            let lut = curve(pts,shift);
            let stride = if sx == 0 { 82 } else { 44 };
            let width = frame.width.div_ceil(1 << sx) as usize;
            let height = frame.height.div_ceil(1 << sy) as usize;
            let min = if self.clip { 16 << shift } else { 0 };
            let limit = if !self.clip { max } else if p == 0 || frame.color.matrix_coefficients == Some(0) {
                235 << shift
            } else { 240 << shift };
            let mut stripe = vec![0;width*(34 >> sy)];
            let mut tail = vec![0;width*(2 >> sy)];
            for (n,y) in (0..height).step_by(32 >> sy).enumerate() {
                let mut state = self.seed^(((n as u32*37+178)&255) << 8)^((n as u32*173+105)&255);
                for x in (0..width).step_by(32 >> sx) {
                    let r = random(&mut state,8);
                    let u = if sx == 0 { 9+2*(r >> 4) } else { 6+(r >> 4) };
                    let v = if sy == 0 { 9+2*(r&15) } else { 6+(r&15) };
                    for j in 0..34 >> sy {
                        for i in 0..(width-x).min(34 >> sx) {
                            let g = noise[(v+j)*stride+u+i];
                            let dst = &mut stripe[j*width+x+i];
                            *dst = if self.overlap && x > 0 && i < 2 >> sx { blend(*dst,g,sx,i,center) } else { g };
                        }
                    }
                }
                for j in 0..(height-y).min(32 >> sy) {
                    for x in 0..width {
                        let k = j*width+x;
                        let g = if self.overlap && y > 0 && j < 2 >> sy {
                            blend(tail[k],stripe[k],sy,j,center)
                        } else { stripe[k] };
                        let idx = (y+j)*width+x;
                        let orig = frame.planes[p][idx].word() as i32;
                        let merged = if p == 0 { orig } else {
                            let w = frame.width as usize;
                            let a = ((y+j) << sy)*w+(x << sx);
                            let b = if sx == 1 && (x << sx)+1 < w { a+1 } else { a };
                            let avg = (frame.planes[0][a].word() as i32+frame.planes[0][b].word() as i32+1)/2;
                            let [m,l,o] = self.mult[p-1];
                            if self.from_y { avg } else { (((avg*l+orig*m) >> 6)+(o << shift)).clamp(0,max) }
                        };
                        let delta = round(lut[merged as usize]*g,self.scaling);
                        frame.planes[p][idx] = T::clipped((orig+delta).clamp(min,limit) as u16);
                    }
                }
                tail.copy_from_slice(&stripe[width*(32 >> sy)..]);
            }
        }
    }
}

#[test]
fn grain_scaling_and_overlap() {
    let v = curve(&[(8,50),(16,10)],2);
    assert_eq!([v[0],v[32],v[34],v[48],v[64],v[1023]],[50,50,48,30,10,10]);
    assert_eq!(blend(-128,-128,0,1,128),-128);
    assert_eq!(blend(32,0,0,0,128),27);
    assert_eq!(blend(32,0,1,0,128),23);
}
