//! Inverse transforms and overlap, ETSI TS 102 366 §6.9.4.
use super::tables::WINDOW;
use crate::math::turn;

#[derive(Clone,Copy,Default)]
struct Complex(f64,f64);

impl Complex {
    fn rotate(self, index: usize) -> Self {
        static PHASES: std::sync::OnceLock<Vec<(f64,f64)>> = std::sync::OnceLock::new();
        let phases=PHASES.get_or_init(|| (0..2048).map(|i| turn(i as f64/2048.0)).collect());
        let (c,s) = phases[index];
        Self(self.0*c-self.1*s,self.1*c+self.0*s)
    }
}

fn inverse<const N: usize>(x: &[f64;256], offset: usize) -> [Complex;N] {
    let mut z = [Complex::default();N];
    let stride = 128/N;
    for k in 0..N {
        let a = x[(2*N-1-2*k)*stride+offset];
        let b = x[2*k*stride+offset];
        let rev = k.reverse_bits()>>(usize::BITS-N.trailing_zeros());
        z[rev] = Complex(-a,-b).rotate((8*k+1)*(128/N));
    }
    let mut half = 1;
    while half<N {
        for pair in z.chunks_exact_mut(half*2) {
            for k in 0..half {
                let u = pair[k];
                let v = pair[k+half].rotate(k*(2048/half));
                pair[k] = Complex(u.0+v.0,u.1+v.1);
                pair[k+half] = Complex(u.0-v.0,u.1-v.1);
            }
        }
        half*=2;
    }
    for (i,v) in z.iter_mut().enumerate() {
        *v = Complex(-v.0,-v.1).rotate((8*i+1)*(128/N));
    }
    z
}

pub(super) fn synthesize(x: &[f64;256], short: bool, delay: &mut [f64;256]) -> [f64;256] {
    let mut t = [0.0;512];
    if short {
        let a = inverse::<64>(x,0);
        let b = inverse::<64>(x,1);
        for k in 0..64 {
            let i = 2*k;
            t[i] = -a[k].1;
            t[i+1] = a[63-k].0;
            t[i+128] = -a[k].0;
            t[i+129] = a[63-k].1;
            t[i+256] = -b[k].0;
            t[i+257] = b[63-k].1;
            t[i+384] = b[k].1;
            t[i+385] = -b[63-k].0;
        }
    } else {
        let a = inverse::<128>(x,0);
        for k in 0..64 {
            let i = 2*k;
            t[i] = -a[64+k].1;
            t[i+1] = a[63-k].0;
            t[i+128] = -a[k].0;
            t[i+129] = a[127-k].1;
            t[i+256] = -a[64+k].0;
            t[i+257] = a[63-k].1;
            t[i+384] = a[k].1;
            t[i+385] = -a[127-k].0;
        }
    }
    std::array::from_fn(|i| {
        // It can go beyond full scale. Who makes it quieter afterwards needs the whole wave.
        let v = 2.0*(t[i]*WINDOW[i]+delay[i]);
        delay[i] = t[i+256]*WINDOW[255-i];
        v
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct<const N: usize>() {
        let x = std::array::from_fn(|i| (i%7) as f64*0.01);
        for offset in 0..128/N {
            let got = inverse::<N>(&x,offset);
            for (i,v) in got.iter().enumerate() {
                let mut real = 0.0;
                let mut imag = 0.0;
                for k in 0..N {
                    let angle = (4.0*k as f64*i as f64+(i+k) as f64+0.25)/(2*N) as f64;
                    let (c,s) = turn(angle);
                    let a = x[(2*N-1-2*k)*(128/N)+offset];
                    let b = x[2*k*(128/N)+offset];
                    real+=a*c-b*s;
                    imag+=a*s+b*c;
                }
                assert!((real-v.0).abs()<1e-12 && (imag-v.1).abs()<1e-12);
            }
        }
    }

    #[test]
    fn transform_sizes() {
        direct::<128>();
        direct::<64>();
        for (&x,&y) in WINDOW.iter().zip(WINDOW.iter().rev()) {
            assert!((x*x+y*y-1.0).abs()<0.000015);
        }
    }

    #[test]
    fn short_delay() {
        let mut x = [0.0;256];
        x[1]=0.1;
        let mut delay = [0.0;256];
        assert_eq!(synthesize(&x,true,&mut delay),[0.0;256]);
        assert!(synthesize(&[0.0;256],false,&mut delay).iter().any(|v| v.abs()>0.01));
        assert_eq!(delay,[0.0;256]);
    }
}
