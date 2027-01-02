//! Restoration on borrowed native component grids. Thresholds use sample units.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }

#[derive(Clone,Copy)]
pub enum Layout { Rgb,Yuv444,Yuv422,Yuv420 }

#[derive(Clone,Copy)]
pub struct Plane<'a> { w:usize,h:usize,max:u16,p:&'a [u16] }

pub fn planes(layout:Layout,w:usize,h:usize,bits:u8,p:[&[u16];3]) -> R<[Plane<'_>;3]> {
    let (sx,sy) = match layout {
        Layout::Yuv420 => (2,2),Layout::Yuv422 => (2,1),_ => (1,1),
    };
    let (a,b) = (w.div_ceil(sx),h.div_ceil(sy));
    Ok([Plane::new(w,h,bits,p[0])?,Plane::new(a,b,bits,p[1])?,Plane::new(a,b,bits,p[2])?])
}

pub enum Temporal { Mean,Median }
pub enum Smooth {
    Bilateral { spatial:f64,range:f64 },
    Deband(u16),
    Deblock { size:usize,limit:u16 },
}

impl<'a> Plane<'a> {
    pub fn new(w:usize,h:usize,bits:u8,p:&'a [u16]) -> R<Self> {
        if !(8..=16).contains(&bits) || p.len()>32*1024*1024 {
            return Err(unsupported("unsupported_format","restoration requires 8–16 bits and at most 32 Mi samples"));
        }
        if p.is_empty() || w.checked_mul(h)!=Some(p.len()) || p.iter().any(|&v| v as u32>=1<<bits) {
            return Err(bad("invalid restoration dimensions or depth"));
        }
        Ok(Self { w,h,max:((1u32<<bits)-1) as u16,p })
    }

    fn check(self,other:Self) -> R<()> {
        if (self.w,self.h,self.max)!=(other.w,other.h,other.max) {
            return Err(bad("restoration grids differ"));
        }
        Ok(())
    }

    fn round(self,x:f64) -> u16 { x.round().clamp(0.,self.max as f64) as u16 }

    fn window(self,i:usize,mut f:impl FnMut(usize,f64)) {
        let (x,y) = (i%self.w,i/self.w);
        for j in y.saturating_sub(1)..=(y+1).min(self.h-1) {
            for k in x.saturating_sub(1)..=(x+1).min(self.w-1) {
                f(j*self.w+k,(x.abs_diff(k)+y.abs_diff(j)) as f64);
            }
        }
    }

    pub fn smooth(self,op:Smooth) -> R<Vec<u16>> {
        match op {
            Smooth::Bilateral{spatial,range} if !(1e-3..=1e6).contains(&spatial) ||
                !(1e-3..=1e6).contains(&range) => return Err(bad("invalid bilateral sigma")),
            Smooth::Deblock{size,..} if size<2 => return Err(bad("deblocking grid too small")),
            _ => {}
        }
        let mut out = Vec::with_capacity(self.p.len());
        for (i,&v) in self.p.iter().enumerate() {
            let (mut sum,mut weights) = (0.,0.);
            self.window(i,|j,d2| {
                let delta = self.p[j].abs_diff(v);
                let w = match op {
                    Smooth::Bilateral{spatial,range} => {
                        let d = delta as f64/range;
                        math::exp2(-0.5*std::f64::consts::LOG2_E*(d2/(spatial*spatial)+d*d))
                    }
                    Smooth::Deband(limit) => if delta<=limit { 1. } else { 0. },
                    Smooth::Deblock{size,limit} => {
                        let across = i%self.w/size!=j%self.w/size || i/self.w/size!=j/self.w/size;
                        if i==j { 3. } else if across && d2==1. && delta<=limit { 1. } else { 0. }
                    }
                };
                sum += w*self.p[j] as f64;
                weights += w;
            });
            out.push(self.round(sum/weights));
        }
        Ok(out)
    }

    /// Average the local linear predictions for every window containing i.
    pub fn guided(self,guide:Self,epsilon:f64) -> R<Vec<u16>> {
        self.check(guide)?;
        if !(1e-8..=1e12).contains(&epsilon) { return Err(bad("invalid guided filter epsilon")); }
        // Each clipped 3x3 window has 1, 2, 3, 4, 6 or 9 samples.
        // Scale predictions by their common denominator to keep exact
        // half-code ties when a constant guide reduces the fit to a mean.
        let fit = |k| {
            let (mut n,mut x,mut y,mut xx,mut xy) = (0.,0.,0.,0.,0.);
            self.window(k,|j,_| {
                let (a,b) = (guide.p[j] as f64,self.p[j] as f64);
                n += 1.; x += a; y += b; xx += a*a; xy += a*b;
            });
            // Both integer products are exact for nine 16-bit samples.
            let slope = (n*xy-x*y)/(n*xx-x*x+n*n*epsilon);
            (slope,x,y,36./n)
        };
        // Cache three rows of fits. Bound scratch space even for a
        // single very wide plane by overlapping strips by one column.
        const STRIP:usize = 512;
        let mut rows = vec![(0.,0.,0.,0.);3*(STRIP+2)];
        let mut out = vec![0;self.p.len()];
        for start in (0..self.w).step_by(STRIP) {
            let left = start.saturating_sub(1);
            let end = (start+STRIP).min(self.w);
            let slot = |x:usize,y:usize| (y%3)*(STRIP+2)+x-left;
            let mut next = 0;
            for row in 0..self.h {
                while next <= (row+1).min(self.h-1) {
                    for x in left..(end+1).min(self.w) {
                        rows[slot(x,next)] = fit(next*self.w+x);
                    }
                    next += 1;
                }
                for x in start..end {
                    let i = row*self.w+x;
                    let mut sum = 0.;
                    let mut count = 0.;
                    for j in row.saturating_sub(1)..=(row+1).min(self.h-1) {
                        for col in x.saturating_sub(1)..=(x+1).min(self.w-1) {
                            let (slope,sx,sy,scale) = rows[slot(col,j)];
                            sum += sy*scale+slope*(36.*f64::from(guide.p[i])-sx*scale);
                            count += 36.;
                        }
                    }
                    out[i] = self.round(sum/count);
                }
            }
        }
        Ok(out)
    }

    pub fn deflicker(self,reference:Self) -> R<Vec<u16>> {
        self.check(reference)?;
        let offset = reference.p.iter().zip(self.p).map(|(&a,&b)| a as f64-b as f64).sum::<f64>()
            /self.p.len() as f64;
        Ok(self.p.iter().map(|&v| self.round(v as f64+offset)).collect())
    }

    /// Choose the other field by minimum vertical second difference.
    pub fn match_field(self,candidates:&[Self],keep_even:bool) -> R<(usize,Vec<u16>)> {
        if self.h<3 || candidates.is_empty() || candidates.len()>32 {
            return Err(bad("field matching needs three rows and 1 to 32 candidates"));
        }
        let mut best = (0,u64::MAX);
        let replace = |i:usize| (i/self.w).is_multiple_of(2)!=keep_even;
        for (n,&p) in candidates.iter().enumerate() {
            self.check(p)?;
            let mut cost = 0u64;
            for i in self.w..self.p.len()-self.w {
                if replace(i) {
                    cost += (2*p.p[i] as i64-self.p[i-self.w] as i64-self.p[i+self.w] as i64).unsigned_abs();
                }
            }
            if cost<best.1 { best = (n,cost); }
        }
        if self.h==3 && !keep_even { return Err(bad("no interior field row to compare")); }
        let out = self.p.iter().enumerate().map(|(i,&v)| if replace(i) { candidates[best.0].p[i] } else { v }).collect();
        Ok((best.0,out))
    }

    /// Integer translation minimizing absolute error on a common interior.
    pub fn stabilize(self,reference:Self,radius:usize) -> R<((i32,i32),Vec<u16>)> {
        self.check(reference)?;
        if radius>16 || 2*radius>=self.w.min(self.h) {
            return Err(bad("stabilization radius exceeds 16 or leaves no interior"));
        }
        let r = radius as i32;
        let mut best = (u64::MAX,i32::MAX,0,0);
        for dy in -r..=r {
            for dx in -r..=r {
                let mut cost = 0u64;
                for y in radius..self.h-radius {
                    for x in radius..self.w-radius {
                        let j = (y as i32+dy) as usize*self.w+(x as i32+dx) as usize;
                        cost += self.p[j].abs_diff(reference.p[y*self.w+x]) as u64;
                    }
                }
                best = best.min((cost,dx.abs()+dy.abs(),dx,dy));
            }
        }
        let (_,_,dx,dy) = best;
        let edge = |v:usize,d:i32,n:usize| (v as i32+d).clamp(0,n as i32-1) as usize;
        let out = (0..self.p.len()).map(|i| {
            self.p[edge(i/self.w,dy,self.h)*self.w+edge(i%self.w,dx,self.w)]
        }).collect();
        Ok(((dx,dy),out))
    }
}

pub fn temporal(frames:&[Plane<'_>],mode:Temporal) -> R<Vec<u16>> {
    if frames.is_empty() || frames.len()>63 { return Err(bad("temporal window needs 1 to 63 planes")); }
    let first = frames[0];
    for &p in frames { first.check(p)?; }
    let mut scratch = [0u32;63];
    let n = frames.len();
    let row = &mut scratch[..n];
    let mut out = Vec::with_capacity(first.p.len());
    for i in 0..first.p.len() {
        for (v,p) in row.iter_mut().zip(frames) { *v = p.p[i] as u32; }
        let value = match mode {
            Temporal::Mean => (row.iter().sum::<u32>()+n as u32/2)/n as u32,
            Temporal::Median => {
                row.sort_unstable();
                (row[n/2]+row[(n-1)/2]).div_ceil(2)
            }
        };
        out.push(value as u16);
    }
    Ok(out)
}

pub enum Transform { Haar,Dct }

fn transform(block:[f64;16],basis:&[[f64;4];4],inverse:bool) -> [f64;16] {
    let mut a = block;
    for _ in 0..2 {
        let mut b = [0.;16];
        for i in 0..4 {
            for j in 0..4 {
                for k in 0..4 {
                    b[j*4+i] += a[i*4+k]*if inverse { basis[k][j] } else { basis[j][k] };
                }
            }
        }
        a = b;
    }
    a
}

impl Plane<'_> {
    /// Hard threshold AC coefficients. Replicate the edge of partial tiles.
    pub fn denoise(self,kind:Transform,threshold:u16) -> Vec<u16> {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let basis = match kind {
            Transform::Haar => [[0.5;4],[0.5,0.5,-0.5,-0.5],[s,-s,0.,0.],[0.,0.,s,-s]],
            Transform::Dct => std::array::from_fn(|k| std::array::from_fn(|i| {
                if k==0 { 0.5 } else { s*math::cos_pi((i as f64+0.5)*k as f64/4.) }
            })),
        };
        let mut out = self.p.to_vec();
        for y in (0..self.h).step_by(4) {
            for x in (0..self.w).step_by(4) {
                let tile = std::array::from_fn(|i| {
                    self.p[(y+i/4).min(self.h-1)*self.w+(x+i%4).min(self.w-1)] as f64
                });
                let mut freq = transform(tile,&basis,false);
                for v in &mut freq[1..] { if v.abs()<threshold as f64 { *v = 0.; } }
                for (i,v) in transform(freq,&basis,true).into_iter().enumerate() {
                    if x+i%4<self.w && y+i/4<self.h {
                        out[(y+i/4)*self.w+x+i%4] = self.round(v);
                    }
                }
            }
        }
        out
    }

    /// Two-stage BM3D with pairs of overlapping 2x2 blocks, radius two,
    /// orthonormal Haar axes and equal spatial window weights.
    pub fn bm3d(self,sigma:f64) -> R<Vec<u16>> {
        if self.w<2 || self.h<2 || self.p.len()>4*1024*1024 {
            return Err(unsupported("unsupported_format","paired BM3D requires at least 2x2 and at most 4 Mi samples"));
        }
        if !(0.001..=65535.).contains(&sigma) { return Err(bad("invalid BM3D noise sigma")); }
        let offsets = [0,1,self.w,self.w+1];
        let mut guide:Vec<_> = self.p.iter().map(|&v| v as f64).collect();
        for refine in [false,true] {
            let mut sum = vec![0.;self.p.len()];
            let mut weight = vec![0.;self.p.len()];
            for y in 0..self.h-1 {
                for x in 0..self.w-1 {
                    let i = y*self.w+x;
                    let mut best = (f64::INFINITY,i);
                    for row in y.saturating_sub(2)..=(y+2).min(self.h-2) {
                        for col in x.saturating_sub(2)..=(x+2).min(self.w-2) {
                            let j = row*self.w+col;
                            if j==i { continue; }
                            let d = offsets.iter().map(|&k| {
                                let delta = guide[i+k]-guide[j+k];
                                delta*delta
                            }).sum::<f64>();
                            if d<best.0 { best = (d,j); }
                        }
                    }
                    let position = |k:usize| (if k<4 { i } else { best.1 })+offsets[k%4];
                    let mut c = cube(std::array::from_fn(|k| self.p[position(k)] as f64));
                    let estimate = cube(std::array::from_fn(|k| guide[position(k)]));
                    let mut energy = 0.;
                    for (v,b) in c.iter_mut().zip(estimate) {
                        let gain = if refine { b*b/(b*b+sigma*sigma) }
                            else if v.abs()>=2.7*sigma { 1. } else { 0. };
                        *v *= gain;
                        energy += gain*gain;
                    }
                    let w = if energy==0. { 1. } else { 1./energy };
                    for (k,v) in cube(c).into_iter().enumerate() {
                        sum[position(k)] += w*v;
                        weight[position(k)] += w;
                    }
                }
            }
            for (k,v) in guide.iter_mut().enumerate() { *v = sum[k]/weight[k]; }
        }
        Ok(guide.into_iter().map(|v| self.round(v)).collect())
    }
}

// The length-two orthonormal Haar matrix is its own inverse on each axis.
fn cube(mut a:[f64;8]) -> [f64;8] {
    for step in [1,2,4] {
        for i in 0..8 {
            if i&step==0 {
                let (x,y) = (a[i],a[i+step]);
                a[i] = (x+y)*std::f64::consts::FRAC_1_SQRT_2;
                a[i+step] = (x-y)*std::f64::consts::FRAC_1_SQRT_2;
            }
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_guide_preserves_half_code_ties() {
        let values = [20,202,154,172,100,210,164,234,244];
        let p = Plane::new(3,3,8,&values).unwrap();
        let guide = Plane::new(3,3,8,&[255;9]).unwrap();
        // At the top centre the six overlapping means average to 313/2.
        assert_eq!(p.guided(guide,1.).unwrap()[1],157);
        assert_eq!(p.guided(guide,1e-8).unwrap()[1],157);
    }

    #[test]
    fn guided_moments_and_limits() {
        let p = Plane::new(2,1,16,&[0,60000]).unwrap();
        let guide = Plane::new(2,1,16,&[65535,65533]).unwrap();
        // Guide variance 1, covariance -30000, regularization 3.
        assert_eq!(p.guided(guide,3.).unwrap(),[22500,37500]);
        assert_eq!(p.guided(guide,1.).unwrap(),[15000,45000]);
        assert!(p.guided(guide,0.).is_err());
        assert!(p.guided(guide,f64::NAN).is_err());
        let one = Plane::new(1,1,16,&[65535]).unwrap();
        assert_eq!(one.guided(one,1e12).unwrap(),[65535]);
        assert!(one.guided(p,1.).is_err());
    }

    #[test]
    fn strip_edges_share_the_neighbouring_fits() {
        let pulse = Plane::new(1,4,8,&[60,0,0,0]).unwrap();
        let flat = Plane::new(1,4,8,&[0;4]).unwrap();
        assert_eq!(pulse.guided(flat,1.).unwrap(),[25,17,7,0]);
        let data:Vec<_> = (0..1027*5).map(|i| (i%251) as u16).collect();
        let p = Plane::new(1027,5,8,&data).unwrap();
        assert_eq!(p.guided(p,1e-8).unwrap(),data);
    }
}
