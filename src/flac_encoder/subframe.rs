//! FLAC subframes, RFC 9639 §9.2. The caller includes the side
//! channel's extra bit in depth. Each block contains 1..=4096 samples.

use super::{rice, Bits};

const MAX_ORDER: usize = 12; // Streamable subset, including rates up to 48 kHz.

#[derive(Default,Clone,Copy)]
struct Predictor {
    order: usize,
    coeff: [i16;MAX_ORDER],
    shift: u8,
    precision: u8, // Zero for fixed predictors.
}

impl Predictor {
    fn overhead(self, depth: u8) -> usize {
        let warmup = self.order * depth as usize;
        if self.precision == 0 { warmup } else { warmup + 9 + self.order*self.precision as usize }
    }

    #[inline(always)]
    fn predict(&self, previous: &[i64]) -> i64 {
        // Even 12 products of signed 15-bit coefficients and 33-bit
        // side-channel samples need fewer than 52 magnitude bits.
        let mut sum = 0i64;
        for (&coef,&sample) in self.coeff.iter().zip(previous.iter().rev()) {
            // The above bound makes the modular and signed sums identical.
            sum = sum.wrapping_add(i64::from(coef).wrapping_mul(sample));
        }
        sum >> self.shift
    }

    fn residual<const N: usize>(&self, data: &[i64], work: &mut [i64]) {
        for (out,window) in work.iter_mut().zip(data.array_windows::<N>()) {
            *out = window[N-1] - self.predict(&window[..N-1]);
        }
    }
}

struct Candidate {
    score: u64,
    model: Predictor,
    residual: Vec<i32>,
}

impl Candidate {
    fn consider(&mut self, model: Predictor, depth: u8, residual: &[i64]) {
        // Estimate Rice cost locally so that a loud transient in one
        // partition does not dominate the choice for an entire block.
        let block = residual.len()+model.order;
        let chunk = if block.is_multiple_of(128) { 128 } else { block };
        let mut score = model.overhead(depth) as u64;
        for part in residual.rchunks(chunk) {
            let mut sum = 0u64;
            for &value in part {
                // §9.2.7.3 excludes i32::MIN as well as larger magnitudes.
                if value.unsigned_abs() > i32::MAX as u64 { return; }
                // At most 4096 unsigned 32-bit terms, so the total fits in 44 bits.
                sum = sum.wrapping_add(u64::from(((value << 1) ^ (value >> 63)) as u32));
            }
            if sum != 0 {
                let n = part.len() as u64;
                let k = (sum/n).max(1).ilog2().min(30);
                score += n*u64::from(k+1) + (sum >> k);
            }
            if score >= self.score { return; }
        }
        self.score = score;
        self.model = model;
        self.residual.clear();
        self.residual.extend(residual.iter().map(|&r| r as i32));
    }
}

// The residual of each successive fixed predictor is the first
// difference of the previous order's residual (Table 20).
fn fixed(data: &[i64], depth: u8, best: &mut Candidate, work: &mut [i64]) {
    work.copy_from_slice(data);
    for order in 0..data.len().min(5) {
        let len = data.len()-order;
        if order != 0 {
            for i in 0..len { work[i] = work[i+1]-work[i]; }
        }
        best.consider(Predictor { order, ..Predictor::default() },depth,&work[..len]);
    }
}

const SCALE: i128 = 1 << 28;

fn quantize(weights: &[i128]) -> Option<Predictor> {
    // Choose the largest nonnegative shift that fits the signed 15-bit
    // coefficients. Carry rounding error forward to preserve their sum.
    for shift in (0..=15).rev() {
        let mut model = Predictor { order:weights.len(), shift, precision:2, ..Predictor::default() };
        let mut carry = 0;
        let mut valid = true;
        for (coef,&weight) in model.coeff.iter_mut().zip(weights) {
            let exact = (weight << shift)+carry;
            let q = (exact+SCALE/2) >> 28;
            if !(-16384..=16383).contains(&q) {
                valid = false;
                break;
            }
            carry = exact-q*SCALE;
            *coef = q as i16;
            let magnitude = if *coef < 0 { !*coef } else { *coef };
            let bits = 17-magnitude.leading_zeros() as u8;
            model.precision = model.precision.max(bits);
        }
        if valid { return Some(model); }
    }
    None
}

fn linear(data: &[i64], depth: u8, best: &mut Candidate, work: &mut [i64]) {
    // Scale to 20 magnitude bits and taper the edges before estimating
    // autocorrelation. A sum of 4096 such products fits comfortably in i64.
    let peak = data.iter().map(|v| v.abs()).max().unwrap_or(0);
    if peak == 0 { return; }
    let n = data.len();
    let edge = (n/8).clamp(1,128);
    for (i,&x) in data.iter().enumerate() {
        let weight = (i+1).min(n-i);
        let scaled = (x << 20)/peak;
        work[i] = if weight >= edge { scaled } else { scaled * weight as i64 / edge as i64 };
    }
    let mut corr = [0i128;MAX_ORDER+1];
    for (lag,value) in corr.iter_mut().enumerate() {
        let sum: i64 = work[lag..].iter().zip(work.iter())
            .map(|(&a,&b)| i64::from(a as i32)*i64::from(b as i32)).fold(0,i64::wrapping_add);
        *value = i128::from(sum);
    }

    // Levinson-Durbin recursion with 28 fractional bits. Restrict each
    // reflection to magnitude below one, so each update can at most
    // double the sum of absolute weights plus one.
    let mut error = corr[0];
    let mut a = [0i128;MAX_ORDER];
    for order in 1..=MAX_ORDER {
        if error <= 0 { break; }
        let mut numerator = corr[order]*SCALE;
        for j in 0..order-1 { numerator -= a[j]*corr[order-1-j]; }
        let reflection = numerator/error;
        if reflection.abs() >= SCALE { break; }
        let old = a;
        for j in 0..order-1 { a[j] -= (reflection*old[order-2-j]) >> 28; }
        a[order-1] = reflection;
        error -= (error*reflection*reflection) >> 56;

        if !matches!(order,2|4|8|12) { continue; }
        let Some(model) = quantize(&a[..order]) else { continue; };
        if model.overhead(depth) as u64 >= best.score { continue; }
        match order {
            2 => model.residual::<3>(data,work),
            4 => model.residual::<5>(data,work),
            8 => model.residual::<9>(data,work),
            _ => model.residual::<13>(data,work),
        }
        best.consider(model,depth,&work[..n-order]);
    }
}

fn header(bits: &mut Bits, kind: u8, wasted: u8) {
    bits.put(u64::from((kind << 1) | u8::from(wasted != 0)),8);
    if wasted != 0 {
        bits.zeros(usize::from(wasted-1));
        bits.put(1,1);
    }
}

pub(super) fn encode(samples: &[i64], depth: u8) -> Bits {
    let mut out = Bits::default();
    if samples.iter().all(|&v| v == samples[0]) {
        header(&mut out,0,0);
        out.put(samples[0] as u64,depth);
        return out;
    }
    let used = samples.iter().fold(0,|acc,&x| acc | x);
    let wasted = (used.trailing_zeros() as u8).min(depth-1);
    let depth = depth-wasted;
    let reduced;
    let data = if wasted == 0 { samples } else {
        reduced = samples.iter().map(|&x| x >> wasted).collect::<Vec<_>>();
        &reduced
    };
    let mut best = Candidate { score:u64::MAX, model:Predictor::default(), residual:Vec::new() };
    let mut work = vec![0;data.len()];
    fixed(data,depth,&mut best,&mut work);
    if data.len() >= 64 && best.score > (data.len()/4) as u64 {
        linear(data,depth,&mut best,&mut work);
    }

    // Only partition the most promising residual. Compare its actual
    // bit count with verbatim, including warm-up and coefficient fields.
    if !best.residual.is_empty() {
        let model = best.model;
        let rice = rice::encode(&best.residual,model.order);
        if model.overhead(depth)+rice.len() < data.len()*depth as usize {
            let kind = if model.precision == 0 { 8 } else { 31 };
            header(&mut out,kind+model.order as u8,wasted);
            for &x in &data[..model.order] { out.put(x as u64,depth); }
            if model.precision != 0 {
                out.put(u64::from(model.precision-1),4);
                out.put(u64::from(model.shift),5);
                for &c in &model.coeff[..model.order] { out.put(c as u64,model.precision); }
            }
            out.append(&rice);
            return out;
        }
    }
    header(&mut out,1,wasted);
    for &x in data { out.put(x as u64,depth); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_constant_and_wasted_samples() {
        let value = encode(&[-42;128],16);
        assert_eq!(value.len(),24);
        assert_eq!(value.bytes,[0,255,214]);
        // Two 8-bit samples with two unused low bits. Verbatim header
        // 00000011, unary 01, then signed six-bit samples -1 and 2.
        let data = encode(&[-4,8],8);
        assert_eq!(data.len(),22);
        assert_eq!(data.bytes,[3,127,8]);
        let side = encode(&[0,-(1i64<<32)],33);
        assert_eq!(side.len(),42);
        assert_eq!(side.bytes,[3,0,0,0,1,64]);
    }

    #[test]
    fn finite_differences_and_warmup_order() {
        let cubic: Vec<i64> = (0..96).map(|i| i*i*i-2*i+5).collect();
        let data = encode(&cubic,22);
        // Four unencoded warm-up samples. Fourth differences vanish.
        assert_eq!(data.bytes[0],(8+4)<<1);
        assert!(data.len() < 160);
    }

    #[test]
    fn out_of_range_residuals_use_verbatim() {
        // The first sample is forbidden as an order-zero residual.
        // The first difference is outside the allowed range as well.
        let data = encode(&[-2147483648,1],32);
        assert_eq!(data.bytes,[2,128,0,0,0,0,0,0,1]);
        let side = encode(&[-4294967295,4294967295],33);
        assert_eq!(side.bytes[0],2);
        assert_eq!(side.len(),74);
    }

    #[test]
    fn lpc_logical_order_and_shift() {
        let coeff = quantize(&[SCALE/2,-SCALE/4]).unwrap();
        // The first coefficient applies to the most recent sample.
        assert_eq!(coeff.predict(&[20,4]),-3);
        assert_eq!(coeff.predict(&[3,1]),-1);
        let periodic: Vec<i64> = [0,12345,0,-12345].repeat(512);
        let bits = encode(&periodic,16);
        assert!(bits.bytes[0] >> 1 >= 32);
        assert!(bits.len() < periodic.len()*8);
    }
}
