//! Metrics on native component grids. Supply full-range PQ luma for P.910 SI/TI.
use crate::{corrupt, math, unsupported, PErr, R};

fn bad(message: &str) -> PErr { corrupt("invalid_bitstream", message) }

#[derive(Clone, Copy)]
pub enum Layout { Yuv420, Yuv422, Yuv444, Rgb }

#[derive(Clone, Copy)]
pub struct Plane<'a> {
    data: &'a [u16],
    width: usize,
    height: usize,
    bits: u8,
}

pub fn planes(width: usize, height: usize, bits: u8, layout: Layout,
              data: [&[u16]; 3]) -> R<[Plane<'_>; 3]> {
    let cw = match layout {
        Layout::Yuv420 | Layout::Yuv422 => width.div_ceil(2),
        _ => width,
    };
    let ch = if matches!(layout, Layout::Yuv420) { height.div_ceil(2) } else { height };
    Ok([Plane::new(width,height,bits,data[0])?, Plane::new(cw,ch,bits,data[1])?,
        Plane::new(cw,ch,bits,data[2])?])
}

// Newton iteration on positive normal values in the range of sample moments.
fn root(x: f64) -> f64 {
    if x == 0.0 { return 0.0; }
    let mut r = f64::from_bits((x.to_bits() >> 1) + (1023 << 51));
    for _ in 0..7 { r = (r + x / r) * 0.5; }
    r
}

fn sd(values: impl Iterator<Item=f64>) -> f64 {
    let (mut n, mut mean, mut m2) = (0., 0., 0.);
    for v in values {
        n += 1.;
        let delta = v - mean;
        mean += delta / n;
        m2 += delta * (v - mean);
    }
    root(m2 / n)
}

impl<'a> Plane<'a> {
    pub fn new(width: usize, height: usize, bits: u8, data: &'a [u16]) -> R<Self> {
        if !(8..=16).contains(&bits) {
            return Err(unsupported("unsupported_format", "metric plane needs 8 to 16 bits"));
        }
        if data.is_empty() || width.checked_mul(height) != Some(data.len()) {
            return Err(bad("metric plane dimensions do not match nonempty samples"));
        }
        if data.iter().any(|&v| u32::from(v) >= 1 << bits) {
            return Err(bad("metric plane sample exceeds declared depth"));
        }
        Ok(Self { width, height, bits, data })
    }

    fn check(self, other: Self) -> R<()> {
        if (self.width,self.height,self.bits) != (other.width,other.height,other.bits) {
            return Err(bad("metric planes have different sizes or depths"));
        }
        Ok(())
    }

    fn peak(self) -> f64 { ((1u32 << self.bits) - 1) as f64 }

    pub fn psnr(self, other: Self) -> R<f64> {
        self.check(other)?;
        let error: f64 = self.data.iter().zip(other.data).map(|(&a,&b)| {
            let d = a as f64 - b as f64;
            d*d
        }).sum();
        Ok(10. * math::log10(self.peak()*self.peak()*self.data.len() as f64 / error))
    }

    /// Pearson correlation is undefined for a constant component.
    pub fn correlation(self, other: Self) -> R<Option<f64>> {
        self.check(other)?;
        let mean = |p: Self| p.data.iter().map(|&v| v as f64).sum::<f64>() / p.data.len() as f64;
        let (a,b) = (mean(self),mean(other));
        let (mut xx,mut yy,mut xy) = (0.,0.,0.);
        for (&v,&w) in self.data.iter().zip(other.data) {
            let (x,y) = (v as f64-a,w as f64-b);
            xx += x*x;
            yy += y*y;
            xy += x*y;
        }
        Ok((xx*yy > 0.).then(|| xy/root(xx*yy)))
    }

    pub fn ti(self, previous: Self) -> R<f64> {
        self.check(previous)?;
        Ok(sd(self.data.iter().zip(previous.data).map(|(&x,&y)| x as f64-y as f64)))
    }

    pub fn si(self) -> R<f64> {
        let w = self.width;
        if w < 3 || self.height < 3 {
            return Err(unsupported("unsupported_format","SI requires a 3 by 3 interior window"));
        }
        let p = |i: usize| self.data[i] as f64;
        Ok(sd((1..self.height-1).flat_map(|y| (1..w-1).map(move |x| {
            let i = y*w+x;
            let row = |j| p(j-1)+2.*p(j)+p(j+1);
            let col = |j| p(j-w)+2.*p(j)+p(j+w);
            let (v,h) = (row(i+w)-row(i-w),col(i+1)-col(i-1));
            root(v*v+h*h)
        }))))
    }

    /// Mean over complete 11 by 11 windows (Wang et al., equations 13-17).
    pub fn ssim(self, other: Self) -> R<f64> {
        self.check(other)?;
        if self.width < 11 || self.height < 11 {
            return Err(unsupported("unsupported_format","SSIM requires at least 11 by 11 samples"));
        }
        let mut weights = [0.;11];
        for (i,w) in weights.iter_mut().enumerate() {
            let d = i as f64 - 5.;
            *w = math::exp2(-d*d*std::f64::consts::LOG2_E/4.5);
        }
        let norm = weights.iter().sum::<f64>();
        let kernel = weights.map(|v| weights.map(|u| u*v/(norm*norm)));
        let c = self.peak()*0.01;
        let (c1,c2) = (c*c,9.*c*c);
        let mut sum = 0.;
        for y in 0..self.height-10 {
            for x in 0..self.width-10 {
                let (mut a,mut b,mut aa,mut bb,mut ab) = (0.,0.,0.,0.,0.);
                for (j,row) in kernel.iter().enumerate() {
                    for (i,&w) in row.iter().enumerate() {
                        let k = (y+j)*self.width+x+i;
                        let (p,q) = (self.data[k] as f64,other.data[k] as f64);
                        a += w*p; b += w*q;
                        aa += w*p*p; bb += w*q*q; ab += w*p*q;
                    }
                }
                sum += (2.*a*b+c1)/(a*a+b*b+c1)
                    * (2.*(ab-a*b)+c2)/((aa-a*a)+(bb-b*b)+c2);
            }
        }
        Ok(sum / ((self.width-10)*(self.height-10)) as f64)
    }
}

/// Energy SDR and full-scale PSNR for signed PCM. Silent reference gives no SDR.
pub fn audio(reference: &[i16], test: &[i16]) -> R<(Option<f64>,f64)> {
    if reference.is_empty() || reference.len() != test.len() {
        return Err(bad("audio metrics need equal nonempty PCM buffers"));
    }
    let (mut power,mut error) = (0.,0.);
    for (&x,&y) in reference.iter().zip(test) {
        let d = x as f64-y as f64;
        power += x as f64*x as f64;
        error += d*d;
    }
    Ok(((power>0.).then(|| 10.*math::log10(power/error)),
        10.*math::log10(32768.*32768.*reference.len() as f64/error)))
}

pub struct Hashes {
    pub md5: [u8;16],
    pub crc32: u32,
    pub sha256: [u8;32],
}

/// Hash exactly the serialized bytes of one frame, without headers or padding.
pub fn hashes(frame: &[u8]) -> R<Hashes> {
    let bits = (frame.len() as u64).checked_mul(8)
        .ok_or_else(|| bad("frame bit length exceeds SHA-256 limit"))?;
    let mut md5 = crate::md5::Md5::default();
    md5.update(frame);
    let mut crc = u32::MAX;
    for &byte in frame {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 };
        }
    }
    let mut state = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
                     0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let mut blocks = frame.chunks_exact(64);
    for block in &mut blocks { compress(&mut state,block); }
    let rest = blocks.remainder();
    let mut tail = [0;128];
    let n = if rest.len() < 56 { 64 } else { 128 };
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 128;
    tail[n-8..n].copy_from_slice(&bits.to_be_bytes());
    for block in tail[..n].chunks_exact(64) { compress(&mut state,block); }
    let mut sha256 = [0;32];
    for (bytes,word) in sha256.chunks_exact_mut(4).zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    Ok(Hashes { md5:md5.finish(), crc32:!crc, sha256 })
}

fn compress(state: &mut [u32;8], block: &[u8]) {
    // FIPS 180-4 sections 4.2.2 and 6.2.2. All sums are modulo 2^32.
    const K: [u32;64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut w = [0u32;64];
    for (word,p) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes([p[0],p[1],p[2],p[3]]);
    }
    for i in 16..64 {
        let (x,y) = (w[i-15],w[i-2]);
        let s = x.rotate_right(7)^x.rotate_right(18)^(x>>3);
        let t = y.rotate_right(17)^y.rotate_right(19)^(y>>10);
        w[i] = s.wrapping_add(t).wrapping_add(w[i-7]).wrapping_add(w[i-16]);
    }
    let mut work = *state;
    for (k,word) in K.into_iter().zip(w) {
        let [a,b,c,d,e,f,g,h] = work;
        let u = e.rotate_right(6)^e.rotate_right(11)^e.rotate_right(25);
        let v = a.rotate_right(2)^a.rotate_right(13)^a.rotate_right(22);
        let t = h.wrapping_add(u).wrapping_add((e&f)^(!e&g)).wrapping_add(k).wrapping_add(word);
        let m = v.wrapping_add((a&b)^(b&c)^(a&c));
        work = [t.wrapping_add(m),a,b,c,d.wrapping_add(t),e,f,g];
    }
    for (x,y) in state.iter_mut().zip(work) { *x = x.wrapping_add(y); }
}

impl Plane<'_> {
    /// Scalar pixel VIF for one stationary Gaussian region. Noise variance is
    /// in squared sample units. This does not perform wavelet decomposition.
    pub fn vif_region(self, other: Self, noise: f64) -> R<Option<f64>> {
        self.check(other)?;
        if !(1e-6..=1e10).contains(&noise) {
            return Err(unsupported("unsupported_format","VIF noise variance outside 1e-6 to 1e10"));
        }
        let n = self.data.len() as f64;
        let mean = |p: Self| p.data.iter().map(|&x| x as f64).sum::<f64>() / n;
        let (a,b) = (mean(self),mean(other));
        let (mut energy,mut cross) = (0.,0.);
        for (&x,&y) in self.data.iter().zip(other.data) {
            let dx = x as f64-a;
            energy += dx*dx;
            cross += dx*(y as f64-b);
        }
        // Correct for rounding in 1+x before evaluating the ratio. At very
        // low contrast the addition can discard the entire signal.
        let capacity = |x: f64| {
            let y = 1. + x;
            if y == 1. { x * std::f64::consts::LOG10_E }
            else { math::log10(y) * (x / (y - 1.)) }
        };
        let information = capacity(energy/n/noise);
        if information == 0. { return Ok(None); }
        let gain = cross/energy;
        let residual: f64 = self.data.iter().zip(other.data).map(|(&x,&y)| {
            let e = y as f64-b-gain*(x as f64-a);
            e*e
        }).sum();
        Ok(Some(capacity(gain*gain*energy/n/(noise+residual/n))/information))
    }

    pub fn xpsnr(self, other: Self) -> R<f64> {
        self.check(other)?;
        Err(unsupported("unsupported_format","XPSNR activity weighting is not implemented"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faint_information_is_not_a_constant_region() {
        let mut pixels = vec![0;1024*1024];
        pixels[0] = 1;
        let p = Plane::new(1024,1024,8,&pixels).unwrap();
        assert_eq!(p.vif_region(p,1e10).unwrap(),Some(1.));
        let mut brighter = pixels.clone();
        brighter[0] = 2;
        let q = Plane::new(1024,1024,8,&brighter).unwrap();
        assert!((p.vif_region(q,1e10).unwrap().unwrap()-4.).abs()<1e-12);
    }

    #[test]
    fn known_moments() {
        let mut impulse = [0;121];
        impulse[60] = 255;
        let p = Plane::new(11,11,8,&impulse).unwrap();
        let z = Plane::new(11,11,8,&[0;121]).unwrap();
        // The centre has unit weight before the Gaussian is normalized.
        assert!((p.ssim(z).unwrap()-0.0002643743162066149).abs()<1e-15);
        assert!((p.psnr(z).unwrap()-20.8278537031645).abs()<1e-12);
        let edge = Plane::new(4,3,8,&[0,0,0,1,0,0,0,1,0,0,0,1]).unwrap();
        assert_eq!(edge.si().unwrap(),2.);
        let horizontal = Plane::new(3,4,8,&[0,0,0,0,0,0,0,0,0,1,1,1]).unwrap();
        assert_eq!(horizontal.si().unwrap(),2.);
        let a = Plane::new(2,1,8,&[1,0]).unwrap();
        let b = Plane::new(2,1,8,&[0,1]).unwrap();
        assert_eq!(a.ti(b).unwrap(),1.);
        assert_eq!(a.correlation(b).unwrap(),Some(-1.));
        assert_eq!(audio(&[0],&[i16::MIN]).unwrap(),(None,0.));
        assert_eq!(audio(&[i16::MIN;8],&[0;8]).unwrap(),(Some(0.),0.));
        assert!(Plane::new(1,1,8,&[256]).is_err());
        assert!(Plane::new(1,1,7,&[0]).is_err());
    }
}
