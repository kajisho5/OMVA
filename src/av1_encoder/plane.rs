use super::{coeff::{Context, Models}, Writer};

// Reverse the lifting steps in the inverse Walsh-Hadamard transform.
// At qindex 0 dequantization by 4 cancels the first right shift.
fn lift([mut a, mut b, mut c, mut d]: [i32;4]) -> [i32;4] {
    a += b;
    d -= c;
    let e = (a - d) >> 1;
    b = e - b;
    c = e - c;
    [a-c,c,d+b,b]
}

fn transform(mut v: [i32;16]) -> [i32;16] {
    for x in 0..4 {
        [v[x], v[x+4], v[x+8], v[x+12]] = lift([v[x], v[x+4], v[x+8], v[x+12]]);
    }
    for row in v.chunks_exact_mut(4) {
        row.copy_from_slice(&lift([row[0],row[1],row[2],row[3]]));
    }
    v
}

pub(super) struct Plane {
    stride: usize,
    samples: Vec<i32>,
    top: Vec<Context>,
    left: Vec<Context>,
    scale: [usize;2],
    mid: i32,
}

impl Plane {
    pub fn new(src: &[u8], w: usize, h: usize, scale: [usize;2], mid: i32) -> Self {
        let stride = w.next_multiple_of(4*scale[0]);
        let height = h.next_multiple_of(4*scale[1]);
        let mut samples = Vec::with_capacity(stride*height);
        for y in 0..height {
            let i = y.min(h-1)*w;
            if mid == 128 {
                samples.extend(src[i..i+w].iter().map(|&v| i32::from(v)));
            } else {
                samples.extend(src[i*2..(i+w)*2].chunks_exact(2)
                    .map(|b| i32::from(u16::from_le_bytes([b[0],b[1]]))));
            }
            samples.resize((y+1)*stride, samples[y*stride+w-1]);
        }
        Self {
            stride, samples, scale, mid,
            top: vec![Context::default(); stride/4],
            left: vec![Context::default(); height/4],
        }
    }

    fn residual(&self, x: usize, y: usize) -> [i32;16] {
        let s = self.stride;
        let i = (y*s+x)*4;
        let v = &self.samples;
        let mut sum = 0;
        if x != 0 { for k in 0..4 { sum += v[i+k*s-1]; } }
        if y != 0 { sum += v[i-s..i-s+4].iter().sum::<i32>(); }
        let dc = match (x,y) {
            (0,0) => self.mid,
            (0,_) | (_,0) => (sum+2) >> 2,
            _ => (sum+4) >> 3,
        };
        // A flat block maps to a single DC coefficient.
        if (0..4).all(|r| v[i+r*s..i+r*s+4] == [v[i];4]) {
            let mut q = [0;16];
            q[0] = (v[i]-dc)*4;
            return q;
        }
        transform(std::array::from_fn(|k| v[i+s*(k/4)+k%4]-dc))
    }

    pub fn block(&mut self, out: &mut Writer, models: &mut Models, p: usize, x: usize, y: usize, n: usize) {
        let [sx,sy] = self.scale;
        for r in y*sy..((y+n)*sy).min(self.left.len()) {
            for c in x*sx..((x+n)*sx).min(self.top.len()) {
                let q = self.residual(c,r);
                let ctx = models.write(out, &q, p, n*sx*sy == 1, [self.top[c],self.left[r]]);
                self.top[c] = ctx;
                self.left[r] = ctx;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_has_only_dc() {
        for n in [-4095,-1,0,1,4095] {
            let mut q = [0;16];
            q[0] = 4*n;
            assert_eq!(transform([n;16]), q);
        }
    }
}
