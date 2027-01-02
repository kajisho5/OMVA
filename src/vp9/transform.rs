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

fn round(x: i64) -> i64 { x.wrapping_add(8192) >> 14 }

/// The two passes round separately, before the final normalization.
pub(super) fn dc(value: i32, tx: usize) -> i32 {
    let v = round(round(value as i64*cos(16))*cos(16));
    let shift = (tx+4).min(6);
    ((v+(1 << (shift-1))) >> shift) as i32
}

fn reverse(i: usize, n: u32) -> usize { i.reverse_bits() >> (usize::BITS-n) }

struct Line {
    t: [i64;32],
    limit: i64,
    seen: u64,
}

impl Line {
    // T is signed with a power-of-two limit. After biasing the
    // interval to [0, 2*limit), a high bit in any intermediate
    // survives the OR even when the next butterfly cancels it.
    #[inline(always)]
    fn check(&mut self, x: i64) {
        self.seen |= x.wrapping_add(self.limit) as u64;
    }

    fn valid(&self) -> bool { self.seen < (self.limit as u64) << 1 }

    #[inline(always)]
    fn put(&mut self, i: usize, x: i64) {
        self.check(x);
        self.t[i] = x;
    }

    // Each valid T has at most 20 signed bits and each rotation
    // coefficient at most 15 magnitude bits. Use i64 for both products
    // and their sum, and keep checking the precision of every T write.
    #[inline(always)]
    fn rotate(&self, a: usize, b: usize, angle: usize) -> (i64,i64) {
        let (x,y) = (self.t[a],self.t[b]);
        let (c,s) = (cos(angle),cos(angle+96));
        (x.wrapping_mul(c).wrapping_sub(y.wrapping_mul(s)),x.wrapping_mul(s).wrapping_add(y.wrapping_mul(c)))
    }

    #[inline(always)]
    fn butterfly(&mut self, a: usize, b: usize, angle: usize, flip: bool) {
        let (x,y) = self.rotate(a,b,angle);
        self.put(a,round(if flip { y } else { x }));
        self.put(b,round(if flip { x } else { y }));
    }

    #[inline(always)]
    fn pair(&mut self, a: usize, b: usize, flip: bool) {
        let (a,b) = if flip { (b,a) } else { (a,b) };
        let (x,y) = (self.t[a],self.t[b]);
        self.put(a,x.wrapping_add(y));
        self.put(b,x.wrapping_sub(y));
    }

    // ADST butterfly outputs remain unrounded until the paired sum.
    #[inline(always)]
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

    fn adst<const N: usize>(&mut self) {
        let size = N;
        if size == 4 {
            let [a,b,c,d,..] = self.t;
            let v = a-c+d;
            self.check(v);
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

    fn cosine<const N: usize>(&mut self, values: &[i32;N]) {
        for i in 0..N { self.t[i] = values[reverse(i,N.ilog2())] as i64; }
        self.stages::<N>();
    }

    #[inline]
    fn run<const N: usize>(&mut self, values: &mut [i32;N], sine: bool, lossless: bool, column: bool) -> R<()> {
        let shift = if column && !lossless { (N.ilog2()+2).min(6) } else { 0 };
        let normalize = |x: i64| ((x+((1 << shift) >> 1)) >> shift) as i32;
        if lossless {
            require(N == 4,"invalid VP9 lossless transform")?;
            let shift = if column { 0 } else { 2 };
            let [a,c,d,b] = std::array::from_fn(|i| values[i] as i64 >> shift);
            let (x,y) = (a+c,d-b);
            let e = (x-y) >> 1;
            for (i,v) in [x-e+b,e-b,e-c,y+e-c].into_iter().enumerate() { self.put(i,v); }
        } else if sine {
            require(N <= 16,"invalid VP9 sine transform")?;
            for (d,&s) in self.t.iter_mut().zip(values.iter()) { *d = s as i64; }
            self.adst::<N>();
        } else if values[1..].iter().all(|&v| v == 0) {
            // After the first rotation the other stages just mirror
            // the same value. This applies to both rows and columns.
            self.put(0,round(values[0] as i64*cos(16)));
            require(self.valid(),"VP9 transform exceeds signed precision")?;
            values.fill(normalize(self.t[0]));
            return Ok(());
        } else {
            self.cosine(values);
        }
        require(self.valid(),"VP9 transform exceeds signed precision")?;
        for (v,&x) in values.iter_mut().zip(&self.t) { *v = normalize(x); }
        Ok(())
    }
}

trait Cosine {
    fn twist(&mut self, a: usize, b: usize, angle: usize, flip: bool);
    fn combine(&mut self, a: usize, b: usize, flip: bool);

    // §8.7.1.3's smaller transforms are prefixes of the longer
    // transform. Specialize each stage to fix all indices and angles.
    #[inline(always)]
    fn dct_stage(&mut self, size: usize) {
        let (half,q,e) = (size/2,size/4,size/8);
        if size == 4 { self.twist(0,1,16,true); }
        for i in 0..q { self.twist(half+i,size-1-i,32-reverse(half+i,5),false); }
        for i in 0..half/2 {
            if size >= 8 { self.combine(half+2*i,half+2*i+1,i&1 != 0); }
        }
        if size == 32 {
            for i in 0..2 {
                for j in 0..2 { self.twist(30-8*j-4*i,17+8*j+4*i,28-16*i+56*j,true); }
                for j in 0..4 { self.combine(16+4*j+i,19+4*j-i,j&1 != 0); }
            }
        }
        if size >= 16 {
            for j in 0..2 {
                for i in 0..size/16 {
                    self.twist(size-size/16-1-i-q*j,half+size/16+i+q*j,24+48*j,true);
                }
            }
            for j in 0..2 {
                for i in 0..e { self.combine(half+q*j+i,half+q-1+q*j-i,j != 0); }
            }
        }
        for i in 0..e { self.twist(size-e-1-i,half+e+i,16,true); }
        for i in 0..half { self.combine(i,size-1-i,false); }
    }

    #[inline(always)]
    fn stages<const N: usize>(&mut self) {
        self.dct_stage(4);
        if N >= 8 { self.dct_stage(8); }
        if N >= 16 { self.dct_stage(16); }
        if N == 32 { self.dct_stage(32); }
    }
}

impl Cosine for Line {
    #[inline(always)]
    fn twist(&mut self, a: usize, b: usize, angle: usize, flip: bool) { self.butterfly(a,b,angle,flip); }
    #[inline(always)]
    fn combine(&mut self, a: usize, b: usize, flip: bool) { self.pair(a,b,flip); }
}

// A valid 8-bit transform stays in signed 16-bit precision. Each
// product is bounded by 32768*16384, so the two products and rounding
// bias fit i32. Latch every failed precision check before continuing.
struct Columns {
    t: [[i32;4];32],
    seen: [u32;4],
}

impl Columns {
    #[inline(always)]
    fn put(&mut self, i: usize, values: [i32;4]) {
        for (bad,x) in self.seen.iter_mut().zip(values) { *bad |= x.wrapping_add(32768) as u32; }
        self.t[i] = values;
    }
}

impl Cosine for Columns {
    #[inline(always)]
    fn twist(&mut self, a: usize, b: usize, angle: usize, flip: bool) {
        let (x,y) = (self.t[a],self.t[b]);
        let (c,s) = (cos(angle) as i32,cos(angle+96) as i32);
        let (a,b) = if flip { (b,a) } else { (a,b) };
        self.put(a,std::array::from_fn(|k|
            x[k].wrapping_mul(c).wrapping_sub(y[k].wrapping_mul(s)).wrapping_add(8192) >> 14));
        self.put(b,std::array::from_fn(|k|
            x[k].wrapping_mul(s).wrapping_add(y[k].wrapping_mul(c)).wrapping_add(8192) >> 14));
    }

    #[inline(always)]
    fn combine(&mut self, a: usize, b: usize, flip: bool) {
        let (a,b) = if flip { (b,a) } else { (a,b) };
        let (x,y) = (self.t[a],self.t[b]);
        self.put(a,std::array::from_fn(|k| x[k].wrapping_add(y[k])));
        self.put(b,std::array::from_fn(|k| x[k].wrapping_sub(y[k])));
    }
}

fn columns<const N: usize>(rows: &mut [[i32;N]]) -> R<()> {
    let mut lane = Columns { t:[[0;4];32],seen:[0;4] };
    let shift = (N.ilog2()+2).min(6);
    for x in (0..N).step_by(4) {
        for i in 0..N {
            lane.t[i].copy_from_slice(&rows[reverse(i,N.ilog2())][x..x+4]);
        }
        lane.stages::<N>();
        require(lane.seen.iter().all(|&v| v < 65536),"VP9 transform exceeds signed precision")?;
        for (row,v) in rows.iter_mut().zip(&lane.t) {
            row[x..x+4].copy_from_slice(&v.map(|s| (s+(1 << (shift-1))) >> shift));
        }
    }
    Ok(())
}

fn inverse_size<const N: usize>(block: &mut [i32], kind: usize, depth: u32, lossless: bool) -> R<()> {
    let mut line = Line { t:[0;32],limit:1 << (depth+7),seen:0 };
    let (rows,_) = block.as_chunks_mut::<N>();
    for row in &mut *rows {
        if row.iter().any(|&v| v != 0) { line.run(row,kind & 2 != 0,lossless,false)?; }
    }
    if depth == 8 && !lossless && kind & 1 == 0 { return columns(rows); }
    for x in 0..N {
        let mut col = std::array::from_fn::<_,N,_>(|y| rows[y][x]);
        line.run(&mut col,kind & 1 != 0,lossless,true)?;
        for (row,v) in rows.iter_mut().zip(col) { row[x] = v; }
    }
    Ok(())
}

pub(super) fn inverse(block: &mut [i32], tx: usize, kind: usize, depth: u32, lossless: bool) -> R<()> {
    match tx {
        0 => inverse_size::<4>(block,kind,depth,lossless),
        1 => inverse_size::<8>(block,kind,depth,lossless),
        2 => inverse_size::<16>(block,kind,depth,lossless),
        3 => inverse_size::<32>(block,kind,depth,lossless),
        _ => Err(invalid("invalid VP9 transform size")),
    }
}

#[cfg(test)]
fn run_line(line: &mut Line, values: &mut [i32], sine: bool, column: bool) -> R<()> {
    match values.len() {
        4 => line.run::<4>(values.try_into().unwrap(),sine,false,column),
        8 => line.run::<8>(values.try_into().unwrap(),sine,false,column),
        16 => line.run::<16>(values.try_into().unwrap(),sine,false,column),
        32 => line.run::<32>(values.try_into().unwrap(),sine,false,column),
        _ => unreachable!(),
    }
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
                let mut line = Line { t:[0;32],limit:32768,seen:0 };
                run_line(&mut line,&mut input,sine,false).unwrap();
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
            let mut line = Line { t:[0;32],limit:32768,seen:0 };
            let mut input = vec![0;size];
            input[0] = dc;
            run_line(&mut line,&mut input,false,false).unwrap();
            input[1..].fill(0);
            run_line(&mut line,&mut input,false,true).unwrap();
            let mut values = vec![0;size*size];
            values[0] = dc;
            inverse(&mut values,tx,0,8,false).unwrap();
            assert_eq!(values[0],self::dc(dc,tx));
            assert!(values.chunks_exact(size).all(|row| row == input));
        }
    }
}

#[test]
fn intermediate_precision_and_dc_limits() {
    for depth in [8,10,12] {
        let limit = 1i64 << (depth+7);
        for v in [-limit-1,-limit,-limit+1,-1,0,1,limit-1,limit,limit+1] {
            let mut line = Line { t:[0;32],limit,seen:0 };
            for x in [-limit,limit-1,v,0] { line.put(0,x); }
            assert_eq!(line.valid(),(-limit..limit).contains(&v));
            if !line.valid() { continue; }
            for tx in 0..4 {
                // Exercise the full stages independently of both DC shortcuts.
                let mut expected = v;
                for _ in 0..2 {
                    line.t = [0;32];
                    line.t[0] = expected;
                    for stage in 0..=tx { line.dct_stage(4 << stage); }
                    expected = line.t[0];
                    assert!(line.t[..4 << tx].iter().all(|&x| x == expected));
                }
                assert!(line.valid());
                let shift = (tx+4).min(6);
                let value = ((expected+(1 << (shift-1))) >> shift) as i32;
                assert_eq!(dc(v as i32,tx),value);
                let mut block = vec![0;16 << (2*tx)];
                block[0] = v as i32;
                inverse(&mut block,tx,0,depth,false).unwrap();
                assert!(block.iter().all(|&x| x == value));
            }
        }
    }
}

#[test]
fn column_groups_preserve_values_and_intermediate_errors() {
    fn compare<const N:usize>() {
        let mut seed = 909u32;
        for n in 0..240 {
            let mut rows = [[0i32;N];N];
            for x in rows.iter_mut().flatten() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *x = (seed as i16 as i32) >> (n%16);
            }
            let mut actual = rows;
            let result = columns(&mut actual);
            let mut line = Line { t:[0;32],limit:32768,seen:0 };
            let reference: R<()> = (0..N).try_for_each(|x| {
                let mut col = rows.map(|row| row[x]);
                line.run(&mut col,false,false,true)?;
                for (row,s) in rows.iter_mut().zip(col) { row[x] = s; }
                Ok(())
            });
            assert_eq!(reference.is_ok(),result.is_ok());
            if result.is_ok() { assert_eq!(actual,rows); }
        }
    }
    compare::<4>();
    compare::<8>();
    compare::<16>();
    compare::<32>();
}
