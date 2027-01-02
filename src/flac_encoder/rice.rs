//! Partitioned residuals (RFC 9639 §9.2.7).
use super::Bits;

fn fold(x: i32) -> u32 {
    ((x as u32) << 1) ^ ((x >> 31) as u32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Code {
    Rice(u8),
    Escape(u8),
}

// Even a valid block could take more than 2^32 bits with the wrong k.
// Costs exclude the parameter field, which is shared by all choices.
#[derive(Default)]
struct Stats {
    samples: u64,
    width: u8,
    unary: [u64; 31],
}

impl Stats {
    fn add(&mut self, x: u32) {
        self.samples += 1;
        let width = (32 - x.leading_zeros()) as u8;
        self.width = self.width.max(width);
        // Higher Rice parameters contribute no unary zeros.
        for (k, cost) in self.unary[..usize::from(width.min(31))].iter_mut().enumerate() {
            *cost += u64::from(x >> k);
        }
    }

    fn merge(&mut self, other: &Self) {
        self.samples += other.samples;
        self.width = self.width.max(other.width);
        for (a, b) in self.unary[..usize::from(other.width.min(31))].iter_mut().zip(&other.unary) {
            *a += b;
        }
    }

    fn choose(&self) -> [(u64, Code); 2] {
        let mut best = (u64::MAX, Code::Rice(0));
        // Raising k by one costs a bit per sample but saves
        // sum(ceil((x >> k) / 2)) unary bits. Once the saving is no
        // larger than the sample count it can only get smaller.
        let mut short = best;
        for (k, unary) in self.unary.iter().enumerate() {
            let cost = unary + self.samples * (k as u64 + 1);
            if cost >= best.0 {
                break;
            }
            best = (cost, Code::Rice(k as u8));
            if k <= 14 {
                short = best;
            }
        }
        // The folded bit length also gives the smallest signed width.
        let mut choices = [short, best];
        if self.width <= 31 {
            let raw = 5 + self.samples * u64::from(self.width);
            for choice in &mut choices {
                if raw < choice.0 {
                    *choice = (raw, Code::Escape(self.width));
                }
            }
        }
        choices
    }
}

fn emit(bits: &mut Bits, samples: &[i32], param: u8, code: Code) {
    match code {
        Code::Rice(k) => {
            bits.put(u64::from(k), param);
            let marker = 1u64 << k;
            for &x in samples {
                let value = fold(x);
                bits.zeros((value >> k) as usize);
                bits.put(marker | (u64::from(value) & (marker - 1)), k + 1);
            }
        }
        Code::Escape(width) => {
            bits.put((1 << param) - 1, param);
            bits.put(u64::from(width), 5);
            if width != 0 {
                for &x in samples {
                    bits.put(x as u64, width);
                }
            }
        }
    }
}

pub(super) fn encode(residual: &[i32], order: usize) -> Bits {
    let block = residual.len() + order;
    // Section 7 limits the partition order to eight in streamable files.
    let mut power = block.trailing_zeros().min(8);
    while power != 0 && block >> power <= order {
        power -= 1;
    }
    let mut stats = Vec::with_capacity(1 << power);
    let mut start = 0;
    for i in 1..=1 << power {
        let end = i * (block >> power) - order;
        let mut part = Stats::default();
        for &x in &residual[start..end] {
            part.add(fold(x));
        }
        stats.push(part);
        start = end;
    }

    // Merge pairs to reuse quotient sums at every coarser partition order.
    // The choice between 4 and 5 parameter bits applies to the whole block.
    let mut best = (u64::MAX, 0, 0);
    let mut codes = Vec::new();
    let mut options = Vec::with_capacity(stats.len());
    for p in (0..=power).rev() {
        options.clear();
        options.extend(stats.iter().map(Stats::choose));
        for (method, param) in [4, 5u8].into_iter().enumerate() {
            let cost = options.iter().map(|pair| pair[method].0 + u64::from(param)).sum::<u64>();
            if (cost, p, param) < best {
                best = (cost, p, param);
                codes.clear();
                codes.extend(options.iter().map(|pair| pair[method].1));
            }
        }
        for i in 0..stats.len()/2 {
            let (left, right) = stats.split_at_mut(2*i + 1);
            left[2*i].merge(&right[0]);
            left.swap(i, 2*i);
        }
        stats.truncate(stats.len()/2);
    }

    let (cost, p, param) = best;
    let mut bits = Bits::default();
    bits.put(u64::from(param - 4), 2);
    bits.put(u64::from(p), 4);
    let mut start = 0;
    for (i, code) in codes.into_iter().enumerate() {
        let end = (i + 1) * (block >> p) - order;
        emit(&mut bits, &residual[start..end], param, code);
        start = end;
    }
    debug_assert_eq!(bits.len() as u64, cost + 6);
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_msb_first() {
        let mut b = Bits::default();
        emit(&mut b, &[19], 4, Code::Rice(3));
        // RFC 9639 §9.2.7.2 gives 00001110 for folded value 38.
        assert_eq!((b.len(), b.bytes), (12, vec![0x30, 0xe0]));
        let mut b = Bits::default();
        emit(&mut b, &[-1, 1, -2], 4, Code::Rice(1));
        assert_eq!((b.len(), b.bytes), (12, vec![0x1d, 0x30]));
        let mut b = Bits::default();
        emit(&mut b, &[3, -4, -1], 4, Code::Escape(3));
        assert_eq!((b.len(), b.bytes), (18, vec![0xf1, 0xb9, 0xc0]));
    }

    #[test]
    fn zero_width_and_full_range() {
        let b = encode(&[0; 4092], 4);
        assert_eq!((b.len(), b.bytes), (15, vec![3, 0xc0]));
        let b = encode(&[i32::MAX, -i32::MAX], 1);
        assert_eq!(b.len(), 6 + 5 + 2*34);
        assert_eq!(b.bytes, [0x43, 0xc3, 0xff, 0xff, 0xff, 0xf0, 0xff, 0xff, 0xff, 0xfa]);
    }

    #[test]
    fn warmups_belong_to_first_partition() {
        let mut samples = [0; 29];
        samples[13..].fill(7);
        let b = encode(&samples, 3);
        // 32 samples split into 13 and 16 residuals, widths 0 and 4.
        assert_eq!(b.len(), 6 + 2*9 + 16*4);
        assert_eq!(b.bytes[0] >> 2, 1);
    }

    // Independently price each legal partition without reusing any sums.
    fn shortest(data: &[i32], order: usize) -> u64 {
        let block = data.len() + order;
        let mut best = u64::MAX;
        for power in 0..=8 {
            let size = block >> power;
            if size << power != block || size <= order { break; }
            for param in [4, 5] {
                let mut samples = data.iter();
                let mut cost = 6;
                for i in 0..1 << power {
                    let count = if i == 0 { size - order } else { size };
                    let group: Vec<i64> = samples.by_ref().take(count).map(|&x| i64::from(x)).collect();
                    let mut least = u64::MAX;
                    for k in 0..(1 << param)-1 {
                        let mut bits = 0;
                        for &x in &group {
                            let value = if x < 0 { -2*x - 1 } else { 2*x };
                            bits += (value as u64 >> k) + k + 1;
                        }
                        least = least.min(bits);
                    }
                    for w in 0..32 {
                        if group.iter().all(|&x| if w == 0 { x == 0 } else { (x << (64-w)) >> (64-w) == x }) {
                            least = least.min(5 + w * count as u64);
                            break;
                        }
                    }
                    cost += least + param;
                }
                best = best.min(cost);
            }
        }
        best
    }

    #[test]
    fn search_matches_direct_pricing() {
        for n in [3, 13, 32, 96, 128, 256] {
            let samples: Vec<i32> = (0..n).map(|i| ((i*37)%17 - 8) << ((i/17)%22)).collect();
            for order in [0, 1, 2, 4, 12].into_iter().filter(|&x| x < samples.len()) {
                let residual = &samples[order..];
                assert_eq!(encode(residual, order).len() as u64, shortest(residual, order));
            }
        }
    }
}
