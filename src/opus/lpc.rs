//! RFC 6716 §4.2.7.5. Fixed-point spectral reconstruction.
use super::tables::*;

pub(super) fn frequencies(wide: bool, first: usize, indices: &[i32;16]) -> [i32;16] {
    let (cb,predict,step) = if wide { (LSF16,PRED16,9830) } else { (LSF10,PRED10,11796) };
    let cb = cb[first];
    let mut n = [0;16];
    let mut res = 0;
    for k in (0..cb.len()).rev() {
        let x = indices[k];
        if k+1<cb.len() { res = (res*PRED[predict[first][k]][k]) >> 8; }
        res += (((x<<10)-x.signum()*102)*step) >> 16;
        let low = if k==0 { 0 } else { cb[k-1] };
        let high = cb.get(k+1).copied().unwrap_or(256);
        let square = (1024/(cb[k]-low)+1024/(high-cb[k]))<<16;
        let i = 32-square.leading_zeros();
        let fraction = (square>>(i-8)) & 127;
        let y = (if i&1==1 { 32768 } else { 46214 }) >> ((32-i)>>1);
        let w = y+((213*fraction*y)>>16);
        n[k] = ((cb[k]<<7)+(res<<14)/w).clamp(0,32767);
    }
    stabilize(&mut n[..cb.len()],SPACING[usize::from(wide)]);
    n
}

fn stabilize(n: &mut [i32], spacing: &[i32]) {
    let d = n.len();
    for _ in 0..20 {
        let mut at = 0;
        let mut worst = 0;
        let mut low = 0;
        for (i,&step) in spacing.iter().enumerate() {
            let high = n.get(i).copied().unwrap_or(32768);
            let diff = high-low-step;
            if diff<worst { at=i; worst=diff; }
            low = high;
        }
        if worst==0 { return; }
        if at==0 { n[0]=spacing[0]; }
        else if at==d { n[d-1]=32768-spacing[d]; }
        else {
            let half = spacing[at]>>1;
            let min = half+spacing[..at].iter().sum::<i32>();
            let max = 32768-half-spacing[at+1..].iter().sum::<i32>();
            n[at-1] = ((n[at-1]+n[at]+1)>>1).clamp(min,max)-half;
            n[at] = n[at-1]+spacing[at];
        }
    }
    n.sort_unstable();
    let mut low = 0;
    for i in 0..d {
        n[i] = n[i].max(low+spacing[i]);
        low = n[i];
    }
    let mut high = 32768;
    for i in (0..d).rev() {
        n[i] = n[i].min(high-spacing[i+1]);
        high = n[i];
    }
}

fn polynomial(c: &[i64]) -> [i64;9] {
    let mut p = [0;9];
    p[0] = 65536;
    for (k,&x) in c.iter().step_by(2).enumerate() {
        if k>0 { p[k+1] = p[k-1]; }
        for j in (1..=k+1).rev() {
            let prev = if j<2 { 0 } else { p[j-2] };
            p[j] += prev - ((x*p[j-1]+32768)>>16);
        }
    }
    p
}

fn expand(a: &mut [i64], scale: i64) {
    let mut s = scale;
    for x in a {
        *x = (*x*s)>>16;
        s = (s*scale+32768)>>16;
    }
}

fn stable(a: &[i64]) -> bool {
    if a.iter().sum::<i64>()>4096 { return false; }
    let mut row = [0;16];
    for (v,&x) in row.iter_mut().zip(a) { *v=x<<12; }
    let mut inverse = 1i64<<30;
    for k in (0..a.len()).rev() {
        if row[k].abs()>16773022 { return false; }
        let rc = -row[k]<<7;
        let div = (1<<30)-((rc*rc)>>32);
        inverse = ((inverse*div)>>32)<<2;
        if inverse<107374 { return false; }
        let bits = 64-div.leading_zeros();
        let inv = ((1<<29)-1)/(div>>(bits-15));
        let err = (1<<29)-(((div<<(31-bits))*inv)>>16);
        let gain = (inv<<16)+((err*inv)>>13);
        let prev = row;
        for j in 0..k {
            let num = prev[j]-((prev[k-j-1]*rc+(1<<30))>>31);
            let value = (i128::from(num)*i128::from(gain)+(1i128<<(bits-1)))>>bits;
            let Ok(v) = i32::try_from(value) else { return false; };
            row[j] = i64::from(v);
        }
    }
    true
}

pub(super) fn coefficients(n: &[i32;16], wide: bool) -> [f64;16] {
    let order = ORDER[usize::from(wide)];
    let d = order.len();
    let mut c = [0;16];
    for (&x,&dest) in n.iter().zip(order) {
        let i = (x>>8) as usize;
        c[dest] = i64::from((COS[i]*256+(COS[i+1]-COS[i])*(x&255)+4)>>3);
    }
    let p = polynomial(&c[..d]);
    let q = polynomial(&c[1..d]);
    let mut a = [0;16];
    for i in 0..d/2 {
        let even = p[i+1]+p[i];
        let odd = q[i+1]-q[i];
        a[i] = -even-odd;
        a[d-1-i] = odd-even;
    }
    for i in 0..10 {
        let k = (0..d).min_by_key(|&k| -a[k].abs()).unwrap();
        let peak = ((a[k].abs()+16)>>5).min(163838);
        if peak<=32767 { break; }
        let chirp = 65470-(((peak-32767)<<14)/((peak*(k as i64+1))>>2));
        expand(&mut a[..d],chirp);
        if i==9 { for x in &mut a { *x = ((*x+16)>>5).clamp(-32768,32767)<<5; } }
    }
    for i in 0..16 {
        let q12 = a.map(|v| (v+16)>>5);
        if stable(&q12[..d]) { return q12.map(|v| v as f64/4096.0); }
        expand(&mut a[..d],65536-(2<<i));
    }
    [0.0;16]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmodified_codebooks() {
        for wide in [false,true] {
            let list = if wide { LSF16 } else { LSF10 };
            assert_eq!(list.len(),32);
            for (i,row) in list.iter().enumerate() {
                assert!(row.windows(2).all(|v| v[0]<v[1]));
                let n = frequencies(wide,i,&[0;16]);
                for (&v,&expected) in n.iter().zip(*row) { assert_eq!(v,expected<<7); }
            }
        }
        assert_eq!(COS.len(),129);
        assert!(COS.iter().zip(COS.iter().rev()).all(|(a,b)| *a == -*b));
    }

    #[test]
    fn gaps_and_gain() {
        let mut n = [32000,0,10,2,5,4,3,2,1,0];
        stabilize(&mut n,SPACING[0]);
        let mut prev = 0;
        for (&x,&gap) in n.iter().chain([32768].iter()).zip(SPACING[0]) {
            assert!(x-prev>=gap);
            prev = x;
        }
        assert!(stable(&[2048,0]));
        assert!(!stable(&[-4096,0]));
        assert!(!stable(&[-4095]));
        assert_eq!(polynomial(&[65536])[1],-65536);
        assert!(!stable(&[3000,2000]));
        assert_eq!(polynomial(&[65536,0,-65536])[..3],[65536,0,65536]);
    }
}
