//! VLC decoding, inverse quantization and mismatch control, H.262 §§7.2–7.5.
use super::{Bits,invalid,R,Sequence,syntax::Picture,tables::*};
use crate::math::cos_pi;

pub(super) type Code = (u16,u8,i16);

// Tables B.2–4. Flags in syntax order, from quant through intra.
pub(super) const I: &[Code] = &[(1,1,1),(1,2,17)];
pub(super) const P: &[Code] = &[
    (1,1,10),(1,2,2),(1,3,8),(3,5,1),(2,5,26),(1,5,18),(1,6,17),
];
pub(super) const B: &[Code] = &[
    (2,2,12),(3,2,14),(2,3,4),(3,3,6),(2,4,8),(3,4,10),
    (3,5,1),(2,5,30),(3,6,26),(2,6,22),(1,6,17),
];

// Expand the common short prefixes at compile time. A zero length leaves
// uncommon longer words and invalid prefixes to the general reader.
const fn prefixes(table: &[Code]) -> [(i16,u8);1024] {
    let mut map=[(0,0);1024];
    let mut i=0;
    while i<table.len() {
        let (word,len,value)=table[i];
        if len<=10 {
            let mut j=(word as usize)<<(10-len);
            while j<((word as usize+1)<<(10-len)) {
                map[j]=(value,len);
                j+=1;
            }
        }
        i+=1;
    }
    map
}

impl Bits<'_> {
    fn run_level(&mut self, one: bool) -> R<i16> {
        static MAP: [[(i16,u8);1024];2]=[prefixes(ZERO),prefixes(ONE)];
        let data=&self.data[self.pos/8..];
        if data.len()>=3 {
            let word=u32::from_be_bytes([data[0],data[1],data[2],0]);
            let (v,n)=MAP[usize::from(one)][((word<<(self.pos%8))>>22) as usize];
            if n!=0 {
                self.pos+=usize::from(n);
                return Ok(v);
            }
        }
        self.code(if one {ONE} else {ZERO})
    }

    pub(super) fn code(&mut self, table: &[Code]) -> R<i16> {
        let mut next=[0;4];
        let rest=self.data.get(self.pos/8..).unwrap_or(&[]);
        let held=rest.len().min(3);
        next[..held].copy_from_slice(&rest[..held]);
        let word=((u32::from_be_bytes(next)<<(self.pos%8))>>16) as u16;
        // No word is the beginning of another one.
        let Some(&(_,len,v))=table.iter().find(|&&(bits,len,_)| word>>(16-len)==bits) else {
            return Err(invalid(&format!("invalid VLC at bit {}",self.pos)));
        };
        self.get(usize::from(len))?;
        Ok(v)
    }

    pub(super) fn quant(&mut self, nonlinear: bool) -> R<i32> {
        let code=self.get(5)?;
        if code==0 { return Err(invalid(&format!("zero quantizer at bit {}",self.pos-5))); }
        Ok(if nonlinear {
            [0,1,2,3,4,5,6,7,8,10,12,14,16,18,20,22,24,28,32,36,40,44,48,52,56,64,72,80,88,96,104,112][code]
        } else { 2*code as i32 })
    }

    fn dc(&mut self, predictor: &mut i32, component: usize, precision: usize) -> R<i32> {
        let bits=self.code(if component==0 { LUMA } else { CHROMA })? as usize;
        if bits!=0 {
            let x=self.get(bits)? as i32;
            *predictor+=if x<(1<<(bits-1)) { x+1-(1<<bits) } else { x };
        }
        if !(0..(256<<precision)).contains(predictor) {
            return Err(invalid(&format!("DC predictor {predictor} at bit {}",self.pos)));
        }
        Ok(*predictor<<(3-precision))
    }

    fn coefficient(&mut self, first: bool, one: bool) -> R<Option<(usize,i32)>> {
        let v=if first && self.bit()? { 1 } else {
            if first { self.pos-=1; }
            self.run_level(one)? as usize
        };
        if v==0 { return Ok(None); }
        if v==usize::MAX {
            let run=self.get(6)?;
            let level=(self.get(12)? as i32^2048)-2048;
            if matches!(level,0|-2048) { return Err(invalid(&format!("escape level {level} at bit {}",self.pos-12))); }
            return Ok(Some((run,level)));
        }
        let level=(v&63) as i32;
        Ok(Some((v>>6,if self.bit()? {-level} else {level})))
    }

    pub(super) fn block(&mut self, s: &Sequence, p: Picture, dc: &mut [i32;3],
                        component: usize, intra: bool, scale: i32) -> R<[i32;64]> {
        let mut coeff=[0;64];
        if intra { coeff[0]=self.dc(&mut dc[component],component,p.precision)?; }
        let matrix=usize::from(!intra)+2*usize::from(component!=0 && s.chroma>1);
        let order=if p.alternate { &ALTERNATE } else { &ZIG };
        let mut n=usize::from(intra);
        let mut parity=coeff[0];
        while let Some((run,level))=self.coefficient(n==0,intra && p.intra_vlc)? {
            n+=run;
            if n>=64 { return Err(invalid(&format!("coefficient position {n} at bit {}",self.pos))); }
            let k=order[n];
            let q=2*level+if intra { 0 } else { level.signum() };
            coeff[k]=(q*i32::from(s.weights[matrix][k])*scale/32).clamp(-2048,2047);
            parity^=coeff[k];
            n+=1;
        }
        // For an integral constant block, a unit mismatch term changes
        // each sample by less than a quarter before final rounding.
        if n==1 && intra && coeff[0]%8==0 { return Ok([coeff[0]/8;64]); }
        coeff[63]^=1-(parity&1);
        Ok(inverse(&coeff))
    }
}

// Annex A cosine matrix, Q14 relative to the DC weight.
// Of the two adjacent integers at unit magnitude, 16383 with the final
// half-step applied in the DC term agreed with the generated I-picture tests.
pub(super) fn basis() -> &'static [[i32;8];8] {
    static MATRIX: std::sync::OnceLock<[[i32;8];8]> = std::sync::OnceLock::new();
    MATRIX.get_or_init(|| std::array::from_fn(|x| std::array::from_fn(|u| {
        if u==0 { 16383 } else if u==4 { if (x+1)&2==0 {16383} else {-16383} } else {
            (16384.0*std::f64::consts::SQRT_2*cos_pi(((2*x+1)*u) as f64/16.0)).round() as i32
        }
    })))
}

fn inverse(coeff: &[i32;64]) -> [i32;64] {
    let matrix=basis();
    let mut h=[0i64;64];
    let mut out=[0;64];
    for v in 0..8 {
        if coeff[v*8+1..v*8+8].iter().all(|&x| x==0) { h[v*8..v*8+8].fill(i64::from(coeff[v*8])*8); continue; }
        for x in 0..8 {
            let mut sum=1024;
            for u in 0..8 { sum+=coeff[v*8+u]*matrix[x][u]; }
            h[v*8+x]=i64::from(sum>>11);
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut sum=32i64*16383;
            for v in 0..8 { sum+=h[v*8+x]*i64::from(matrix[y][v]); }
            out[y*8+x]=(sum>>20).clamp(-256,255) as i32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_free() {
        for table in [ADDRESS,I,P,B,MOTION,PATTERN,LUMA,CHROMA,ZERO,ONE] {
            for &(code,len,value) in table {
                let data=(code<<(16-len)).to_be_bytes();
                let mut b=Bits { data:&data,pos:0 };
                assert_eq!(b.code(table).unwrap(),value);
                assert_eq!(b.pos,len as usize);
            }
        }
    }

    #[test]
    fn annex_a_set() {
        for dc in -2048i32..2048 {
            let mut input=[0;64];
            input[0]=dc;
            input[63]=1-(dc&1);
            let got=inverse(&input);
            for (i,v) in got.iter().enumerate() {
                let c=|n| cos_pi(((2*n+1)*7) as f64/16.0);
                let expected=(f64::from(dc)/8.0+f64::from(input[63])*c(i/8)*c(i%8)/4.0).round() as i32;
                assert!(v.abs_diff(expected.clamp(-256,255))<=1);
            }
        }
    }

    #[test]
    fn signed_and_first() {
        let mut b=Bits { data:&[0b1110_0000],pos:0 };
        assert_eq!(b.coefficient(true,false).unwrap(),Some((0,-1)));
        assert_eq!(b.coefficient(false,false).unwrap(),None);
        let mut b=Bits { data:&[0b0010_0000],pos:0 };
        assert_eq!(b.dc(&mut 128,0,0).unwrap(),1032);
        let mut b=Bits { data:&[4,0,0],pos:0 };
        assert!(b.coefficient(true,false).is_err());
    }
}
