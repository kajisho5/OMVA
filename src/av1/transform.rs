//! Dequantization (§7.12) and separable inverse transforms (§7.13).

use super::*;
use quant::*;
use tables::*;

#[inline(always)]
fn cosine(a: usize) -> i64 {
    let a = a & 255;
    let i = a.min(256-a);
    if i <= 64 { COS128_LOOKUP[i] as i64 } else { -(COS128_LOOKUP[128-i] as i64) }
}

fn round(v: i64) -> i32 { ((v+2048) >> 12) as i32 }

#[inline(always)]
fn rotate(t: &mut [i32], a: usize, b: usize, angle: usize, flip: bool, limit: i32) -> R<()> {
    let (x,y) = (t[a] as i64,t[b] as i64);
    if x == 0 && y == 0 { return Ok(()); }
    let (c,s) = (cosine(angle),cosine(angle+192));
    let u = round(x*c-y*s);
    let v = round(x*s+y*c);
    require((-limit..limit).contains(&u) && (-limit..limit).contains(&v), "AV1 butterfly exceeds precision")?;
    (t[a],t[b]) = if flip { (v,u) } else { (u,v) };
    Ok(())
}

#[inline(always)]
fn add(t: &mut [i32], a: usize, b: usize, limit: i32) {
    let (x,y) = (t[a],t[b]);
    t[a] = (x+y).clamp(-limit,limit-1);
    t[b] = (x-y).clamp(-limit,limit-1);
}

#[inline(always)]
fn reverse(i: usize, n: usize) -> usize {
    (i.reverse_bits() >> (usize::BITS-1-n.ilog2())) >> 1
}

fn dct(t: &mut [i32], limit: i32) -> R<()> {
    // Bit reversal keeps DC in slot zero. With no AC terms the first
    // butterfly gives two equal values. All later stages just copy them.
    if t[1..].iter().all(|v| *v == 0) {
        let dc = round(t[0] as i64*cosine(32));
        require((-limit..limit).contains(&dc), "AV1 butterfly exceeds precision")?;
        t.fill(dc);
        return Ok(());
    }
    match t.len() {
        4 => stages::<4>(t,limit), 8 => stages::<8>(t,limit),
        16 => stages::<16>(t,limit), 32 => stages::<32>(t,limit),
        64 => stages::<64>(t,limit),
        _ => Err(invalid("invalid AV1 DCT length")),
    }
}

// Fixed lengths let the compiler fold the permutation, angles and
// butterfly indices without keeping a second transform implementation.
fn stages<const N: usize>(t: &mut [i32], limit: i32) -> R<()> {
    let t = &mut t[..N];
    let n = N;
    for i in 0..n {
        let j = reverse(i,n);
        if i < j { t.swap(i,j); }
    }
    rotate(t,0,1,32,true,limit)?;
    rotate(t,2,3,48,false,limit)?;
    add(t,0,3,limit);
    add(t,1,2,limit);
    // After bit reversal, the first half is a complete smaller DCT.
    // Its butterflies and those of the second half are independent
    // until the final sums and differences at each length.
    if N >= 8 { stage::<4>(t,limit)?; }
    if N >= 16 { stage::<8>(t,limit)?; }
    if N >= 32 { stage::<16>(t,limit)?; }
    if N >= 64 { stage::<32>(t,limit)?; }
    Ok(())
}

fn stage<const M: usize>(t: &mut [i32], limit: i32) -> R<()> {
    let m = M;
    let t = &mut t[..2*m];
    for i in 0..m/2 {
        let angle = 64-(32/m)*(1+4*reverse(i,m/2));
        rotate(t,m+i,2*m-1-i,angle,false,limit)?;
    }
    let mut k = 2;
    while k < m {
        for g in 0..m/k {
            for j in 0..k/2 {
                let a = m+g*k+j;
                let b = m+g*k+k-1-j;
                if g & 1 == 0 { add(t,a,b,limit); } else { add(t,b,a,limit); }
            }
        }
        let groups = (m/(4*k)).max(1);
        for g in 0..groups {
            let base = 64-(64*k/m)*(1+4*reverse(g,groups));
            for j in 0..k.min(m/4) {
                let a = m+k/2+2*k*g+j;
                rotate(t,3*m-1-a,a,base+64*(j/(k/2)),true,limit)?;
            }
        }
        k *= 2;
    }
    for i in 0..m { add(t,i,2*m-1-i,limit); }
    Ok(())
}

fn adst(t: &mut [i32], limit: i32) -> R<()> {
    let n = t.len();
    if n == 4 {
        let (a,b,c,d) = (t[0] as i64,t[1] as i64,t[2] as i64,t[3] as i64);
        let x = 1321*a+3803*c+2482*d;
        let y = 2482*a-1321*c-3803*d;
        let z = 3344*b;
        let values = [x+z,y+z,3344*(a-c+d),x+y-z];
        let bound = limit as i64;
        require((-bound..bound).contains(&(a-c+d)) &&
            values.iter().all(|&v| (-bound*4096..bound*4096).contains(&v)), "AV1 ADST4 exceeds precision")?;
        t.copy_from_slice(&values.map(round));
        return Ok(());
    }
    require(n == 8 || n == 16,"invalid AV1 ADST length")?;
    let mut old = [0;16];
    old[..n].copy_from_slice(t);
    for i in 0..n/2 {
        t[2*i] = old[n-1-2*i];
        t[2*i+1] = old[2*i];
        rotate(t,2*i,2*i+1,64-(32/n)*(1+4*i),true,limit)?;
    }
    let mut step = n/2;
    while step >= 2 {
        for start in (0..n).step_by(2*step) {
            for j in 0..step { add(t,start+j,start+step+j,limit); }
            let o = start+step;
            if step == 8 {
                for j in 0..2 {
                    rotate(t,o+2*j,o+2*j+1,56-32*j,true,limit)?;
                    rotate(t,o+5+2*j,o+4+2*j,8+32*j,true,limit)?;
                }
            } else if step == 4 {
                rotate(t,o,o+1,48,true,limit)?;
                rotate(t,o+3,o+2,16,true,limit)?;
            } else {
                rotate(t,o,o+1,32,true,limit)?;
            }
        }
        step /= 2;
    }
    old[..n].copy_from_slice(t);
    for (i,v) in t.iter_mut().enumerate() {
        let x = old[reverse(i ^ (i >> 1),n)];
        *v = if i & 1 == 0 { x } else { -x };
    }
    Ok(())
}

fn line(t: &mut [i32], kind: usize, vertical: bool, limit: i32, lossless: bool) -> R<()> {
    if lossless {
        let shift = if vertical { 0 } else { 2 };
        let a = (t[0] >> shift)+(t[1] >> shift);
        let d = (t[2] >> shift)-(t[3] >> shift);
        let e = (a-d) >> 1;
        let b = e-(t[3] >> shift);
        let c = e-(t[1] >> shift);
        t.copy_from_slice(&[a-b,b,c,d+c]);
        return Ok(());
    }
    let (dct_axis,sine_axis,flip) = if vertical {
        (matches!(kind,0|2|5|10),matches!(kind,1|3|4|6|7|8|12|14),matches!(kind,4|6|8|14))
    } else {
        (matches!(kind,0|1|4|11),matches!(kind,2|3|5|6|7|8|13|15),matches!(kind,5|6|7|15))
    };
    if dct_axis { dct(t,limit)?; }
    else if sine_axis {
        adst(t,limit)?;
        if flip { t.reverse(); }
    } else {
        let scale = match t.len() {
            4 => 5793, 8 => 8192, 16 => 11586, 32 => 16384,
            _ => return Err(invalid("invalid AV1 identity transform length")),
        };
        for v in t { *v = round(*v as i64*scale); }
    }
    Ok(())
}

#[cfg(test)]
fn inverse(coeff: &[i32], tx: usize, kind: usize, depth: u32, q: i32,
           offsets: [i32;2], qm: u32, chroma: bool, lossless: bool) -> R<Vec<i32>> {
    let mut out = vec![0;TX_WIDTH[tx]*TX_HEIGHT[tx]];
    inverse_into(&mut out,coeff,tx,kind,depth,q,offsets,qm,chroma,lossless)?;
    Ok(out)
}

pub(super) fn inverse_into(out: &mut [i32], coeff: &[i32], tx: usize, kind: usize, depth: u32, q: i32,
                      offsets: [i32;2], qm: u32, chroma: bool, lossless: bool) -> R<()> {
    let (w,h) = (TX_WIDTH[tx],TX_HEIGHT[tx]);
    require(!lossless || tx == 0, "AV1 lossless transform larger than 4x4")?;
    let divisor = match w*h { 512 | 1024 => 2, 2048 | 4096 => 4, _ => 1 };
    let d = (depth as usize-8)/2;
    let dc = DC_QLOOKUP[d][(q+offsets[0]).clamp(0,255) as usize];
    let ac = AC_QLOOKUP[d][(q+offsets[1]).clamp(0,255) as usize];
    let row_limit = 1 << (depth+7);
    let col_limit = 1 << (depth+5).max(15);
    let row_shift = if lossless { 0 } else { TRANSFORM_ROW_SHIFT[tx] };
    let rect = w == 2*h || h == 2*w;
    // §7.13.3. A DC-only 2D cosine transform has one nonzero
    // row and identical columns. Preserve both rounding points and
    // the intervening clip even for rectangular transforms.
    if !lossless && kind==0 && coeff.len()==1 {
        let scale = if qm<15 {
            let matrix = &QUANTIZER_MATRIX[qm as usize][chroma as usize];
            (dc*matrix[QM_OFFSET[tx]] as i32+16) >> 5
        } else { dc };
        let v = coeff[0];
        let mag = ((v as i64*scale as i64).abs() & 0xffffff) as i32 / divisor;
        let val = (mag*v.signum()).clamp(-row_limit,row_limit-1);
        let horizontal = if rect { round(val as i64*2896) } else { val };
        let row = round(horizontal as i64*cosine(32));
        let col = ((row+((1 << row_shift) >> 1)) >> row_shift).clamp(-col_limit,col_limit-1);
        out.fill((round(col as i64*cosine(32))+8) >> 4);
        return Ok(());
    }
    out.fill(0);
    let mut rows = 0;
    for (i,&v) in coeff.iter().enumerate() {
        if v == 0 { continue; }
        let mut scale = if i == 0 { dc } else { ac };
        if qm < 15 && !lossless && kind < 9 {
            let matrix = &QUANTIZER_MATRIX[qm as usize][chroma as usize];
            scale = (scale*matrix[QM_OFFSET[tx]+i] as i32+16) >> 5;
        }
        let mag = ((v as i64*scale as i64).abs() & 0xffffff) as i32 / divisor;
        let val = (mag*v.signum()).clamp(-row_limit,row_limit-1);
        rows = i/w.min(32)+1;
        out[(rows-1)*w+i%w.min(32)] = if rect { round(val as i64*2896) } else { val };
    }
    // A zero row stays zero under every basis. For vertical DCT a
    // single populated row is the DC input of every column.
    for row in out.chunks_exact_mut(w).take(rows) {
        line(row,kind,false,row_limit,lossless)?;
        for v in row {
            *v = ((*v+((1 << row_shift) >> 1)) >> row_shift).clamp(-col_limit,col_limit-1);
        }
    }
    if rows<=1 && matches!(kind,0|2|5|10) && !lossless {
        for v in &mut out[..w] { *v = (round(*v as i64*cosine(32))+8) >> 4; }
        for y in 1..h { out.copy_within(..w,y*w); }
        return Ok(());
    }
    let mut col = [0;64];
    for x in 0..w {
        for y in 0..h { col[y] = out[y*w+x]; }
        line(&mut col[..h],kind,true,col_limit,lossless)?;
        for y in 0..h {
            if lossless { require((-1 << depth..1 << depth).contains(&col[y]), "AV1 lossless residual exceeds precision")?; }
            out[y*w+x] = if lossless { col[y] } else { (col[y]+8) >> 4 };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{cos_pi,sin_pi};

    #[test]
    fn each_frequency_against_real_transforms() {
        for n in [4,8,16,32,64] {
            for mode in [0,2,5,9] {
                if mode != 0 && (n > 32 || (mode != 9 && n > 16)) { continue; }
                for k in 0..n {
                    let mut t = vec![0;n];
                    t[k] = 4096;
                    line(&mut t,mode,false,524288,false).unwrap();
                    for (i,&v) in t.iter().enumerate() {
                        let x = if mode == 5 { n-1-i } else { i };
                        let expected = match mode {
                            0 if k == 0 => 0.5f64.sqrt(),
                            0 => cos_pi(((2*x+1)*k) as f64/(2*n) as f64),
                            9 if x == k => (n as f64/2.0).sqrt(),
                            9 => 0.0,
                            _ if n == 4 => (8.0f64/9.0).sqrt()*sin_pi(((x+1)*(2*k+1)) as f64/9.0),
                            _ => sin_pi(((2*x+1)*(2*k+1)) as f64/(4*n) as f64),
                        };
                        assert!((v as f64-4096.0*expected).abs() <= 5.0,"n={n} mode={mode} k={k} x={x} value={v}");
                    }
                }
            }
        }
    }

    #[test]
    fn lossless_walsh_and_rectangular_dc() {
        let mut input = [0;16];
        input[0] = 16;
        assert_eq!(inverse(&input,0,0,8,0,[0,0],15,false,true).unwrap(),[4;16]);
        for tx in 0..19 {
            let residual = inverse(&[64],tx,0,8,0,[0,0],15,false,false).unwrap();
            assert_eq!(residual.len(),TX_WIDTH[tx]*TX_HEIGHT[tx]);
            assert!(residual.iter().all(|&x| x == residual[0] && x > 0));
        }
    }

    #[test]
    fn one_coefficient_matches_the_padded_rectangle() {
        for depth in [8,10,12] {
            for tx in 0..19 {
                for qm in [2,15] {
                    for dc in [-65535,-67,-1,1,27,8192] {
                        let mut full = vec![0;TX_WIDTH[tx].min(32)*TX_HEIGHT[tx].min(32)];
                        full[0] = dc;
                        let apply = |c: &[i32]| inverse(c,tx,0,depth,121,[-4,7],qm,true,false).unwrap();
                        assert_eq!(apply(&[dc]),apply(&full));
                    }
                }
            }
        }
    }
}
