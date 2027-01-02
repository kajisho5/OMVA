//! H.262 sections 7.2 through 7.6 and Annex B.
use super::{Bits,SCAN,WEIGHT,math,video::{Patch,Shape},search::{Mode,Pair,Vector}};

// Table B.9, indexed by the first six coded-block flags.
const PATTERN:[(usize,usize);64] = [
    (1,9),(11,5),(9,5),(13,6),(13,4),(23,7),(19,7),(31,8),
    (12,4),(22,7),(18,7),(30,8),(19,5),(27,8),(23,8),(19,8),
    (11,4),(21,7),(17,7),(29,8),(17,5),(25,8),(21,8),(17,8),
    (15,6),(15,8),(13,8),(3,9),(15,5),(11,8),(7,8),(7,9),
    (10,4),(20,7),(16,7),(28,8),(14,6),(14,8),(12,8),(2,9),
    (16,5),(24,8),(20,8),(16,8),(14,5),(10,8),(6,8),(6,9),
    (18,5),(26,8),(22,8),(18,8),(13,5),(9,8),(5,8),(5,9),
    (12,5),(8,8),(4,8),(4,9),(7,3),(10,5),(8,5),(12,6),
];

impl Bits {
    fn increment(&mut self,mut n:usize) {
        const ADDRESS:[(usize,usize);33] = [
            (1,1),(3,3),(2,3),(3,4),(2,4),(3,5),(2,5),(7,7),(6,7),
            (11,8),(10,8),(9,8),(8,8),(7,8),(6,8),(23,10),(22,10),(21,10),
            (20,10),(19,10),(18,10),(35,11),(34,11),(33,11),(32,11),(31,11),
            (30,11),(29,11),(28,11),(27,11),(26,11),(25,11),(24,11),
        ];
        while n>33 { self.put(8,11); n-=33; }
        let (value,length) = ADDRESS[n-1];
        self.put(value,length);
    }

    fn displacement(&mut self,diff:i32) {
        // f_code 3 gives two residual bits and a period of 128 half samples.
        let d = (diff+64).rem_euclid(128)-64;
        if d==0 { self.put(1,1); return; }
        let m = d.unsigned_abs() as usize-1;
        let (v,len) = [(2,3),(2,4),(2,5),(6,7),(10,8),(8,8),(6,8),(22,10),
            (20,10),(18,10),(34,11),(32,11),(30,11),(28,11),(26,11),(24,11)][m/4];
        self.put(v+usize::from(d<0),len);
        self.put(m&3,2);
    }

    fn vectors(&mut self,m:Mode,previous:&mut [Pair;2]) {
        for (pmv,pair) in previous.iter_mut().zip([m.forward,m.backward]) {
            if let Some(v) = pair {
                for i in 0..if m.fields { 2 } else { 1 } {
                    if m.fields { self.put(v[i].bottom as usize,1); }
                    self.displacement(v[i].x-pmv[i].x);
                    self.displacement(v[i].y-(pmv[i].y>>usize::from(m.fields)));
                }
                *pmv = v.map(|v| Vector { y:v.y<<usize::from(m.fields),..v });
            }
        }
    }

    fn coefficients(&mut self,levels:&[i32;64],intra:bool) {
        let mut run = 0;
        for &k in &SCAN[usize::from(intra)..] {
            let v = levels[k];
            if v==0 { run+=1; continue; }
            if k==0 && v.abs()==1 { self.put(2+usize::from(v<0),2); }
            else { self.ac(run,v); }
            run = 0;
        }
        self.put(2,2);
    }

    fn position(&self) -> usize { self.data.len()*8-(8-self.used)%8 }
}

pub(super) struct Slice {
    pub prev:[Pair;2],
    dc:[i32;3],
    skip:usize,
    last_mode:Mode,
}

impl Slice {
    pub fn new() -> Self {
        Self { prev:Default::default(),dc:[128;3],skip:0,last_mode:Mode::default() }
    }

    pub fn write(&mut self,b:&mut Bits,mb:&Macroblock,kind:usize,shape:Shape,x:usize) -> usize {
        let m = mb.mode;
        let pattern = mb.pattern;
        let coded = usize::from(pattern!=0);
        let skip = if kind==2 { m.still() } else { !m.fields && m==self.last_mode };
        if !m.intra() && skip && pattern==0 && x!=0 && x+1<shape.cols {
            self.skip+=1;
            self.dc = [128;3];
            if kind==2 { self.prev = Default::default(); }
            return 0;
        }
        let start = b.position();
        b.increment(self.skip+1);
        self.skip = 0;
        self.last_mode = m;
        if m.intra() {
            if kind==1 { b.put(1,1); } else { b.put(3,5); }
            self.prev = Default::default();
        } else {
            self.dc = [128;3];
            if kind==2 { b.put(1,if coded==1 { 1 } else { 3 }); }
            else {
                let n = match (m.forward,m.backward) {
                    (Some(_),Some(_)) => 2, (None,Some(_)) => 3, _ => 4,
                };
                b.put(2+coded,n);
            }
            if shape.interlaced { b.put(if m.fields { 1 } else { 2 },2); }
        }
        if shape.interlaced && (m.intra() || coded!=0) { b.put(mb.field_dct as usize,1); }
        if !m.intra() {
            b.vectors(m,&mut self.prev);
            if coded!=0 {
                let (code,bits) = PATTERN[pattern>>2];
                b.put(code,bits);
                if shape.full { b.put(pattern&3,2); }
            }
        }
        for (i,block) in mb.levels.iter().enumerate().take(if shape.full { 8 } else { 6 }) {
            if m.intra() {
                let c = if i<4 { 0 } else { 1+i%2 };
                b.dc(block[0]-self.dc[c],c==0);
                self.dc[c] = block[0];
            } else if pattern&(128>>i)==0 { continue; }
            b.coefficients(block,m.intra());
        }
        b.position()-start
    }
}

type Matrix = [[i32;8];8];

pub(super) struct Dct { basis:Matrix,transpose:Matrix }

fn apply(input:&[i32;64],basis:&Matrix) -> [i32;64] {
    // Fourteen fractional bits in each pass, full precision between passes.
    let mut tmp = [[0i32;8];8];
    for j in 0..8 {
        for u in 0..8 {
            for i in 0..8 { tmp[u][j]+=input[j*8+i]*basis[u][i]; }
        }
    }
    std::array::from_fn(|k| {
        let mut v = 1i64<<27;
        for j in 0..8 { v+=i64::from(tmp[k%8][j])*i64::from(basis[k/8][j]); }
        (v>>28) as i32
    })
}

impl Dct {
    pub fn new() -> Self {
        let basis:Matrix = std::array::from_fn(|k| std::array::from_fn(|i| {
            if k==0 { 5793 } else { (8192.*math::cos_pi(((2*i+1)*k) as f64/16.)).round() as i32 }
        }));
        let transpose = std::array::from_fn(|i| std::array::from_fn(|j| basis[j][i]));
        Self { basis,transpose }
    }

    fn block(&self,values:[i32;64],intra:bool,q:i32,levels:&mut [i32;64]) -> [i32;64] {
        if values.iter().all(|&v| v==0) { return [0;64]; }
        let sum:i32 = values.iter().sum();
        let mut freq = if values.iter().all(|&x| x==values[0]) { [0;64] } else { apply(&values,&self.basis) };
        freq[0] = (sum+4)>>3;
        for (i,v) in freq.iter_mut().enumerate() {
            if i==0 && intra {
                levels[i] = (sum+32)>>6;
                *v = levels[i]*8;
            } else if *v!=0 {
                let level = if intra {
                    let step = WEIGHT[i] as i32*q;
                    (v.abs()*8+step/2)/step
                } else { v.abs()/(2*q) };
                let l = v.signum()*level.min(2047);
                levels[i] = l;
                let decoded = if intra { l*WEIGHT[i] as i32*q/8 } else { (2*l+l.signum())*q };
                *v = decoded.clamp(-2048,2047);
            }
        }
        if freq[1..].iter().all(|&x| x==0) && freq[0]%8==0 { return [freq[0]/8;64]; }
        if freq.iter().sum::<i32>()&1==0 { freq[63]^=1; }
        let decoded = apply(&freq,&self.transpose);
        if !intra && decoded.iter().all(|&v| v==0) { levels.fill(0); }
        decoded
    }
}

pub(super) struct Macroblock {
    pub mode:Mode,pub pixels:Patch,levels:[[i32;64];8],pattern:usize,field_dct:bool,
}

impl Macroblock {
    pub fn new(src:&Patch,pred:Patch,mode:Mode,shape:Shape,q:u8,dct:&Dct) -> Self {
        let mut levels = [[0;64];8];
        let mut pattern = 0;
        let mut pixels = pred;
        let residual = |i:usize| i32::from(src[i])-i32::from(pred[i]);
        let field_dct = shape.interlaced && {
            let energy = |stride| (32..256).map(|i| (residual(i)-residual(i-stride)).abs()).sum::<i32>();
            energy(32)<energy(16)
        };
        for (k,level) in levels.iter_mut().enumerate().take(if shape.full { 8 } else { 6 }) {
            let c = if k<4 { 0 } else { 1+k%2 };
            let (start,w,h) = shape.planes()[c];
            let field = field_dct && h==16;
            let x = if k<4 { k%2*8 } else { 0 };
            let y = k/2%2*if field { 1 } else { 8 };
            let addr = |i:usize| start+(y+((i/8)<<usize::from(field)))*w+x+i%8;
            let values = std::array::from_fn(|i| residual(addr(i)));
            let block = dct.block(values,mode.intra(),q.into(),level);
            if level.iter().any(|&l| l!=0) { pattern|=128>>k; }
            for (i,v) in block.into_iter().enumerate() {
                let p = addr(i);
                pixels[p] = (i32::from(pred[p])+v).clamp(0,255) as u8;
            }
        }
        Self { mode,pixels,levels,pattern,field_dct }
    }
}
