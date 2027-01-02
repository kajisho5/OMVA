//! Inverse transforms (§8.7). All rotations use 14 fractional bits.

use super::*;
use tables::COS64_LOOKUP;

fn cos(a: usize) -> i64 {
    let i = a & 127;
    match i {
        0..=32 => COS64_LOOKUP[i] as i64,
        33..=96 => -(COS64_LOOKUP[i.abs_diff(64)] as i64),
        _ => COS64_LOOKUP[128-i] as i64,
    }
}

fn round(x: i64) -> i64 { (x+8192) >> 14 }

fn reverse(i: usize, n: u32) -> usize { i.reverse_bits() >> (usize::BITS-n) }

struct Line {
    t: [i64;32],
    limit: i64,
    valid: bool,
}

impl Line {
    fn put(&mut self, i: usize, x: i64) {
        self.valid &= (-self.limit..self.limit).contains(&x);
        self.t[i] = x;
    }

    fn rotate(&self, a: usize, b: usize, angle: usize) -> (i64,i64) {
        let (x,y) = (self.t[a],self.t[b]);
        let (c,s) = (cos(angle),cos(angle+96));
        (x*c-y*s,x*s+y*c)
    }

    fn butterfly(&mut self, a: usize, b: usize, angle: usize, flip: bool) {
        let (x,y) = self.rotate(a,b,angle);
        self.put(a,round(if flip { y } else { x }));
        self.put(b,round(if flip { x } else { y }));
    }

    fn pair(&mut self, a: usize, b: usize, flip: bool) {
        let (a,b) = if flip { (b,a) } else { (a,b) };
        let (x,y) = (self.t[a],self.t[b]);
        self.put(a,x+y);
        self.put(b,x-y);
    }

    fn dct(&mut self, size: usize) {
        let (half,q,e) = (size/2,size/4,size/8);
        if size == 4 { self.butterfly(0,1,16,true); }
        else { self.dct(half); }
        for i in 0..q { self.butterfly(half+i,size-1-i,32-reverse(half+i,5),false); }
        for i in 0..half/2 {
            if size >= 8 { self.pair(half+2*i,half+2*i+1,i&1 != 0); }
        }
        if size == 32 {
            for i in 0..2 {
                for j in 0..2 { self.butterfly(30-8*j-4*i,17+8*j+4*i,28-16*i+56*j,true); }
                for j in 0..4 { self.pair(16+4*j+i,19+4*j-i,j&1 != 0); }
            }
        }
        if size >= 16 {
            for j in 0..2 {
                for i in 0..size/16 {
                    self.butterfly(size-size/16-1-i-q*j,half+size/16+i+q*j,24+48*j,true);
                }
            }
            for j in 0..2 {
                for i in 0..e { self.pair(half+q*j+i,half+q-1+q*j-i,j != 0); }
            }
        }
        for i in 0..e { self.butterfly(size-e-1-i,half+e+i,16,true); }
        for i in 0..half { self.pair(i,size-1-i,false); }
    }

    // ADST butterfly outputs remain unrounded until the paired sum.
    fn sine_pairs(&mut self, start: usize, half: usize, angle: usize, step: usize) {
        let mut s = [0;16];
        for i in 0..half {
            let (a,b) = if half == 2 && i == 1 { (3,2) } else { (2*i,2*i+1) };
            (s[b],s[a]) = self.rotate(start+a,start+b,angle+128-i*step);
        }
        for i in 0..half {
            self.put(start+i,round(s[i]+s[i+half]));
            self.put(start+i+half,round(s[i]-s[i+half]));
        }
    }

    fn adst(&mut self, size: usize) {
        if size == 4 {
            let [a,b,c,d,..] = self.t;
            let v = a-c+d;
            self.valid &= (-self.limit..self.limit).contains(&v);
            let u = 5283*a+15212*c+9929*d;
            let w = 9929*a-5283*c-15212*d;
            for (i,x) in [u+13377*b,w+13377*b,13377*v,u+w-13377*b].into_iter().enumerate() {
                self.put(i,round(x));
            }
            return;
        }
        let src = self.t;
        for i in (0..size).step_by(2) {
            self.t[i] = src[size-1-i];
            self.t[i+1] = src[i];
        }
        if size == 16 {
            self.sine_pairs(0,8,31,4);
            self.sine_pairs(8,4,28,16);
            for i in 0..4 { self.pair(i,4+i,false); }
        } else { self.sine_pairs(0,4,30,8); }
        for i in 0..size/8 {
            self.sine_pairs(8*i+4,2,24,16);
            for j in 0..2 {
                self.pair(8*i+j,8*i+2+j,false);
            }
            for j in 0..2 {
                let angle = if size == 16 { 48+64*(i^j) } else { 16 };
                self.butterfly(2+4*j+8*i,3+4*j+8*i,angle,size == 8);
            }
        }
        let src = self.t;
        for i in 0..size {
            let v = src[reverse(i^(i >> 1),size.ilog2())];
            let negate = if size == 8 { i&1 != 0 } else { matches!(i,1|3|13|15) };
            self.put(i,if negate { -v } else { v });
        }
    }

    fn run(&mut self, values: &mut [i32], sine: bool, lossless: bool, column: bool) -> R<()> {
        let len = values.len();
        let n = len.ilog2();
        if lossless {
            require(len == 4,"invalid VP9 lossless transform")?;
            let shift = if column { 0 } else { 2 };
            let [a,c,d,b] = std::array::from_fn(|i| values[i] as i64 >> shift);
            let (x,y) = (a+c,d-b);
            let e = (x-y) >> 1;
            for (i,v) in [x-e+b,e-b,e-c,y+e-c].into_iter().enumerate() { self.put(i,v); }
        } else if sine {
            require(len <= 16,"invalid VP9 sine transform")?;
            for (d,&s) in self.t.iter_mut().zip(values.iter()) { *d = s as i64; }
            self.adst(len);
        } else {
            for i in 0..len { self.t[i] = values[reverse(i,n)] as i64; }
            self.dct(len);
        }
        require(self.valid,"VP9 transform exceeds signed precision")?;
        let shift = if column && !lossless { (n+2).min(6) } else { 0 };
        for (v,&x) in values.iter_mut().zip(&self.t) {
            *v = ((x+((1 << shift) >> 1)) >> shift) as i32;
        }
        Ok(())
    }
}

pub(super) fn inverse(block: &mut [i32], tx: usize, kind: usize, depth: u32, lossless: bool) -> R<()> {
    let n = 4 << tx;
    let mut line = Line { t:[0;32],limit:1 << (depth+7),valid:true };
    // A DC-only cosine transform is two identical rotations.
    // Preserve the two separate rounding points before normalization.
    if !lossless && kind == 0 && block[1..].iter().all(|&v| v == 0) {
        let dc = round(round(block[0] as i64*cos(16))*cos(16));
        let shift = (tx+4).min(6);
        block.fill(((dc+(1 << (shift-1))) >> shift) as i32);
        return Ok(());
    }
    for row in block.chunks_exact_mut(n) {
        if row.iter().any(|&v| v != 0) { line.run(row,kind & 2 != 0,lossless,false)?; }
    }
    let mut col = [0;32];
    for x in 0..n {
        for y in 0..n { col[y] = block[y*n+x]; }
        line.run(&mut col[..n],kind & 1 != 0,lossless,true)?;
        for y in 0..n { block[y*n+x] = col[y]; }
    }
    Ok(())
}

#[test]
fn every_transform_frequency() {
    use crate::math::{cos_pi,sin_pi};
    for size in [4,8,16,32] {
        for sine in [false,true] {
            if size == 32 && sine { continue; }
            for freq in 0..size {
                let mut input = vec![0;size];
                input[freq] = 4096;
                let mut line = Line { t:[0;32],limit:32768,valid:true };
                line.run(&mut input,sine,false,false).unwrap();
                for (i,&actual) in input.iter().enumerate() {
                    let value = if !sine {
                        if freq == 0 { std::f64::consts::FRAC_1_SQRT_2 }
                        else { cos_pi(((2*i+1)*freq) as f64/(2*size) as f64) }
                    } else if size == 4 {
                        sin_pi(((i+1)*(2*freq+1)) as f64/9.0)*0.9428090415820634
                    } else { sin_pi(((2*i+1)*(2*freq+1)) as f64/(4*size) as f64) };
                    assert!((actual as f64-4096.0*value).abs() < 3.0,"{size} {sine} {freq} {i}: {actual}");
                }
            }
        }
    }
}

#[test]
fn dc_lossless_and_precision() {
    let mut block = [0;16];
    block[0] = 16;
    inverse(&mut block,0,0,8,true).unwrap();
    assert_eq!(block,[1;16]);
    block.fill(30000);
    assert!(inverse(&mut block,0,0,8,false).is_err());
}

#[test]
fn dc_shortcut_preserves_both_rotation_roundings() {
    for tx in 0..4 {
        let size = 4 << tx;
        for dc in [-32768,-91,-15,-1,0,1,15,91,32767] {
            let mut line = Line { t:[0;32],limit:32768,valid:true };
            let mut input = vec![0;size];
            input[0] = dc;
            line.run(&mut input,false,false,false).unwrap();
            input[1..].fill(0);
            line.run(&mut input,false,false,true).unwrap();
            let mut values = vec![0;size*size];
            values[0] = dc;
            inverse(&mut values,tx,0,8,false).unwrap();
            assert!(values.chunks_exact(size).all(|row| row == input));
        }
    }
}
