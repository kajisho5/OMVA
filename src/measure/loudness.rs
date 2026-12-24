//! Loudness by BS.1770 and EBU R128 (loudness specification §2 and §3.2).

use crate::math::{cos_pi, from_decibels, log10, sin_pi, turn};

pub struct Measurement {
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
    pub lra_lu: Option<f64>,
    pub momentary_max_lufs: Option<f64>,
    pub shortterm_max_lufs: Option<f64>,
    pub note: Option<String>,
}

struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}
impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Biquad {
            b0,
            b1,
            b2,
            a1,
            a2,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

// K-weighting filter (loudness specification §3.2): the analog prototypes
// behind the coefficient tables of BS.1770, mapped to the actual sample rate
// (not hardcoded to 48 kHz).
fn k_weight_filters(fs: f64) -> (Biquad, Biquad) {
    let tangent = |frequency: f64, rate: f64| {
        let (cos, sin) = turn(frequency / rate);
        sin / cos
    };

    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = tangent(f0, fs);
    let vh = from_decibels(g);
    let vb = from_decibels(g * 0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let b0 = (vh + vb * k / q + k * k) / a0;
    let b1 = 2.0 * (k * k - vh) / a0;
    let b2 = (vh - vb * k / q + k * k) / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    let stage1 = Biquad::new(b0, b1, b2, a1, a2);

    let f0b = 38.13547087602444;
    let qb = 0.5003270373238773;
    let kb = tangent(f0b, fs);
    let a0_of = |k: f64| 1.0 + k / qb + k * k;
    let a0b = a0_of(kb);
    // BS.1770 gives this stage the numerator 1, -2, 1 at 48 kHz, not divided
    // by a0. That is a passband gain of a0 at 48 kHz (+0.043 dB), which the
    // constant -0.691 presupposes. The same gain is kept at every sample rate.
    let n = a0_of(tangent(f0b, 48000.0)) / a0b;
    let a1b = 2.0 * (kb * kb - 1.0) / a0b;
    let a2b = (1.0 - kb / qb + kb * kb) / a0b;
    let stage2 = Biquad::new(n, -2.0 * n, n, a1b, a2b);

    (stage1, stage2)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let idx = p / 100.0 * (n as f64 - 1.0);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        return sorted[lo];
    }
    let frac = idx - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

fn sinc(t: f64) -> f64 {
    if t == 0.0 {
        1.0
    } else {
        sin_pi(t) / (std::f64::consts::PI * t)
    }
}
fn blackman(w: f64) -> f64 {
    0.42 - 0.5 * cos_pi(2.0 * w) + 0.08 * cos_pi(4.0 * w)
}

/// Length of the interpolation filter: k = -15..=16 around each position.
const TAPS: usize = 32;

/// Positions that are interpolated side by side.
const LANES: usize = 4;

// True-peak estimation: 4x oversampling of the raw (unfiltered) samples per
// channel using a windowed-sinc interpolator (Blackman window), per ITU-R
// BS.1770 Annex 2 guidance; the formula is fixed in loudness specification
// §2.2.
fn true_peak_oversample(samples: &[f64], channels: usize, n_per_channel: usize) -> f64 {
    // sinc and window of the phases 1/4, 2/4 and 3/4 for every k. They do not
    // depend on the position, so they are computed once. They stay two
    // factors: x * sinc * window in this order rounds as the formula does.
    let filter: [[(f64, f64); 3]; TAPS] = std::array::from_fn(|i| {
        std::array::from_fn(|p| {
            let t = i as f64 - 15.0 - (p + 1) as f64 / 4.0;
            (sinc(t), blackman(t / 32.0 + 0.5))
        })
    });
    let mut max_abs = 0.0f64;
    for ch in 0..channels {
        // Sample n is at x[n + 15]; the signal is 0 outside its samples.
        let mut x = vec![0.0; n_per_channel + TAPS + LANES];
        for (to, from) in x[15..][..n_per_channel].iter_mut().zip(samples.iter().skip(ch).step_by(channels)) {
            *to = *from;
        }
        max_abs = x.iter().fold(max_abs, |a, x| a.max(x.abs()));
        for n in (0..n_per_channel).step_by(LANES) {
            // Each sum still takes its terms in the order of k.
            let mut y = [[0.0; LANES]; 3];
            for (taps, x) in filter.iter().zip(x[n..].windows(LANES)) {
                for (y, (sinc, window)) in y.iter_mut().zip(taps) {
                    for (y, x) in y.iter_mut().zip(x) {
                        *y += x * sinc * window;
                    }
                }
            }
            let inside = LANES.min(n_per_channel - n);
            max_abs = y.iter().flat_map(|y| &y[..inside]).fold(max_abs, |a, y| a.max(y.abs()));
        }
    }
    max_abs
}

fn lra_from_shortterm(st_values: &[f64], l_abs: f64) -> Option<f64> {
    let thr = l_abs - 20.0;
    let mut gated: Vec<f64> = st_values
        .iter()
        .cloned()
        .filter(|s| *s > -70.0 && *s > thr && s.is_finite())
        .collect();
    if gated.is_empty() {
        None
    } else {
        gated.sort_by(|a, b| a.total_cmp(b));
        let p10 = percentile(&gated, 10.0);
        let p95 = percentile(&gated, 95.0);
        Some(p95 - p10)
    }
}

/// Measures interleaved samples (full scale is 1.0) of one or two channels.
/// Values that cannot be measured are None, with the reason in `note`.
pub fn measure(samples: &[f64], channels: usize, sample_rate: u32) -> Measurement {
    if samples.is_empty() {
        return Measurement {
            integrated_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            lra_lu: None,
            momentary_max_lufs: None,
            shortterm_max_lufs: None,
            note: Some("no audio samples present".to_string()),
        };
    }

    if samples.iter().all(|&s| s == 0.0) {
        return Measurement {
            integrated_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            lra_lu: None,
            momentary_max_lufs: None,
            shortterm_max_lufs: None,
            note: Some("input is digital silence; loudness is not measurable".to_string()),
        };
    }

    let fs = sample_rate as f64;
    let n_per_channel = samples.len() / channels;

    // Before the filtered copy exists: this one needs a copy of a channel too.
    let true_peak_linear = true_peak_oversample(samples, channels, n_per_channel);

    let mut filtered: Vec<Vec<f64>> = vec![Vec::with_capacity(n_per_channel); channels];
    for ch in 0..channels {
        let (mut s1, mut s2) = k_weight_filters(fs);
        for i in 0..n_per_channel {
            let x = samples[i * channels + ch];
            let y1 = s1.process(x);
            let y2 = s2.process(y1);
            filtered[ch].push(y2);
        }
    }

    let weights: Vec<f64> = if channels == 1 {
        vec![1.0]
    } else {
        vec![1.0, 1.0]
    };

    let block_len = (0.400 * fs).round() as usize;
    let hop = (0.100 * fs).round() as usize;

    let mut block_zs: Vec<f64> = Vec::new();
    let mut block_ls: Vec<f64> = Vec::new();

    if block_len > 0 && n_per_channel >= block_len {
        let mut start = 0usize;
        while start + block_len <= n_per_channel {
            let mut z = 0.0;
            for ch in 0..channels {
                let mut sum_sq = 0.0;
                for i in start..start + block_len {
                    let v = filtered[ch][i];
                    sum_sq += v * v;
                }
                let mean_sq = sum_sq / block_len as f64;
                z += weights[ch] * mean_sq;
            }
            block_zs.push(z);
            let l = if z > 0.0 {
                -0.691 + 10.0 * log10(z)
            } else {
                f64::NEG_INFINITY
            };
            block_ls.push(l);
            if hop == 0 {
                break;
            }
            start += hop;
        }
    } else {
        let mut z = 0.0;
        for ch in 0..channels {
            let mut sum_sq = 0.0;
            for i in 0..n_per_channel {
                let v = filtered[ch][i];
                sum_sq += v * v;
            }
            let mean_sq = if n_per_channel > 0 {
                sum_sq / n_per_channel as f64
            } else {
                0.0
            };
            z += weights[ch] * mean_sq;
        }
        block_zs.push(z);
        let l = if z > 0.0 {
            -0.691 + 10.0 * log10(z)
        } else {
            f64::NEG_INFINITY
        };
        block_ls.push(l);
    }

    let abs_gated: Vec<f64> = block_zs
        .iter()
        .zip(block_ls.iter())
        .filter(|(_, l)| **l > -70.0)
        .map(|(z, _)| *z)
        .collect();

    let (integrated, note, l_abs_opt): (Option<f64>, Option<String>, Option<f64>) =
        if abs_gated.is_empty() {
            (
                None,
                Some("all blocks at or below the -70 LUFS absolute gate".to_string()),
                None,
            )
        } else {
            let mean_abs = abs_gated.iter().sum::<f64>() / abs_gated.len() as f64;
            let l_abs = -0.691 + 10.0 * log10(mean_abs);
            let threshold = l_abs - 10.0;
            let final_set: Vec<f64> = block_zs
                .iter()
                .zip(block_ls.iter())
                .filter(|(_, l)| **l > -70.0 && **l > threshold)
                .map(|(z, _)| *z)
                .collect();
            if final_set.is_empty() {
                (
                    None,
                    Some("all blocks at or below the -70 LUFS absolute gate".to_string()),
                    Some(l_abs),
                )
            } else {
                let mean_final = final_set.iter().sum::<f64>() / final_set.len() as f64;
                let integ = -0.691 + 10.0 * log10(mean_final);
                (Some(integ), None, Some(l_abs))
            }
        };

    let momentary_max = {
        let m = block_ls
            .iter()
            .cloned()
            .filter(|l| l.is_finite())
            .fold(f64::NEG_INFINITY, f64::max);
        if m.is_finite() {
            Some(m)
        } else {
            None
        }
    };

    let window = (3.0 * fs).round() as usize;
    let mut st_values: Vec<f64> = Vec::new();
    if window > 0 && n_per_channel >= window {
        let mut start = 0usize;
        while start + window <= n_per_channel {
            let mut z = 0.0;
            for ch in 0..channels {
                let mut sum_sq = 0.0;
                for i in start..start + window {
                    let v = filtered[ch][i];
                    sum_sq += v * v;
                }
                let mean_sq = sum_sq / window as f64;
                z += weights[ch] * mean_sq;
            }
            let st = if z > 0.0 {
                -0.691 + 10.0 * log10(z)
            } else {
                f64::NEG_INFINITY
            };
            st_values.push(st);
            if hop == 0 {
                break;
            }
            start += hop;
        }
    }

    let shortterm_max = {
        let m = st_values
            .iter()
            .cloned()
            .filter(|s| s.is_finite())
            .fold(f64::NEG_INFINITY, f64::max);
        if m.is_finite() {
            Some(m)
        } else {
            None
        }
    };

    let lra = l_abs_opt.and_then(|l_abs| lra_from_shortterm(&st_values, l_abs));

    let peak = samples.iter().fold(0.0f64, |a, &x| a.max(x.abs()));
    let sample_peak_dbfs = if peak > 0.0 {
        Some(20.0 * log10(peak))
    } else {
        None
    };

    let true_peak_dbtp = Some(20.0 * log10(true_peak_linear));

    Measurement {
        integrated_lufs: integrated,
        true_peak_dbtp,
        sample_peak_dbfs,
        lra_lu: lra,
        momentary_max_lufs: momentary_max,
        shortterm_max_lufs: shortterm_max,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The formula of loudness specification §2.2, term by term.
    fn true_peak_by_definition(samples: &[f64], channels: usize) -> f64 {
        let n_per_channel = samples.len() / channels;
        let mut peak = 0.0f64;
        for ch in 0..channels {
            for n in 0..n_per_channel as isize {
                peak = peak.max(samples[n as usize * channels + ch].abs());
                for p in 1..=3 {
                    let mut y = 0.0;
                    for k in -15..=16isize {
                        if n + k < 0 || n + k >= n_per_channel as isize {
                            continue;
                        }
                        let t = k as f64 - p as f64 / 4.0;
                        y += samples[(n + k) as usize * channels + ch] * sinc(t) * blackman(t / 32.0 + 0.5);
                    }
                    peak = peak.max(y.abs());
                }
            }
        }
        peak
    }

    #[test]
    fn the_true_peak_is_the_formula_of_the_specification_to_the_last_bit() {
        let mut seed = 0x9e37_79b9u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f64 / u32::MAX as f64 * 2.0 - 1.0
        };
        // Shorter than the filter, as long, longer; an incomplete last frame.
        for len in [0, 1, 2, 3, 15, 16, 17, 31, 32, 33, 64, 65, 66, 700, 701] {
            for channels in [1, 2] {
                for _ in 0..4 {
                    // Noise with runs of zeros, so that the peak also falls
                    // between samples and at the ends.
                    let samples: Vec<f64> = (0..len)
                        .map(|i| if (i / 7) % 3 == 0 { 0.0 } else { next() })
                        .collect();
                    let expected = true_peak_by_definition(&samples, channels);
                    let got = true_peak_oversample(&samples, channels, len / channels);
                    assert_eq!(got.to_bits(), expected.to_bits(), "{len} samples, {channels} channels");
                }
            }
        }
    }

    #[test]
    fn lra_handles_nan_and_infinite_without_panicking() {
        let values = vec![
            -20.0, -22.5, -18.3, -25.0, -30.0, -40.0,
            f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        ];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        match result {
            Some(v) => assert!(v.is_finite(), "expected finite LRA, got {}", v),
            None => panic!("expected Some(finite) LRA from mixed sane/nonfinite values"),
        }
    }

    #[test]
    fn lra_all_nonfinite_returns_none() {
        let values = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let l_abs = -24.0;

        let result = lra_from_shortterm(&values, l_abs);

        assert!(result.is_none(), "expected None when every value is non-finite");
    }

    /// Tables 1 and 2 of BS.1770 Annex 1 (48 kHz), as b0, b1, b2, a1, a2.
    const BS1770_STAGE1: [f64; 5] =
        [1.53512485958697, -2.69169618940638, 1.19839281085285, -1.69065929318241, 0.73248077421585];
    const BS1770_STAGE2: [f64; 5] = [1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621];

    /// Response of the K-weighting at half the sample rate for an input of
    /// alternating sign, that is the passband gain of its second stage times
    /// the shelf gain of the first (loudness specification §3.2).
    fn gain_at_half_rate(rate: f64) -> f64 {
        let (mut s1, mut s2) = k_weight_filters(rate);
        let mut y = 0.0;
        for i in 0..rate as usize {
            y = s2.process(s1.process(if i % 2 == 0 { 1.0 } else { -1.0 }));
        }
        y.abs()
    }

    #[test]
    fn k_weighting_has_the_gain_of_the_bs1770_tables_at_every_rate() {
        let gain = |t: [f64; 5]| (t[0] - t[1] + t[2]) / (1.0 - t[3] + t[4]);
        let table = gain(BS1770_STAGE1) * gain(BS1770_STAGE2);
        for rate in [8000.0, 22050.0, 32000.0, 44100.0, 48000.0, 96000.0, 192000.0] {
            let got = gain_at_half_rate(rate);
            assert!((got - table).abs() < 1e-9, "{} Hz: {} instead of {}", rate, got, table);
        }
    }

    #[test]
    fn k_weighting_at_48_khz_is_the_filter_of_the_bs1770_tables() {
        // The impulse response of the tables' two biquads, sample by sample.
        let (mut s1, mut s2) = k_weight_filters(48000.0);
        let new = |t: [f64; 5]| Biquad::new(t[0], t[1], t[2], t[3], t[4]);
        let (mut t1, mut t2) = (new(BS1770_STAGE1), new(BS1770_STAGE2));
        for i in 0..4800 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let (got, want) = (s2.process(s1.process(x)), t2.process(t1.process(x)));
            assert!((got - want).abs() < 1e-12, "sample {}: {} instead of {}", i, got, want);
        }
    }

    /// BS.1770 Annex 1: a full-scale 997 Hz sine in one channel reads -3.01 LKFS.
    #[test]
    fn full_scale_997_hz_sine_reads_minus_3_01() {
        for rate in [32000u32, 44100, 48000, 96000] {
            let step = 2.0 * std::f64::consts::PI * 997.0 / rate as f64;
            let samples: Vec<f64> = (0..rate).map(|i| (i as f64 * step).sin()).collect();
            let got = measure(&samples, 1, rate).integrated_lufs.expect("a measurable signal");
            assert!((got + 3.01).abs() < 0.01, "{} Hz: {} LUFS", rate, got);
        }
    }
}
