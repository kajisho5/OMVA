//! ISO/IEC 11172-3:1993, §§2.4.3.2.2, 2.4.3.3.5 and C.1.3.
//! Each channel retains sixteen groups of 32 samples across frame boundaries.
use crate::math::cos_pi;
use std::sync::OnceLock;

// Tables B.3 and C.1 have the same numerators. The synthesis window D
// divides by 2^16, the analysis window C by 2^21. After the centre,
// reflection reverses the sign except at multiples of 64.
const HALF: [i32;257]=[
         0,    -1,    -1,    -1,    -1,    -1,    -1,    -2,
        -2,    -2,    -2,    -3,    -3,    -4,    -4,    -5,
        -5,    -6,    -7,    -7,    -8,    -9,   -10,   -11,
       -13,   -14,   -16,   -17,   -19,   -21,   -24,   -26,
       -29,   -31,   -35,   -38,   -41,   -45,   -49,   -53,
       -58,   -63,   -68,   -73,   -79,   -85,   -91,   -97,
      -104,  -111,  -117,  -125,  -132,  -139,  -147,  -154,
      -161,  -169,  -176,  -183,  -190,  -196,  -202,  -208,
       213,   218,   222,   225,   227,   228,   228,   227,
       224,   221,   215,   208,   200,   189,   177,   163,
       146,   127,   106,    83,    57,    29,    -2,   -36,
       -72,  -111,  -153,  -197,  -244,  -294,  -347,  -401,
      -459,  -519,  -581,  -645,  -711,  -779,  -848,  -919,
      -991, -1064, -1137, -1210, -1283, -1356, -1428, -1498,
     -1567, -1634, -1698, -1759, -1817, -1870, -1919, -1962,
     -2001, -2032, -2057, -2075, -2085, -2087, -2080, -2063,
      2037,  2000,  1952,  1893,  1822,  1739,  1644,  1535,
      1414,  1280,  1131,   970,   794,   605,   402,   185,
       -45,  -288,  -545,  -814, -1095, -1388, -1692, -2006,
     -2330, -2663, -3004, -3351, -3705, -4063, -4425, -4788,
     -5153, -5517, -5879, -6237, -6589, -6935, -7271, -7597,
     -7910, -8209, -8491, -8755, -8998, -9219, -9416, -9585,
     -9727, -9838, -9916, -9959, -9966, -9935, -9863, -9750,
     -9592, -9389, -9139, -8840, -8492, -8092, -7640, -7134,
      6574,  5959,  5288,  4561,  3776,  2935,  2037,  1082,
        70,  -998, -2122, -3300, -4533, -5818, -7154, -8540,
     -9975,-11455,-12980,-14548,-16155,-17799,-19478,-21189,
    -22929,-24694,-26482,-28289,-30112,-31947,-33791,-35640,
    -37489,-39336,-41176,-43006,-44821,-46617,-48390,-50137,
    -51853,-53534,-55178,-56778,-58333,-59838,-61289,-62684,
    -64019,-65290,-66494,-67629,-68692,-69679,-70590,-71420,
    -72169,-72835,-73415,-73908,-74313,-74630,-74856,-74992,
     75038,
];

static WINDOW: [[f64;32];16]={
    let mut d=[[0.0;32];16];
    let mut i=0;
    while i<512 {
        let v=if i<=256 { HALF[i] } else if i%64==0 { HALF[512-i] } else { -HALF[512-i] };
        d[i/32][i%32]=v as f64/65536.0;
        i+=1;
    }
    d
};

fn matrix() -> &'static [[f64;32];64] {
    static N: OnceLock<[[f64;32];64]> = OnceLock::new();
    N.get_or_init(|| std::array::from_fn(|i| {
        std::array::from_fn(|k| cos_pi(((16+i)*(2*k+1)) as f64/64.0))
    }))
}

#[derive(Clone,Default)]
pub(super) struct Synthesis {
    v: [[[f64;32];2];16],
    head: usize,
}

impl Synthesis {
    /// One time slot of normalized subband values, lowest frequency first.
    /// Full scale is 1.
    pub(super) fn push(&mut self, sub: &[f64;32]) -> [f64;32] {
        self.head=(self.head+15)%16;
        for (dst,row) in self.v[self.head].iter_mut().flatten().zip(matrix()) {
            *dst=row.iter().zip(sub).map(|(a,b)| a*b).sum();
        }

        // Figure A.2 takes the first 32 of each even group of V and
        // the last 32 of each odd group. Accumulate U*D directly.
        let mut out=[0.0;32];
        for (age,d) in WINDOW.iter().enumerate() {
            let u=&self.v[(self.head+age)%16][age%2];
            for j in 0..32 { out[j]+=u[j]*d[j]; }
        }
        out
    }
}

#[derive(Clone,Default)]
pub(super) struct Analysis {
    x: [[i16;32];16],
    head: usize,
}

impl Analysis {
    /// Figure C.4 (also ETSI EN 300 401 V1.4.1, Annex C.1). The input
    /// is in playback order, but X starts with the newest sample.
    pub(super) fn push(&mut self, pcm: &[i16;32]) -> [f64;32] {
        self.head=(self.head+15)%16;
        self.x[self.head]=*pcm;
        let mut y=[0.0;64];
        for (age,d) in WINDOW.iter().enumerate() {
            let x=&self.x[(self.head+age)%16];
            for j in 0..32 {
                y[32*(age%2)+j]+=f64::from(x[31-j])*d[j];
            }
        }

        // M[i,k] uses k-16 where N[k,i] uses k+16. Subtracting 32
        // from the row index wraps the first half by 64, changing
        // the sign because each frequency is an odd multiple of π/64.
        let n=matrix();
        let mut sub=[0.0;32];
        for k in 0..64 {
            let row=&n[(k+32)%64];
            let v=if k<32 {-y[k]} else {y[k]};
            for i in 0..32 { sub[i]+=row[i]*v; }
        }
        // Convert signed PCM to unit scale and D to C.
        sub.map(|s| s/(32768.0*32.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::rounded;

    #[test]
    fn equal_subbands() {
        // The 32 cosines sum to zero except at row 48, where they
        // are all -1. Only odd ages select that row (sample 16).
        let mut bank=Synthesis::default();
        let expected=[26,392,2432,16005,-2494,-11,37,-1];
        for age in 0..33 {
            let mut want=[0;32];
            if age<16 && age%2==1 { want[16]=expected[age/2]; }
            let level=if age==0 {1.0/64.0} else {0.0};
            assert_eq!(bank.push(&[level;32]).map(rounded),want);
        }
    }

    #[test]
    fn clips_after_summation() {
        for (level,peak) in [(1.0,i16::MAX),(-1.0,i16::MIN)] {
            let mut bank=Synthesis::default();
            bank.push(&[level;32]);
            for _ in 1..7 { bank.push(&[0.0;32]); }
            assert_eq!(rounded(bank.push(&[0.0;32])[16]),peak);
        }
    }

    #[test]
    fn analysis_phases() {
        // At the centre of C, the newest sample from eight slots
        // ago has weight C[256] (Table C.1).
        let mut bank=Analysis::default();
        let mut pcm=[0;32];
        pcm[31]=i16::MIN;
        assert_eq!(bank.push(&pcm),[0.0;32]);
        for _ in 1..8 { bank.push(&[0;32]); }
        for (i,v) in bank.push(&[0;32]).into_iter().enumerate() {
            let want=-0.035780907*cos_pi((2*i+1) as f64/4.0);
            assert!((v-want).abs()<5e-10);
        }
    }

    #[test]
    fn impulse_at_each_sample_position() {
        // The centres of C and D are both at 256, and X[0] is
        // sample 31 of the incoming slot. Delay is 256+256-31.
        for phase in 0..32 {
            let mut analysis=Analysis::default();
            let mut synthesis=Synthesis::default();
            for age in 0..32 {
                let mut pcm=[0;32];
                if age==0 { pcm[phase]=24000; }
                let decoded=synthesis.push(&analysis.push(&pcm)).map(rounded);
                for (i,v) in decoded.into_iter().enumerate() {
                    let want=if age*32+i==phase+481 {24000} else {0};
                    assert!(v.abs_diff(want)<=1,"input {phase}, slot {age}, sample {i}: {v}");
                }
            }
        }
    }
}
