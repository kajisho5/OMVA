//! H.262 video. Stream provides full sequence controls. Encoder retains the SD interface.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }

#[derive(Clone,Copy)]
pub struct Picture<'a> { pub y:&'a [u8],pub cb:&'a [u8],pub cr:&'a [u8] }

#[derive(Clone,Copy)]
pub enum Rate { Constant(u32),Variable(u32) }

pub struct Encoder {
    pub width:usize,pub height:usize,pub rate:Rate,pub interlaced:bool,
    pub quantizer:u8,pub b_frames:bool,
}

#[derive(Default)]
struct Bits { data:Vec<u8>,used:usize }

impl Bits {
    fn put(&mut self,value:usize,n:usize) {
        for k in (0..n).rev() {
            if self.used==0 { self.data.push(0); }
            let i = self.data.len()-1;
            self.data[i] |= (((value>>k)&1) as u8)<<(7-self.used);
            self.used = (self.used+1)%8;
        }
    }

    fn start(&mut self,code:u8) {
        self.used = 0;
        self.data.extend([0,0,1,code]);
    }

    fn dc(&mut self,diff:i32,luma:bool) {
        // Tables B.12 and B.13, eight-bit DC precision.
        let size = (32-diff.unsigned_abs().leading_zeros()) as usize;
        let (code,n) = if luma {
            [(4,3),(0,2),(1,2),(5,3),(6,3),(14,4),(30,5),(62,6),(126,7)][size]
        } else {
            [(0,2),(1,2),(2,2),(6,3),(14,4),(30,5),(62,6),(126,7),(254,8)][size]
        };
        self.put(code,n);
        self.put(if diff<0 { ((1<<size)-1+diff) as usize } else { diff as usize },size);
    }

    fn ac(&mut self,run:usize,level:i32) {
        let mag = level.unsigned_abs() as usize;
        if let Some(&(_,_,code,n)) = VLC.iter().find(|&&(r,v,_,_)| r==run && v==mag) {
            self.put(code,n);
            self.put(usize::from(level<0),1);
        } else {
            self.put(1,6);
            self.put(run,6);
            self.put(level as usize&4095,12);
        }
    }
}

// H.262 table B.14 (subsequent coefficients), Figure 7-2 and section 6.3.11.
const VLC:&[(usize,usize,usize,usize)] = &[
    (0, 1, 3, 2),
    (1, 1, 3, 3),
    (0, 2, 4, 4),
    (2, 1, 5, 4),
    (0, 3, 5, 5),
    (3, 1, 7, 5),
    (4, 1, 6, 5),
    (1, 2, 6, 6),
    (5, 1, 7, 6),
    (6, 1, 5, 6),
    (7, 1, 4, 6),
    (0, 4, 6, 7),
    (2, 2, 4, 7),
    (8, 1, 7, 7),
    (9, 1, 5, 7),
    (0, 5, 38, 8),
    (0, 6, 33, 8),
    (1, 3, 37, 8),
    (3, 2, 36, 8),
    (10, 1, 39, 8),
    (11, 1, 35, 8),
    (12, 1, 34, 8),
    (13, 1, 32, 8),
    (0, 7, 10, 10),
    (1, 4, 12, 10),
    (2, 3, 11, 10),
    (4, 2, 15, 10),
    (5, 2, 9, 10),
    (14, 1, 14, 10),
    (15, 1, 13, 10),
    (16, 1, 8, 10),
    (0, 8, 29, 12),
    (0, 9, 24, 12),
    (0, 10, 19, 12),
    (0, 11, 16, 12),
    (1, 5, 27, 12),
    (2, 4, 20, 12),
    (3, 3, 28, 12),
    (4, 3, 18, 12),
    (6, 2, 30, 12),
    (7, 2, 21, 12),
    (8, 2, 17, 12),
    (17, 1, 31, 12),
    (18, 1, 26, 12),
    (19, 1, 25, 12),
    (20, 1, 23, 12),
    (21, 1, 22, 12),
    (0, 12, 26, 13),
    (0, 13, 25, 13),
    (0, 14, 24, 13),
    (0, 15, 23, 13),
    (1, 6, 22, 13),
    (1, 7, 21, 13),
    (2, 5, 20, 13),
    (3, 4, 19, 13),
    (5, 3, 18, 13),
    (9, 2, 17, 13),
    (10, 2, 16, 13),
    (22, 1, 31, 13),
    (23, 1, 30, 13),
    (24, 1, 29, 13),
    (25, 1, 28, 13),
    (26, 1, 27, 13),
    (0, 16, 31, 14),
    (0, 17, 30, 14),
    (0, 18, 29, 14),
    (0, 19, 28, 14),
    (0, 20, 27, 14),
    (0, 21, 26, 14),
    (0, 22, 25, 14),
    (0, 23, 24, 14),
    (0, 24, 23, 14),
    (0, 25, 22, 14),
    (0, 26, 21, 14),
    (0, 27, 20, 14),
    (0, 28, 19, 14),
    (0, 29, 18, 14),
    (0, 30, 17, 14),
    (0, 31, 16, 14),
    (0, 32, 24, 15),
    (0, 33, 23, 15),
    (0, 34, 22, 15),
    (0, 35, 21, 15),
    (0, 36, 20, 15),
    (0, 37, 19, 15),
    (0, 38, 18, 15),
    (0, 39, 17, 15),
    (0, 40, 16, 15),
    (1, 8, 31, 15),
    (1, 9, 30, 15),
    (1, 10, 29, 15),
    (1, 11, 28, 15),
    (1, 12, 27, 15),
    (1, 13, 26, 15),
    (1, 14, 25, 15),
    (1, 15, 19, 16),
    (1, 16, 18, 16),
    (1, 17, 17, 16),
    (1, 18, 16, 16),
    (6, 3, 20, 16),
    (11, 2, 26, 16),
    (12, 2, 25, 16),
    (13, 2, 24, 16),
    (14, 2, 23, 16),
    (15, 2, 22, 16),
    (16, 2, 21, 16),
    (27, 1, 31, 16),
    (28, 1, 30, 16),
    (29, 1, 29, 16),
    (30, 1, 28, 16),
    (31, 1, 27, 16),
];
const SCAN: [usize;64] = [0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63];
const WEIGHT: [usize;64] = [8, 16, 19, 22, 26, 27, 29, 34, 16, 16, 22, 24, 27, 29, 34, 37, 19, 22, 26, 27, 29, 34, 34, 38, 22, 22, 26, 27, 29, 34, 37, 40, 22, 26, 27, 29, 32, 35, 40, 48, 26, 27, 29, 32, 35, 40, 48, 58, 26, 27, 29, 34, 38, 46, 56, 69, 27, 29, 35, 38, 46, 56, 69, 83];

fn transform(samples:&[u8],stride:usize,basis:&[[f64;8];8]) -> [f64;64] {
    let mut tile = std::array::from_fn(|i| samples[i/8*stride+i%8] as f64);
    // The DC basis product is exactly 1/8. Multiplying two rounded
    // factors can move a half-integer average below the rounding threshold.
    let dc = tile.iter().sum::<f64>()/8.;
    if tile.iter().all(|&v| v==tile[0]) {
        let mut flat = [0.;64];
        flat[0] = dc;
        return flat;
    }
    for _ in 0..2 {
        let mut next = [0.;64];
        for i in 0..8 {
            for j in 0..8 {
                for k in 0..8 { next[j*8+i] += basis[j][k]*tile[i*8+k]; }
            }
        }
        tile = next;
    }
    tile[0] = dc;
    tile
}

impl Encoder {
    fn sequence(&self,b:&mut Bits,rate:usize) {
        b.start(0xb3);
        b.put(self.width,12);
        b.put(self.height,12);
        b.put(1,4);
        b.put(3,4);
        b.put(rate/400,18);
        b.put(1,1);
        b.put(224,10);
        b.put(0,3);
        b.start(0xb5);
        b.put(1,4);
        b.put(0x85,8);
        b.put(usize::from(!self.interlaced),1);
        b.put(2,2);
        b.put(0,16);
        b.put(1,1);
        b.put(0,16);
    }

    fn header(&self,b:&mut Bits,index:usize,kind:usize) {
        b.start(0);
        b.put(index,10);
        b.put(kind,3);
        b.put(if matches!(self.rate,Rate::Constant(_)) { 3600 } else { 65535 },16);
        for _ in 1..kind { b.put(7,4); }
        b.put(0,1);
        b.start(0xb5);
        b.put(8,4);
        b.put(if kind==1 { 255 } else { 17 },8);
        b.put(if kind==3 { 17 } else { 255 },8);
        b.put(3,4);
        b.put(usize::from(self.interlaced),1);
        b.put(usize::from(!self.interlaced),1);
        b.put(0,6);
        b.put(usize::from(!self.interlaced),1);
        b.put(0,1);
    }

    fn block(&self,b:&mut Bits,dc:&mut i32,luma:bool,coeff:[f64;64]) {
        let average = (coeff[0]/8.).round().clamp(0.,255.) as i32;
        b.dc(average-*dc,luma);
        *dc = average;
        let mut run = 0;
        for &k in &SCAN[1..] {
            let level = (coeff[k]*8./(WEIGHT[k]*self.quantizer as usize) as f64).round() as i32;
            if level==0 { run+=1; }
            else {
                b.ac(run,level);
                run = 0;
            }
        }
        b.put(2,2);
    }

    /// Input is planar 8-bit 422 in display order. P and B pictures use
    /// co-located prediction for exact repeats and intra coding elsewhere.
    pub fn encode(&self,pictures:&[Picture<'_>]) -> R<Vec<u8>> {
        let (w,h) = (self.width,self.height);
        if !(16..=720).contains(&w) || !(16..=576).contains(&h) ||
            !w.is_multiple_of(16) || !h.is_multiple_of(if self.interlaced { 32 } else { 16 }) {
            return Err(unsupported("unsupported_format","requires 16-aligned width and height up to 720x576, height multiple of 32 for interlace"));
        }
        let rate = match self.rate { Rate::Constant(r)|Rate::Variable(r) => r as usize };
        if !(400_000..=50_000_000).contains(&rate) || !rate.is_multiple_of(400) ||
            !(1..=31).contains(&self.quantizer) || pictures.is_empty() || pictures.len()>512 {
            return Err(bad("invalid H.262 rate (400 bit/s units), quantizer or picture count"));
        }
        for p in pictures {
            if p.y.len()!=w*h || p.cb.len()!=w*h/2 || p.cr.len()!=w*h/2 {
                return Err(bad("H.262 422 plane length mismatch"));
            }
        }
        let basis = std::array::from_fn(|k| std::array::from_fn(|x| {
            if k==0 { 0.5*std::f64::consts::FRAC_1_SQRT_2 }
            else { 0.5*math::cos_pi((2*x+1) as f64*k as f64/16.) }
        }));
        let mut order = vec![(0,1,0)];
        let mut prev = 0;
        while prev+1<pictures.len() {
            let next = (prev+if self.b_frames { 3 } else { 1 }).min(pictures.len()-1);
            order.push((next,2,prev));
            for i in prev+1..next { order.push((i,3,next)); }
            prev = next;
        }
        let mut b = Bits::default();
        self.sequence(&mut b,rate);
        for (index,kind,reference) in order {
            let start = b.data.len();
            self.header(&mut b,index,kind);
            let p = pictures[index];
            let q = pictures[reference];
            let repeat = kind!=1 && p.y==q.y && p.cb==q.cb && p.cr==q.cr;
            for row in 0..h/16 {
                b.start((row+1) as u8);
                b.put(self.quantizer as usize,5);
                b.put(0,1);
                let mut dc = [128;3];
                for col in 0..w/16 {
                    b.put(1,1);
                    if repeat {
                        if kind==2 { b.put(1,3); } else { b.put(2,3); }
                        if self.interlaced { b.put(2,2); }
                        b.put(3,2);
                        continue;
                    }
                    if kind==1 { b.put(1,1); } else { b.put(3,5); }
                    if self.interlaced { b.put(1,1); }
                    for (i,c) in [0,0,0,0,1,2,1,2].into_iter().enumerate() {
                        let plane = [p.y,p.cb,p.cr][c];
                        let stride = if c==0 { w } else { w/2 };
                        let x = if c==0 { col*16+i%2*8 } else { col*8 };
                        let y = row*16+(i/2%2)*if self.interlaced { 1 } else { 8 };
                        let step = stride*if self.interlaced { 2 } else { 1 };
                        let freq = transform(&plane[y*stride+x..],step,&basis);
                        self.block(&mut b,&mut dc[c],c==0,freq);
                    }
                }
            }
            let budget = rate/200;
            if b.data.len()-start>budget {
                return Err(unsupported("unsupported_format","picture exceeds 25 Hz rate budget at this quantizer"));
            }
            if matches!(self.rate,Rate::Constant(_)) {
                b.data.resize(start+budget,0);
            }
        }
        b.start(0xb7);
        Ok(b.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_rounding_is_independent_of_sample_order() {
        // DC divided by eight equals sum(samples)/64. At a half step
        // the encoder's round-to-nearest, ties-away rule rounds up.
        let basis = std::array::from_fn(|k| std::array::from_fn(|x| {
            if k==0 { 0.5*std::f64::consts::FRAC_1_SQRT_2 }
            else { 0.5*math::cos_pi((2*x+1) as f64*k as f64/16.) }
        }));
        let mut tile = [214,177,131,139,110,209,32,0].repeat(8);
        for _ in 0..8 {
            let coeff = transform(&tile,8,&basis);
            assert_eq!((coeff[0]/8.).round(),127.);
            tile.rotate_left(1);
        }
    }

    #[test]
    fn picture_boundaries_and_headers() {
        let mut enc = Encoder{width:16,height:16,rate:Rate::Constant(400_000),
            interlaced:false,quantizer:1,b_frames:true};
        let p = Picture{y:&[0;256],cb:&[128;128],cr:&[255;128]};
        let data = enc.encode(&[p;4]).unwrap();
        assert_eq!(&data[..8], &[0,0,1,179,1,0,16,19]);
        assert_eq!(&data[16..18], &[0x18,0x5c]);
        assert_eq!(&data[8022..], &[0,0,1,183]);
        for (i,(index,kind)) in [(0,1),(3,2),(1,3),(2,3)].into_iter().enumerate() {
            let pic = &data[22+i*2000..];
            assert_eq!(&pic[..4], &[0,0,1,0]);
            let word = u32::from_be_bytes(pic[4..8].try_into().unwrap());
            assert_eq!((word>>22,(word>>19)&7,(word>>3)&65535),(index,kind,3600));
        }
        assert!(enc.encode(&[]).is_err());
        assert!(enc.encode(&[p;513]).is_err());
        assert!(enc.encode(&[Picture{cr:&[],..p}]).is_err());
        enc.interlaced = true;
        assert!(enc.encode(&[p]).is_err());
        enc.interlaced = false;
        enc.quantizer = 32;
        assert!(enc.encode(&[p]).is_err());
        enc.quantizer = 31;
        enc.rate = Rate::Variable(400_001);
        assert!(enc.encode(&[p]).is_err());
        enc.rate = Rate::Variable(50_000_000);
        assert!(enc.encode(&[p;512]).is_ok());
        enc.width = 1;
        enc.height = 1;
        assert!(enc.encode(&[p]).is_err());
    }
}

mod video;
mod search;
mod coding;
mod vbv;
pub use video::{Stream,Profile,FrameRate,Scan,Output};
pub use vbv::{verify_vbv,BufferReport};
