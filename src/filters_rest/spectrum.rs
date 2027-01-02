use super::*;
use crate::math::turn;

#[derive(Clone,Copy,Default)]
struct Z(f64,f64);
impl Z {
    fn mul(self,r:Self) -> Self { Self(self.0*r.0-self.1*r.1,self.0*r.1+self.1*r.0) }
    fn unit(t:f64) -> Self { let (x,y)=turn(t); Self(x,y) }
    fn conj(self) -> Self { Self(self.0,-self.1) }
    fn scale(self,a:f64) -> Self { Self(a*self.0,a*self.1) }
}

fn radix(v:&mut [Z],inverse:bool) {
    let n = v.len();
    if n<2 { return; }
    for i in 1..n {
        let j = i.reverse_bits()>>(usize::BITS-n.trailing_zeros());
        if j>i { v.swap(i,j); }
    }
    for stage in 1..=n.trailing_zeros() {
        let size = 1<<stage;
        let step = Z::unit(if inverse {2.0} else {-2.0}/size as f64);
        for group in v.chunks_exact_mut(size) {
            let (l,r) = group.split_at_mut(size/2);
            let mut w = Z(1.0,0.0);
            for (a,b) in l.iter_mut().zip(r) {
                let y = b.mul(w);
                *b = Z(a.0-y.0,a.1-y.1);
                *a = Z(a.0+y.0,a.1+y.1);
                w=w.mul(step);
            }
        }
    }
    if inverse { for z in v { *z=z.scale(1.0/n as f64); } }
}

// Bluestein's identity 2jk = j² + k² - (j-k)² keeps odd dimensions exact.
fn transform(v:&mut [Z],inverse:bool) {
    let n = v.len();
    if n.is_power_of_two() { return radix(v,inverse); }
    let size = (2*n-1).next_power_of_two();
    let mut a = vec![Z::default();size];
    let mut b = a.clone();
    let phase = |i:usize| Z::unit((if inverse {1.0} else {-1.0})*i as f64*i as f64/n as f64);
    for i in 0..n {
        let z = phase(i);
        a[i]=v[i].mul(z);
        b[i]=z.conj();
        if i>0 { b[size-i]=b[i]; }
    }
    radix(&mut a,false);
    radix(&mut b,false);
    for (x,y) in a.iter_mut().zip(b) { *x=x.mul(y); }
    radix(&mut a,true);
    for (i,x) in v.iter_mut().enumerate() {
        *x=a[i].mul(phase(i)).scale(if inverse {1.0/n as f64} else {1.0});
    }
}

fn grid(v:&mut [Z],w:usize,inverse:bool) {
    for row in v.chunks_exact_mut(w) { transform(row,inverse); }
    let mut column = vec![Z::default();v.len()/w];
    for i in 0..w {
        for (z,r) in column.iter_mut().zip(v.chunks_exact(w)) { *z=r[i]; }
        transform(&mut column,inverse);
        for (z,r) in column.iter().zip(v.chunks_exact_mut(w)) { r[i]=*z; }
    }
}

fn forward(p:&Plane,scale:f64) -> R<Vec<Z>> {
    if p.w.max(p.h)>32768 || p.data.len()>4_194_304 { return Err(limit("FFT dimensions")); }
    let mut v:Vec<_> = p.data.iter().map(|&x| Z(f64::from(x)*scale,0.0)).collect();
    grid(&mut v,p.w,false);
    Ok(v)
}
fn output(p:&Plane,mut v:Vec<Z>) -> R<Plane> {
    grid(&mut v,p.w,true);
    if v.iter().any(|x| !x.0.is_finite() || x.1.abs()>0.001) { return Err(bad("non-real or non-finite FFT result")); }
    Ok(p.map(|x,y| v[y*p.w+x].0))
}

/// Weight folded frequency indices. DC is (0,0).
pub fn fftfilt(p:&Plane,weight:impl Fn(usize,usize)->f64) -> R<Plane> {
    let mut v = forward(p,1.0)?;
    for (i,z) in v.iter_mut().enumerate() {
        let (x,y) = (i%p.w,i/p.w);
        *z=z.scale(weight(x.min(p.w-x),y.min(p.h-y)));
    }
    output(p,v)
}

fn impulse(p:&Plane,kernel:&Plane,noise:Option<f64>) -> R<Plane> {
    p.same(kernel)?;
    let sum:u64 = kernel.data.iter().map(|&x| u64::from(x)).sum();
    if sum==0 { return Err(bad("zero impulse mass")); }
    let mut v = forward(p,1.0)?;
    let h = forward(kernel,1.0/sum as f64)?;
    for (x,k) in v.iter_mut().zip(h) {
        *x=if let Some(e) = noise {
            let power = k.0*k.0+k.1*k.1+e;
            if power<1e-16 || !power.is_finite() { return Err(bad("singular deconvolution")); }
            x.mul(k.conj()).scale(1.0/power)
        } else { x.mul(k) };
    }
    output(p,v)
}
/// Circular convolution. The unit-mass kernel origin is the top-left sample.
pub fn convolve(p:&Plane,k:&Plane) -> R<Plane> { impulse(p,k,None) }
pub fn deconvolve(p:&Plane,k:&Plane,noise:f64) -> R<Plane> {
    if noise<0.0 { return Err(bad("negative noise")); }
    impulse(p,k,Some(noise))
}

/// Linear magnitude and phase in radians, positive frequencies through Nyquist.
/// Each column of the input spectrum supplies one rectangular-window block.
pub fn spectrumsynth(magnitude:&[f64],phase:&[f64]) -> R<Vec<f64>> {
    let bins = magnitude.len();
    if !(2..=32769).contains(&bins) || bins!=phase.len() { return Err(bad("spectrum bin count")); }
    let n = 2*(bins-1);
    let mut v = vec![Z::default();n];
    for i in 0..bins {
        if !(0.0..=1e12).contains(&magnitude[i]) || phase[i].abs()>std::f64::consts::PI || !phase[i].is_finite() {
            return Err(bad("invalid spectrum"));
        }
        v[i]=Z::unit(phase[i]/std::f64::consts::PI).scale(magnitude[i]);
        if i>0 && i<bins-1 { v[n-i]=v[i].conj(); }
        else if v[i].1.abs()>1e-7 { return Err(bad("imaginary DC or Nyquist")); }
    }
    transform(&mut v,true);
    Ok(v.into_iter().map(|z| z.0).collect())
}

pub(super) fn clip(src:&[f64],peak:f64,adaptive:f64,iterations:usize) -> R<Vec<f64>> {
    let mut y = src.to_vec();
    if adaptive==0.0 { return Ok(src.iter().map(|v| v.clamp(-peak,peak)).collect()); }
    if y.iter().all(|v| v.abs()<=peak) { return Ok(y); }
    let mut bins:Vec<_> = src.iter().map(|&x| Z(x,0.0)).collect();
    transform(&mut bins,false);
    let energy:Vec<_> = bins.iter().map(|x| x.0*x.0+x.1*x.1).collect();
    let max = energy.iter().copied().fold(0.0,f64::max);
    if !max.is_finite() || max==0.0 { return Err(bad("clip power overflow or underflow")); }
    for _ in 0..iterations {
        for (bin,&x) in bins.iter_mut().zip(&y) { *bin=Z(x.clamp(-peak,peak)-x,0.0); }
        transform(&mut bins,false);
        for (bin,e) in bins.iter_mut().zip(&energy) {
            *bin=bin.scale(1.0-adaptive+adaptive*(e/max).sqrt());
        }
        transform(&mut bins,true);
        for (x,z) in y.iter_mut().zip(&bins) { *x+=z.0; }
    }
    for x in &mut y {
        if !x.is_finite() { return Err(bad("clip amplitude overflow")); }
        *x=x.clamp(-peak,peak);
    }
    Ok(y)
}
