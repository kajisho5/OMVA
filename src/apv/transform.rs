//! RFC 9924 sections 4.4 and 6.3. Each row of Figure 25 is a basis
//! vector, so reconstruction accumulates the rows weighted by frequency.
const BASIS:[[i32;8];8] = [
    [64,64,64,64,64,64,64,64],
    [89,75,50,18,-18,-50,-75,-89],
    [84,35,-35,-84,-84,-35,35,84],
    [75,-18,-89,-50,50,89,18,-75],
    [64,-64,-64,64,64,-64,-64,64],
    [50,-89,18,75,-75,-18,89,-50],
    [35,-84,84,-35,-35,84,-84,35],
    [18,-50,75,-89,89,-75,50,-18],
];

const SCAN:[usize;64] = [
    0,1,8,16,9,2,3,10,17,24,32,25,18,11,4,5,
    12,19,26,33,40,48,41,34,27,20,13,6,7,14,21,28,
    35,42,49,56,57,50,43,36,29,22,15,23,30,37,44,51,
    58,59,52,45,38,31,39,46,53,60,61,54,47,55,62,63,
];

pub(super) struct Scale { depth:u8,step:[i64;64] }

impl Scale {
    pub fn new(depth:u8,qp:u8,matrix:&[u8;64]) -> Self {
        let unit:i64 = [40,45,51,57,64,71][(qp%6) as usize]<<(qp/6);
        Self { depth,step:matrix.map(|x| i64::from(x)*unit) }
    }

    pub fn inverse(&self,scan:&[i16;64]) -> [u16;64] {
        let mut freq = [0i32;64];
        let shift = self.depth-2;
        for (&k,&level) in SCAN.iter().zip(scan) {
            let value = i64::from(level)*self.step[k]+(1<<(shift-1));
            freq[k] = (value>>shift).clamp(-32768,32767) as i32;
        }
        let mut cols = [0i32;64];
        for y in 0..8 {
            for x in 0..8 {
                let mut sum = 64;
                for j in 0..8 { sum+=BASIS[j][y]*freq[j*8+x]; }
                cols[y*8+x] = (sum>>7).clamp(-32768,32767);
            }
        }
        let shift = 20-self.depth;
        std::array::from_fn(|k| {
            let mut sum = 1<<(shift-1);
            for j in 0..8 { sum+=BASIS[j][k%8]*cols[k/8*8+j]; }
            ((sum>>shift)+(1<<(self.depth-1))).clamp(0,(1<<self.depth)-1) as u16
        })
    }

    pub fn forward(&self,pixels:[u16;64]) -> [i16;64] {
        // Each basis has squared length about 2^15. Inverting the two
        // reconstruction shifts and the depth-dependent scale leaves
        // 2^(30 - 7 - (20-depth) - (depth-2)) = 32 in the denominator.
        let mut rows = [0i32;64];
        let center = 1<<(self.depth-1);
        for y in 0..8 {
            for u in 0..8 {
                for x in 0..8 {
                    rows[y*8+u]+=BASIS[u][x]*(i32::from(pixels[y*8+x])-center);
                }
            }
        }
        SCAN.map(|k| {
            let mut sum = 0i64;
            for y in 0..8 { sum+=i64::from(BASIS[k/8][y])*i64::from(rows[y*8+k%8]); }
            let divisor = 32*self.step[k];
            let v = sum.signum()*((sum.abs()+divisor/2)/divisor);
            v.clamp(-32768,32767) as i16
        })
    }
}
