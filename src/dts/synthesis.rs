//! DTS core interpolation, ETSI TS 102 114 V1.6.1, C.3.6 and C.3.7.

#[path = "fir.rs"]
mod fir;

use std::sync::LazyLock;

// Adding and subtracting adjacent cosines in C.3.6 gives one 32-point
// DCT-IV. For band b and output k its unscaled weight is
// cos((2b+1)(2k+1)π/128)/4. Fold the PCM gain into these weights.
static MODULATION: LazyLock<[[f64;32];32]> = LazyLock::new(|| {
    std::array::from_fn(|k| std::array::from_fn(|b| {
        let turns = ((2*b+1)*(2*k+1)) as f64 / 128.0;
        crate::math::cos_pi(turns) * (32.0 * std::f64::consts::SQRT_2)
    }))
});

#[derive(Default,Clone)]
pub(super) struct Bank {
    history: [[f64;32];16],
    first: usize,
    delayed: [f64;32],
}

impl Bank {
    pub(super) fn push(&mut self, bands: &[f64;32], perfect: bool) -> [f64;32] {
        let taps = if perfect { &fir::PERFECT } else { &fir::NONPERFECT };
        // The modulation matrix is symmetric. Accumulating a row per
        // band preserves the addition order and keeps 32 lanes independent.
        let mut current = [-0.0;32];
        for (&sample,weights) in bands.iter().zip(MODULATION.iter()) {
            for (x,w) in current.iter_mut().zip(weights) { *x += sample*w; }
        }
        self.first = (self.first + 15) & 15;
        self.history[self.first] = current;

        // Each 64-tap group contributes differences now and negative
        // sums one push later. Keep the latter across frame boundaries.
        let mut out = self.delayed;
        self.delayed = [0.0;32];
        for (group,coeff) in taps.as_chunks::<64>().0.iter().enumerate() {
            let row = &self.history[(self.first+group*2) & 15];
            for i in 0..32 {
                let mirror = row[31-i];
                out[i] += coeff[i]*(row[i]-mirror);
                self.delayed[i] -= coeff[i+32]*(row[i]+mirror);
            }
        }
        out
    }
}

#[derive(Default,Clone)]
pub(super) struct Lfe {
    history: [f64;8],
}

impl Lfe {
    // Input has already been multiplied by the 7-bit scale and 0.035.
    pub(super) fn push(&mut self, value: f64, flag: usize) -> Vec<f64> {
        let (factor,taps) = if flag == 1 { (128,&fir::LFE128) } else { (64,&fir::LFE64) };
        self.history.copy_within(..7,1);
        self.history[0] = value;
        let mut out = vec![0.0;factor];
        for (&sample,coeff) in self.history.iter().zip(taps.chunks_exact(factor)) {
            for (x,&tap) in out.iter_mut().zip(coeff) { *x += sample*tap; }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_impulse_through_both_filter_banks() {
        // Evaluated independently with the paired cosine sums of C.3.6.
        let bands = std::array::from_fn(|k| ((k*23 + 9)%67) as f64 - 34.0);
        for (perfect,reference) in [
            (false, [-0.00010451872000615012, 0.004902496722075827, -0.010112572790652957,
                     -82.61847969289434, -25.222743479546857, 13.448943409299936,
                     -36.99028752947346, 0.00019601903162911238]),
            (true, [8.571105958177303e-8, 1.2117433102624084e-6, -3.762054118290782e-6,
                    -83.8501560308386, -26.67960842498229, 14.225753997808763,
                    -35.542990692593314, -1.6074631317849756e-7]),
        ] {
            let mut bank = Bank::default();
            let mut signal = bank.push(&bands,perfect).to_vec();
            for _ in 1..16 { signal.extend(bank.push(&[0.0;32],perfect)); }
            for (i,value) in [0,31,32,239,255,256,280,511].into_iter().zip(reference) {
                assert!((signal[i]-value).abs() < value.abs()*1e-11, "{perfect} {i}");
            }
            assert_eq!(bank.push(&[0.0;32],perfect),[0.0;32]);
        }
    }

    #[test]
    fn lfe_impulse_reproduces_both_d8_filters() {
        for (flag,factor,start,center) in [
            (1,128,5.316857100e-4,6.860344410e-1),
            (2,64,2.658434387e-4,3.430179358e-1),
        ] {
            let mut lfe = Lfe::default();
            let mut signal = lfe.push(1.0,flag);
            assert_eq!(signal.len(),factor);
            for _ in 1..512/factor { signal.extend(lfe.push(0.0,flag)); }
            assert_eq!([signal[0],signal[255],signal[256],signal[511]],
                       [start,center,center,start]);
            assert_eq!(lfe.push(0.0,flag),vec![0.0;factor]);
        }
    }
}
