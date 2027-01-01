//! Inverse modified discrete cosine transform and overlap (§4.3.7–8).
use super::{invalid,ilog,packets,Bits,R,Setup};
use crate::math::{turn,sin_pi};

type Complex=(f64,f64);

fn mul((x,y): Complex, (a,b): Complex) -> Complex { (x*a-y*b,x*b+y*a) }

// Positive-sign, unnormalized Fourier sum.
fn fft(data: &mut [Complex], phases: &[Complex]) {
    let n=data.len();
    for i in 0..n {
        let j=i.reverse_bits()>>(usize::BITS-n.trailing_zeros());
        if j>i { data.swap(i,j); }
    }
    let mut step=1;
    while step<n {
        for group in data.chunks_exact_mut(2*step) {
            let (left,right)=group.split_at_mut(step);
            for ((x,y),&phase) in left.iter_mut().zip(right).zip(&phases[step-1..]) {
                let (a,b)=*x;
                let (c,d)=mul(*y,phase);
                *x=(a+c,b+d);
                *y=(a-c,b-d);
            }
        }
        step*=2;
    }
}

struct Transform {
    pre: Vec<Complex>,
    phases: Vec<Complex>,
    post: Vec<Complex>,
}

impl Transform {
    fn new(n: usize) -> Self {
        let pre=(0..n/2).map(|k| turn(k as f64/n as f64)).collect();
        let mut phases=Vec::with_capacity(n-1);
        let mut step=1;
        while step<n {
            phases.extend((0..step).map(|k| turn(k as f64/step as f64)));
            step*=2;
        }
        let post=(n/4..n+n/4).map(|j| turn((j as f64+0.5)/n as f64)).collect();
        Self { pre,phases,post }
    }

    // Expand 2π(j+1/2)(k+1/2)/n into a Fourier term and two rotations.
    // The inverse MDCT uses j = t + n/4.
    fn inverse(&self, spectrum: &[f64]) -> Vec<f64> {
        let n=self.post.len();
        let mut data=vec![(0.0,0.0);n];
        for ((v,&x),&(a,b)) in data.iter_mut().zip(spectrum).zip(&self.pre) {
            *v=(a*x,b*x);
        }
        fft(&mut data,&self.phases);
        let (head,tail)=data.split_at(n/4);
        tail.iter().chain(head).zip(&self.post).map(|(&x,&phase)| mul(x,phase).0).collect()
    }
}

fn window(n: usize, left: usize, right: usize) -> Vec<f64> {
    let mut w=vec![0.0;n];
    for (size,reverse) in [(left,false),(right,true)] {
        let start=(n-size)/4;
        for i in 0..size/2 {
            let t=sin_pi((i as f64+0.5)/size as f64);
            let k=if reverse {n-1-start-i} else {start+i};
            w[k]=sin_pi(0.5*t*t);
        }
    }
    w[(n+left)/4..(3*n-right)/4].fill(1.0);
    w
}

pub struct Decoder {
    config: Setup,
    transforms: [Transform;2],
    windows: [Vec<f64>;5],
    previous: Vec<Vec<f64>>,
    next: Option<usize>,
}

impl Decoder {
    pub fn new(id: &[u8], comment: &[u8], setup: &[u8]) -> R<Self> {
        let config=Setup::parse(id,comment,setup)?;
        let transforms=config.sizes.map(Transform::new);
        let [s,l]=config.sizes;
        let windows=[window(s,s,s),window(l,s,s),window(l,s,l),window(l,l,s),window(l,l,l)];
        Ok(Self { config,transforms,windows,previous:Vec::new(),next:None })
    }

    pub fn setup(&self) -> &Setup { &self.config }

    /// Return interleaved PCM in the Vorbis channel order (§4.3.9).
    /// The first packet primes the overlap buffer and yields no samples.
    pub fn decode(&mut self, data: &[u8]) -> R<Vec<f32>> {
        let cfg=&self.config;
        let mut b=Bits::new(data);
        b.expect(1,0)?;
        let (long,map)=cfg.modes[b.index(ilog(cfg.modes.len()-1),cfg.modes.len())?];
        let n=cfg.sizes[usize::from(long)];
        let left=cfg.sizes[usize::from(long && b.flag()?)];
        let right=cfg.sizes[usize::from(long && b.flag()?)];
        let prev=self.previous.first().map_or(0,Vec::len);
        if self.next.is_some_and(|size| size!=n) || (long && prev!=0 && prev!=left) {
            return Err(invalid("window flags disagree with adjacent blocks"));
        }
        let spectrum=cfg.spectrum(&mut b,map,n/2)?;
        let index=if long {1+2*usize::from(left==n)+usize::from(right==n)} else {0};
        let w=&self.windows[index];
        let transform=&self.transforms[usize::from(long)];
        let mut current=Vec::new();
        let count=if prev==0 {0} else {(prev+n)/4};
        let mut samples=vec![0.0;count*cfg.channels];
        for (c,coeff) in spectrum.iter().enumerate() {
            let mut block=transform.inverse(coeff);
            for (x,&gain) in block.iter_mut().zip(w) {
                *x*=gain;
                if !x.is_finite() || x.abs()>f64::from(f32::MAX)*0.5 {
                    return Err(invalid(&format!("PCM overflow in channel {c}")));
                }
            }
            for t in 0..count {
                let a=self.previous[c].get(prev/2+t).copied().unwrap_or(0.0);
                let b=if n/2+t<count {0.0} else {block[n/2+t-count]};
                samples[t*cfg.channels+c]=(a+b) as f32;
            }
            current.push(block);
        }
        self.previous=current;
        self.next=long.then_some(right);
        Ok(samples)
    }
}

pub struct Audio {
    pub rate: u32,
    pub channels: usize,
    /// Interleaved samples in native Vorbis order.
    pub samples: Vec<f32>,
}

/// Decode complete Ogg Vorbis links. Honor the initial and final trim
/// signalled by the granule positions (Appendix A.2).
pub fn decode(data: &[u8], mut emit: impl FnMut(Audio) -> R<()>) -> R<()> {
    let mut headers=Vec::new();
    let mut decoder=None;
    let mut pos=0u64;
    let mut anchored=false;
    packets(data,|p| {
        if p.index<2 {
            headers.push(p.bytes.to_vec());
        } else if p.index==2 {
            decoder=Some(Decoder::new(&headers[0],&headers[1],p.bytes)?);
            headers.clear();
            pos=0;
            anchored=false;
        } else {
            let d=decoder.as_mut().ok_or_else(|| invalid("audio before setup"))?;
            let mut samples=d.decode(p.bytes)?;
            let channels=d.config.channels;
            let frames=(samples.len()/channels) as u64;
            let end=pos.checked_add(frames).ok_or_else(|| invalid("granule overflow"))?;
            if let Some(g)=p.granule {
                if g>i64::MAX as u64 || g<pos || (p.last && g>end) {
                    return Err(invalid(&format!("granule {g} outside output at packet {}",p.index)));
                }
                if p.last {
                    samples.truncate((g-pos) as usize*channels);
                } else if p.index==4 && !anchored {
                    if g<end { samples.drain(..(end-g) as usize*channels); }
                } else if g!=end && (anchored || p.index!=3) {
                    return Err(invalid(&format!("granule {g}, expected {end} at packet {}",p.index)));
                }
                anchored=p.index>=4;
                pos=g;
            } else { pos=end; }
            if !samples.is_empty() {
                emit(Audio { rate:d.config.rate,channels,samples })?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_sum() {
        for n in [64,128,256] {
            let signal: Vec<_>=(0..n/2).map(|i| ((i*11)%13) as f64-6.0).collect();
            for (t,x) in Transform::new(n).inverse(&signal).into_iter().enumerate() {
                let phase=2.0*((t+n/4) as f64+0.5)/n as f64;
                let expected: f64=signal.iter().enumerate().map(|(k,v)| v*crate::math::cos_pi(phase*(k as f64+0.5))).sum();
                assert!((x-expected).abs()<1e-10);
            }
        }
    }

    #[test]
    fn overlap() {
        let w=window(256,64,64);
        assert_eq!(w[..48],[0.;48]);
        assert_eq!(w[80..176],[1.;96]);
        for i in 0..32 {
            let a=w[i+48];
            let b=w[i+176];
            assert!((a*a+b*b-1.0).abs()<1e-14);
        }
    }
}
