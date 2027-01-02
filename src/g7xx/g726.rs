//! ITU-T G.726 (12/1990), fixed-point ADPCM core. Linear PCM connects
//! directly to SL and SR. G.711 output adds synchronous adjustment.

// Tables 7–10 use signed 12-bit decision inputs. Bias by 2048
// so each sample needs one lookup regardless of the bit rate.
const fn thresholds(boundaries: &[i32]) -> [u8; 4096] {
    let mut values = [0; 4096];
    let mut i = 0;
    let mut code = 0;
    while i < 4096 {
        if code < boundaries.len() && (i as i32 - 2048) >= boundaries[code] {
            code += 1;
        }
        values[i] = code as u8;
        i += 1;
    }
    values
}

struct Quantizer {
    thresholds: &'static [u8; 4096],
    reconstruction: &'static [i32],
    weight: &'static [i32],
    speed: &'static [i32],
}

// Tables 7–14, FUNCTW and FUNCTF. The sign complements the magnitude
// index, so each row needs only the positive half of the code space.
const MODES: [Quantizer; 4] = [
    Quantizer {
        thresholds: &thresholds(&[261]),
        reconstruction: &[116, 365],
        weight: &[-22, 439],
        speed: &[0, 7],
    },
    Quantizer {
        thresholds: &thresholds(&[8, 218, 331]),
        reconstruction: &[-2048, 135, 273, 373],
        weight: &[-4, 30, 137, 582],
        speed: &[0, 1, 2, 7],
    },
    Quantizer {
        thresholds: &thresholds(&[-124, 80, 178, 246, 300, 349, 400]),
        reconstruction: &[-2048, 4, 135, 213, 273, 323, 373, 425],
        weight: &[-12, 18, 41, 64, 112, 198, 355, 1122],
        speed: &[0, 0, 0, 1, 1, 1, 3, 7],
    },
    Quantizer {
        thresholds: &thresholds(&[-122, -16, 68, 139, 198, 250, 298, 339, 378, 413, 445, 475, 502, 528, 553]),
        reconstruction: &[-2048, -66, 28, 104, 169, 224, 274, 318, 358, 395, 429, 459, 488, 514, 539, 566],
        weight: &[14, 14, 24, 39, 40, 41, 58, 100, 141, 179, 219, 280, 358, 440, 529, 696],
        speed: &[0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 3, 4, 5, 6, 6],
    },
];

impl Quantizer {
    #[inline]
    fn quantize(&self, difference: i32, y: i32) -> u8 {
        let mag = difference.abs();
        let exp = mag.max(1).ilog2();
        let mantissa = ((mag << 7) >> exp) & 127;
        let normalized = (exp as i32 * 128 + mantissa) - (y >> 2);
        let index = usize::from(self.thresholds[((normalized + 2048) as usize) & 4095]);
        // Only the two-bit mode distinguishes the two lowest levels.
        if difference < 0 || (index == 0 && self.reconstruction.len() > 2) {
            (2*self.reconstruction.len() - 1 - index) as u8
        } else {
            index as u8
        }
    }

    #[inline]
    fn magnitude(&self, index: usize, y: i32) -> i32 {
        let log = self.reconstruction[index] + (y >> 2);
        if log < 0 {
            0
        } else {
            ((128 + (log & 127)) << 7) >> (14 - (log >> 7))
        }
    }
}

// The delay lines use the standard's 11-bit floating-point representation.
// Keep the sign even at zero. UPB uses it on future nonzero differences.
#[derive(Clone, Copy)]
struct Delay {
    negative: bool,
    exponent: u8,
    mantissa: u8,
}

impl Delay {
    const fn new(negative: bool, magnitude: i32) -> Self {
        let exponent = 32 - magnitude.leading_zeros();
        let mantissa = if magnitude == 0 { 32 } else { (magnitude << 6) >> exponent };
        Self { negative, exponent: exponent as u8, mantissa: mantissa as u8 }
    }

    #[inline]
    fn product(self, coefficient: i32) -> i32 {
        // Every scaled coefficient has a 13-bit magnitude. Precompute
        // its exponent and mantissa for the eight products per sample.
        static FLOAT: [(u8, u8); 8192] = {
            let mut lut = [(0, 0); 8192];
            let mut i = 0;
            while i < 8192 {
                let d = Delay::new(false, i as i32);
                lut[i] = (d.exponent, d.mantissa);
                i += 1;
            }
            lut
        };
        // FMULT. The sum of the exponents is at most 15 + 13.
        let (exp, mant) = FLOAT[(coefficient >> 2).unsigned_abs() as usize & 8191];
        let mantissa = (i32::from(self.mantissa) * i32::from(mant) + 48) >> 4;
        let magnitude = ((mantissa << 9) >> (28 - self.exponent - exp)) & 32767;
        if self.negative != (coefficient < 0) { -magnitude } else { magnitude }
    }
}

struct State {
    a: [i32; 2],
    b: [i32; 6],
    sr: [Delay; 2],
    dq: [Delay; 6],
    pk: [bool; 2],
    tone: bool,
    yu: i32,
    yl: i32,
    dms: i32,
    dml: i32,
    ap: i32,
}

impl State {
    fn reset() -> Self {
        let zero = Delay::new(false, 0);
        Self {
            a: [0; 2], b: [0; 6], sr: [zero; 2], dq: [zero; 6],
            pk: [false; 2], tone: false,
            yu: 544, yl: 34816, dms: 0, dml: 0, ap: 0,
        }
    }

    #[inline]
    fn predict(&self) -> (i32, i32, i32) {
        let mut sum = 0i16;
        for i in 0..6 {
            sum = sum.wrapping_add(self.dq[i].product(self.b[i]) as i16);
        }
        // ACCUM sums modulo 2^16 before halving.
        let sez = i32::from(sum) >> 1;
        for i in 0..2 {
            sum = sum.wrapping_add(self.sr[i].product(self.a[i]) as i16);
        }
        let se = i32::from(sum) >> 1;
        // MIX truncates the *magnitude* of the adjustment.
        let slow = self.yl >> 6;
        let y = slow + ((self.ap >> 2).min(64) * (self.yu - slow)) / 64;
        (se, sez, y)
    }

    #[inline]
    fn update_predictor(&mut self, partial: i32, dq: Delay, leak: u32, transition: bool) {
        let negative = partial < 0;
        if transition {
            self.a.fill(0);
            self.b.fill(0);
        } else {
            let mut first = self.a[0] - (self.a[0] >> 8);
            let mut second = self.a[1] - (self.a[1] >> 7);
            if partial != 0 {
                let same = self.pk[0] == negative;
                let feedback = self.a[0].clamp(-8191, 8191) * 4;
                first += if same { 192 } else { -192 };
                let base = if self.pk[1] == negative { 16384 } else { -16384 };
                second += (base + if same { -feedback } else { feedback }) >> 7;
            }
            self.a[1] = second.clamp(-12288, 12288);
            let limit = 15360 - self.a[1];
            self.a[0] = first.clamp(-limit, limit);

            let gain = if dq.exponent == 0 { 0 } else { 128i16 };
            for (b, old) in self.b.iter_mut().zip(&self.dq) {
                let delta = if old.negative == dq.negative { gain } else { -gain };
                let previous = *b as i16;
                *b = i32::from(previous.wrapping_sub(previous >> leak).wrapping_add(delta));
            }
        }
        self.pk = [negative, self.pk[0]];
        self.dq.rotate_right(1);
        self.dq[0] = dq;
        self.tone = self.a[1] < -11776;
    }

    #[inline]
    fn reconstruct(&mut self, mode: &Quantizer, code: u8, prediction: (i32, i32, i32)) -> i32 {
        let (se, sez, y) = prediction;
        let half = mode.reconstruction.len();
        let negative = usize::from(code) >= half;
        let index = if negative { 2*half - 1 - usize::from(code) } else { usize::from(code) };
        let magnitude = mode.magnitude(index, y);
        let difference = if negative { -magnitude } else { magnitude };
        let sample = i32::from((se + difference) as i16);
        let partial = i32::from((sez + difference) as i16);

        let threshold = ((32 + ((self.yl >> 10) & 31)) << (self.yl >> 15)).min(31 << 10);
        let transition = self.tone && magnitude > ((threshold * 3) >> 2);
        let leak = if half == 16 { 9 } else { 8 };
        self.update_predictor(partial, Delay::new(negative, magnitude), leak, transition);
        self.sr = [Delay::new(sample < 0, sample.abs() & 32767), self.sr[0]];

        // Adapt scale and speed after using this sample's scale factor.
        self.yu = (y + (((mode.weight[index] << 5) - y) >> 5)).clamp(544, 5120);
        self.yl += self.yu + (-self.yl >> 6);
        let speed = mode.speed[index];
        self.dms += ((speed << 9) - self.dms) >> 5;
        self.dml += ((speed << 11) - self.dml) >> 7;
        let steady = y >= 1536 && (4*self.dms - self.dml).abs() < (self.dml >> 3) && !self.tone;
        let target = if steady { 0 } else { 512 };
        self.ap = if transition { 256 } else { self.ap + ((target - self.ap) >> 4) };
        sample
    }
}

fn linear(sample: i32) -> i16 {
    (sample * 4).clamp(-32768, 32767) as i16
}

fn compress(sample: i32, alaw: bool) -> u8 {
    // COMPRESS takes the low 15 bits of the absolute value before
    // saturation. SR = -32768 therefore maps to signed negative zero.
    if sample == -32768 {
        if alaw { 0x55 } else { 0x7f }
    } else {
        super::g711::encode(linear(sample), alaw)
    }
}

pub(super) fn encode(pcm: &[i16], bits: u8) -> Vec<u8> {
    let mode = &MODES[usize::from(bits - 2)];
    let mut state = State::reset();
    pcm.iter().map(|&sample| {
        let prediction = state.predict();
        let code = mode.quantize((i32::from(sample) >> 2) - prediction.0, prediction.2);
        state.reconstruct(mode, code, prediction);
        code
    }).collect()
}

pub(super) fn decode(codes: &[u8], bits: u8) -> Vec<i16> {
    let mode = &MODES[usize::from(bits - 2)];
    let mut state = State::reset();
    codes.iter().map(|&code| {
        let prediction = state.predict();
        linear(state.reconstruct(mode, code, prediction))
    }).collect()
}

// Table 20. Undo inversion to step the magnitude by one, changing sign
// when crossing the origin. µ-law has two encodings of zero.
fn adjacent(word: u8, alaw: bool, upward: bool) -> u8 {
    let invert = if alaw { 0x55 } else { 0xff };
    let plain = word ^ invert;
    let positive = (word & 128) != 0;
    let magnitude = plain & 127;
    let next = if positive == upward {
        (plain & 128) | (magnitude + 1).min(127)
    } else if magnitude > 0 {
        plain - 1
    } else {
        (plain ^ 128) | u8::from(!alaw)
    };
    next ^ invert
}

pub(super) fn decode_law(codes: &[u8], bits: u8, alaw: bool) -> Vec<u8> {
    let mode = &MODES[usize::from(bits - 2)];
    let mut state = State::reset();
    codes.iter().map(|&code| {
        let prediction = state.predict();
        let sample = state.reconstruct(mode, code, prediction);
        let word = compress(sample, alaw);
        // Figure 11. Compare the received and re-encoded levels in
        // ascending order, using the estimate before this sample.
        let expanded = i32::from(super::g711::decode(word, alaw)) >> 2;
        let check = mode.quantize(expanded - prediction.0, prediction.2);
        let sign = 1 << (bits - 1);
        if check == code { word }
        else { adjacent(word, alaw, (check ^ sign) < (code ^ sign)) }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sample_at_each_level() {
        // Tables 11–14 and ANTILOG with reset scale Y = 544, SE = 0.
        for (bits, positive) in [
            (2, &[12, 60][..]),
            (3, &[0, 16, 36, 60]),
            (4, &[0, 8, 16, 24, 36, 48, 60, 88]),
            (5, &[0, 4, 8, 12, 20, 28, 36, 48, 56, 72, 88, 104, 120, 136, 160, 188]),
        ] {
            for (i, &sample) in positive.iter().enumerate() {
                let code = i as u8;
                let opposite = ((1 << bits) - 1) ^ code;
                assert_eq!(decode(&[code], bits), [sample]);
                assert_eq!(decode(&[opposite], bits), [-sample]);
            }
        }
    }

    #[test]
    fn quantizer_boundaries_and_zero() {
        assert_eq!(encode(&[0], 2), [0]);
        for bits in 3..=5 {
            assert_eq!(encode(&[0; 32], bits), [(1 << bits) - 1; 32]);
        }
        // LOG(1) = 0. Table 7 includes the lower end of each interval.
        assert_eq!(MODES[3].quantize(1, 123*4), 31);
        assert_eq!(MODES[3].quantize(1, 122*4), 1);
        assert_eq!(MODES[3].quantize(-1, 16*4), 29);
        assert_eq!(MODES[3].quantize(-1, 17*4), 30);
        for bits in 2..=5 {
            assert_eq!(encode(&[i16::MIN], bits), [1 << (bits - 1)]);
            assert_eq!(encode(&[i16::MAX], bits), [(1 << (bits - 1)) - 1]);
        }
    }

    #[test]
    fn mix_and_predictor_follow_fixed_point_order() {
        let mut state = State::reset();
        state.yl = 36323;
        state.yu = 1383;
        state.ap = 90;
        // Slow estimate 567, then add floor((1383 - 567)*22/64).
        assert_eq!(state.predict(), (0, 0, 847));
        state.yu = 544;
        assert_eq!(state.predict(), (0, 0, 560));
        state.b = [512; 6];
        let prediction = state.predict();
        state.reconstruct(&MODES[3], 31, prediction);
        assert_eq!(state.b, [511; 6]);
        // Negative zero is retained and affects the next UPB.
        let prediction = state.predict();
        state.reconstruct(&MODES[2], 7, prediction);
        assert_eq!(state.b, [382, 638, 638, 638, 638, 638]);
    }

    #[test]
    fn companding_extremes_and_origin() {
        assert_eq!(linear(8192), 32767);
        assert_eq!(linear(-8193), -32768);
        assert_eq!(compress(-32768, false), 0x7f);
        assert_eq!(compress(-32768, true), 0x55);
        // Table 20, in order of decreasing, equal and increasing output.
        for (alaw, lower, middle, higher) in [
            (true, 0x55, 0xd5, 0xd4), (true, 0x54, 0x55, 0xd5),
            (false, 0x7e, 0xff, 0xfe), (false, 0x7d, 0x7e, 0x7f),
        ] {
            assert_eq!(adjacent(middle, alaw, false), lower);
            assert_eq!(adjacent(middle, alaw, true), higher);
        }
        assert_eq!(adjacent(0x80, false, true), 0x80);
        assert_eq!(adjacent(0x2a, true, false), 0x2a);
        assert_eq!(decode_law(&[0], 4, false), [0xfe]);
        assert_eq!(decode_law(&[15], 4, false), [0xff]);
    }

    #[test]
    fn reconstruction_before_pcm_conversion() {
        // Seed 126 prefixes. G.726 §§4.2.3–6, in order of use:
        // MIX, ADDA, signed ANTILOG, ACCUM and signed ADDB.
        for (bits,codes,expected) in [
            (2,&[2,2,1,1,1,1,1,2,1,1,2,2][..],(2335,948,-180,-4,-184)),
            (3,&[4,3,4,4],(811,575,-23,0,-23)),
            (4,&[7,8,8,7,7,8,7,8,8,8,12,1,7,12,5],(4967,1564,4992,-145,4847)),
            (4,&[8,7,7,8,8,7,7,13,8,8,8,6],(4598,1522,3872,-1,3871)),
            (5,&[16,15,16,16,16,15,15],(1395,914,146,-4,142)),
        ] {
            let mode = &MODES[bits-2];
            let mut state = State::reset();
            let (&last,prefix) = codes.split_last().unwrap();
            for &code in prefix {
                state.reconstruct(mode,code,state.predict());
            }
            let prediction = state.predict();
            let (se,_,y) = prediction;
            let index = usize::from(last.min((1<<bits)-1-last));
            let dql = (mode.reconstruction[index]+(y>>2)) & 4095;
            let sr = state.reconstruct(mode,last,prediction);
            assert_eq!((y,dql,sr-se,se,sr),expected);
        }
    }

    #[test]
    fn overload_does_not_reverse_pcm_polarity() {
        // ADDB still fits in 16 bits. Scaling SR for the example's
        // linear interface needs saturation after multiplication.
        for (code,sr,pcm) in [(7,11820,i16::MAX),(8,-11549,i16::MIN)] {
            let mut state = State::reset();
            let mut actual = 0;
            for _ in 0..12 {
                actual = state.reconstruct(&MODES[2],code,state.predict());
            }
            assert_eq!(actual,sr);
            assert_eq!(decode(&[code;12],4)[11],pcm);
        }
    }
}
