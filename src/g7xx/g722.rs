//! CCITT G.722 (11/1988), sections 5 and 6. One adaptive predictor
//! per band. The low band feeds back four bits in all three modes.

// Table 11. By symmetry the odd coefficients are the even ones reversed.
const EVEN: [i32;12] = [3,-11,12,32,-210,951,3876,-805,362,-156,53,-11];

// Tables 14 and 15. Decision levels are indexed by the interval below
// them. Reconstruction values and scale increments start at interval 1.
const Q6: [i32;29] = [
    35,72,110,150,190,233,276,323,370,422,473,530,587,650,714,
    786,858,940,1023,1121,1219,1339,1458,1612,1765,1980,2195,2557,2919,
];
const QQ6: [i32;30] = [
    17,54,91,130,170,211,254,300,347,396,447,501,558,618,682,
    750,822,899,982,1072,1170,1279,1399,1535,1689,1873,2088,2376,2738,3101,
];
const QQ5: [i32;15] = [35,110,190,276,370,473,587,714,858,1023,1219,1458,1765,2195,2919];
const QQ4: [i32;8] = [0,150,323,530,786,1121,1612,2557];
const WL: [i32;8] = [-60,-30,58,172,334,538,1198,3042];
const ILB: [i32;32] = [
    2048,2093,2139,2186,2233,2282,2332,2383,2435,2489,2543,2599,2656,2714,2774,2834,
    2896,2960,3025,3091,3158,3228,3298,3371,3444,3520,3597,3676,3756,3838,3922,4008,
];

fn sat(x: i32) -> i32 { x.clamp(-32768,32767) }
fn limit(x: i32) -> i32 { x.clamp(-16384,16383) }

#[derive(Default)]
struct Filter([[i32;2];12]);

impl Filter {
    // Newest samples use H0 and H1. Even at full scale the absolute
    // sum of both branches is bounded by 32768 * 12964, so the
    // unchecked products and additions below cannot wrap.
    fn push(&mut self, pair: [i32;2]) -> (i32,i32) {
        self.0.copy_within(..11,1);
        self.0[0] = pair;
        let mut a = 0_i32;
        let mut b = 0_i32;
        for (i,values) in self.0.iter().enumerate() {
            a = a.wrapping_add(values[0].wrapping_mul(EVEN[i]));
            b = b.wrapping_add(values[1].wrapping_mul(EVEN[11-i]));
        }
        (a,b)
    }
}

#[derive(Default)]
struct Band {
    scale: i32,
    log: i32,
    prediction: i32,
    zero: i32,
    difference: [i16;6],
    weights: [i16;6],
    partial: [i32;2],
    poles: [i32;2],
    reconstructed: i32,
}

impl Band {
    fn new(scale: i32) -> Self { Self { scale, ..Self::default() } }

    // The decision statistic of a negative error is |error| - 1.
    fn quantize(&self, sample: i32, high: bool) -> u8 {
        let error = sat(sample-self.prediction);
        let magnitude = error ^ (error >> 15);
        if high {
            2*u8::from(error>=0) + u8::from(magnitude < ((564*self.scale) >> 12))
        } else {
            let m = 1 + Q6.partition_point(|&q| ((q*self.scale) >> 12) <= magnitude) as u8;
            match (error<0,m) {
                (true,1..=2) => 64-m,
                (true,_) => 34-m,
                (false,_) => 62-m,
            }
        }
    }

    fn update(&mut self, delta: i32, increment: i32, max_log: i32) {
        // SCALEL and SCALEH, method 2. At the largest integer part,
        // the specified negative right shift is a left shift by one.
        self.log = (((self.log*127) >> 7)+increment).clamp(0,max_log);
        let fraction = ILB[(self.log as usize >> 6)&31];
        self.scale = ((fraction << 1) >> ((max_log-self.log+2047) >> 11)) << 2;

        // PARREC and RECONS use the previous prediction, before UPZERO
        // and UPPOL change any coefficients.
        let partial = sat(self.zero+delta);
        let reconstructed = sat(self.prediction+delta);
        let same = (partial^self.partial[0]) >= 0;
        let four = sat(4*self.poles[0]);
        let adjustment = if same { sat(-four) } else { four };
        let gain = if (partial^self.partial[1]) >= 0 { 128 } else { -128 };
        let pole2 = (((self.poles[1]*127) >> 7)+(adjustment >> 7)+gain).clamp(-12288,12288);
        let bound = 15360-pole2;
        let pole1 = (((self.poles[0]*255) >> 8)+if same {192} else {-192}).clamp(-bound,bound);
        self.poles = [pole1,pole2];
        self.partial = [partial,self.partial[0]];

        // FILTEZ accumulates from tap 6 to tap 1 with saturation at
        // each addition. Each new weight uses the old delay contents.
        let mut zero = 0;
        let step = if delta == 0 {0_i16} else {128_i16};
        // The maximum feedback magnitude is 2557 * 16384 / 4096.
        let delta = delta as i16;
        for i in (0..6).rev() {
            let gain = if (delta^self.difference[i]) >= 0 { step } else { -step };
            let weight = ((i32::from(self.weights[i])*255) >> 8) as i16;
            let d = if i == 0 { delta } else { self.difference[i-1] };
            self.difference[i] = d;
            self.weights[i] = weight.saturating_add(gain);
            let term = i32::from(self.weights[i])*i32::from(d.saturating_add(d));
            zero = sat(zero+(term >> 15));
        }
        self.zero = zero;
        let pole = sat(((pole1*sat(2*reconstructed)) >> 15)+((pole2*sat(2*self.reconstructed)) >> 15));
        self.reconstructed = reconstructed;
        self.prediction = sat(zero+pole);
    }

    fn low(&mut self, word: u8, bits: u8) -> i32 {
        let top = usize::from(word >> 2);
        let interval = match top { 0 => 0, 1..=7 => 8-top, _ => 15-top };
        let q = if top < 8 { -QQ4[interval] } else { QQ4[interval] };
        let delta = (q*self.scale) >> 12;
        // Tables 17-19 also specify the reserved codewords.
        let output = match bits {
            8 => match usize::from(word) {
                0..=3 | 63 => -QQ6[0],
                62 => -QQ6[1],
                c @ 4..=31 => -QQ6[33-c],
                c => QQ6[61-c],
            },
            7 => match usize::from(word >> 1) {
                0..=1 | 31 => -QQ5[0],
                c @ 2..=15 => -QQ5[16-c],
                c => QQ5[30-c],
            },
            _ => q,
        };
        let value = limit(self.prediction+((output*self.scale) >> 12));
        self.update(delta,WL[interval],18432);
        value
    }

    fn high(&mut self, word: u8) -> i32 {
        let q = [-926,-202,926,202][usize::from(word)];
        let delta = (q*self.scale) >> 12;
        let value = limit(self.prediction+delta);
        self.update(delta,if word&1 == 0 {798} else {-214},22528);
        value
    }
}

pub(super) fn encode(pcm: &[i16], bits: u8) -> Vec<u8> {
    let mut filter = Filter::default();
    let (mut lo,mut hi) = (Band::new(32),Band::new(8));
    let mut out = Vec::with_capacity(pcm.len()/2);
    for &[first,second] in pcm.as_chunks::<2>().0 {
        // Signed PCM uses one more fractional bit than Table 9. Retain
        // that precision until after filtering.
        let (a,b) = filter.push([i32::from(second),i32::from(first)]);
        let l = lo.quantize(limit((a+b) >> 14),false);
        let h = hi.quantize(limit((a-b) >> 14),true);
        lo.low(l,6);
        hi.high(h);
        out.push(((h << 6)|l) >> (8-bits));
    }
    out
}

pub(super) fn decode(codes: &[u8], bits: u8) -> Vec<i16> {
    let mut filter = Filter::default();
    let (mut lo,mut hi) = (Band::new(32),Band::new(8));
    let mut out = Vec::with_capacity(codes.len()*2);
    // Band::low selects the top four, five or six bits directly.
    for &code in codes {
        let l = lo.low(code&63,bits);
        let h = hi.high(code >> 6);
        let (a,b) = filter.push([l-h,l+h]);
        out.extend([sat(a >> 11) as i16,sat(b >> 11) as i16]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizer_boundary_and_reset() {
        let lo = Band::new(4096);
        assert_eq!(lo.quantize(34,false),61);
        assert_eq!(lo.quantize(35,false),60);
        assert_eq!(lo.quantize(-35,false),63);
        assert_eq!(lo.quantize(-36,false),62);
        assert_eq!(lo.quantize(-564,true),1);
        assert_eq!(lo.quantize(-565,true),0);
        assert_eq!(encode(&[0;32],8),[0xfa;16]);
    }

    #[test]
    fn output_precision_does_not_affect_feedback() {
        // The interval for 000100 is the outermost negative one in
        // all three modes, while feedback always uses QQ4.
        for (bits,expected) in [(8,-3101),(7,-2919),(6,-2557)] {
            let mut band = Band::new(4096);
            assert_eq!(band.low(4,bits),expected);
            assert_eq!(band.difference[0],-2557);
            assert_eq!(band.log,3042);
        }
    }

    #[test]
    fn embedded_octets_can_be_consumed_without_repacking() {
        let words:Vec<u8> = (0..=255).collect();
        for bits in [6,7] {
            let mask = 0xff << (8-bits);
            let cleared:Vec<_> = words.iter().map(|x| x & mask).collect();
            assert_eq!(decode(&words,bits),decode(&cleared,bits));
        }
    }

    #[test]
    fn signed_pcm_and_embedded_rates() {
        // Independent 64 kbit/s codes and samples from FFmpeg 9.1.
        let pcm = [32767,0,-32768,8192,123,-5,113,-7].repeat(8);
        let codes = [
            133,32,132,32,132,32,137,159,150,34,142,155,152,34,142,155,
            152,34,143,155,152,35,143,156,153,35,145,153,153,35,145,154,
        ];
        for bits in 6..=8 {
            assert_eq!(encode(&pcm,bits),codes.map(|c| c >> (8-bits)));
        }
        assert_eq!(decode(&codes,8),[
            -1,0,0,-1,-1,4,1,-17,-3,54,-5,-195,-23,516,29,-1231,
            22,2609,-47,-5199,-590,9568,5264,-10957,-12587,1090,2333,-8255,-1145,19419,16746,-7953,
            -14709,796,3359,-8121,-1238,20160,17395,-8283,-15441,792,3455,-7870,-1234,20337,18146,-7460,
            -15425,829,3132,-7186,-1783,18437,16918,-7680,-16047,1529,2624,-5906,-2159,17481,18027,-6562,
        ]);
    }
}
