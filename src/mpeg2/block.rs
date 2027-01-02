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

// The index holds the first log2(N) bits. Tables B.14–15 also have
// words of 12–16 bits, all starting with seven zeros. Store those
// separately, indexed by just the next nine bits.
struct Book<const N: usize>([(i16,u8);N]);

impl<const N: usize> Book<N> {
    const fn new(table: &[Code], skip: u32) -> Self {
        let mut map=[(0,0);N];
        let mut i=0;
        while i<table.len() {
            let (word,len,value)=table[i];
            let bits=len as u32;
            if (skip==0 && bits<=N.ilog2()) || (skip==7 && bits>10) {
                let shift=N.ilog2()+skip-bits;
                let mut j=(word as usize)<<shift;
                while j<((word as usize+1)<<shift) {
                    map[j]=(value,len);
                    j+=1;
                }
            }
            i+=1;
        }
        Self(map)
    }

    #[inline(always)]
    fn at(&self, word: u32) -> (i16,u8) { self.0[(word>>(32-N.ilog2())) as usize] }
}

impl Bits<'_> {
    // At any alignment four bytes cover a complete 24-bit escape.
    // Pad the preview only. Taking a truncated code must still fail.
    #[inline(always)]
    fn preview(&self) -> u32 {
        let data=&self.data[self.pos/8..];
        let word=if let Some(bytes)=data.first_chunk::<4>() { *bytes } else {
            let mut part=[0;4];
            part[..data.len()].copy_from_slice(data);
            part
        };
        u32::from_be_bytes(word)<<(self.pos%8)
    }

    #[inline(always)]
    fn take(&mut self, n: usize) -> R<()> {
        if n<=self.data.len().saturating_mul(8).saturating_sub(self.pos) {
            self.pos+=n;
            Ok(())
        } else if self.pos.checked_add(n).is_none() {
            Err(invalid("bit position overflow"))
        } else { self.get(n).map(|_| ()) }
    }

    #[cold]
    fn bad_code<T>(&self) -> R<T> {
        Err(invalid(&format!("invalid VLC at bit {}",self.pos)))
    }

    #[inline]
    fn short<const N: usize>(&mut self, table: &Book<N>) -> R<i16> {
        let (value,n)=table.at(self.preview());
        if n==0 { return self.bad_code(); }
        self.take(n as usize)?;
        Ok(value)
    }

    pub(super) fn address(&mut self) -> R<i16> {
        static BOOK: Book<2048> =Book::new(ADDRESS,0);
        self.short(&BOOK)
    }

    pub(super) fn motion_code(&mut self) -> R<i16> {
        static BOOK: Book<2048> =Book::new(MOTION,0);
        self.short(&BOOK)
    }

    pub(super) fn pattern(&mut self) -> R<i16> {
        static BOOK: Book<512> =Book::new(PATTERN,0);
        self.short(&BOOK)
    }

    pub(super) fn flags(&mut self, kind: usize) -> R<i16> {
        static BOOKS: [Book<64>;3]=[Book::new(I,0),Book::new(P,0),Book::new(B,0)];
        self.short(&BOOKS[kind-1])
    }

    #[cfg(test)]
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
        static BOOKS: [Book<1024>;2]=[Book::new(LUMA,0),Book::new(CHROMA,0)];
        let word=self.preview();
        let (bits,n)=BOOKS[usize::from(component!=0)].at(word);
        self.take(n as usize+bits as usize)?;
        if bits!=0 {
            let x=((word<<n)>>(32-bits)) as i32;
            *predictor+=if x<(1<<(bits-1)) { x+1-(1<<bits) } else { x };
        }
        if !(0..(256<<precision)).contains(predictor) {
            return Err(invalid(&format!("DC predictor {predictor} at bit {}",self.pos)));
        }
        Ok(*predictor<<(3-precision))
    }

    #[inline(always)]
    fn coefficient(&mut self, first: bool, one: bool) -> R<Option<(usize,i32)>> {
        static SHORT: [Book<1024>;2]=[Book::new(ZERO,0),Book::new(ONE,0)];
        static LONG: [Book<512>;2]=[Book::new(ZERO,7),Book::new(ONE,7)];
        let word=self.preview();
        let (v,len)=if first && word>>31!=0 { (1,1) }
            else if word>>25==0 { LONG[one as usize].at(word<<7) }
            else { SHORT[one as usize].at(word) };
        if len==0 {
            if first && self.pos/8==self.data.len() { self.bit()?; }
            return self.bad_code();
        }
        if v<=0 {
            if v==0 { self.take(len as usize)?; return Ok(None); }
            self.take(24)?;
            let run=(word>>20)&63;
            let level=(word as i32)<<12>>20;
            if matches!(level,0|-2048) { return Err(invalid(&format!("escape level {level} at bit {}",self.pos-12))); }
            return Ok(Some((run as usize,level)));
        }
        self.take(len as usize+1)?;
        let level=i32::from(v&63);
        let sign=(word as i32)<<len>>31;
        Ok(Some(((v>>6) as usize,(level^sign)-sign)))
    }

    pub(super) fn block(&mut self, s: &Sequence, p: Picture, dc: &mut [i32;3],
                        component: usize, intra: bool, scale: i32) -> R<[i32;64]> {
        let mut coeff=[0;64];
        if intra { coeff[0]=self.dc(&mut dc[component],component,p.precision)?; }
        let matrix=usize::from(!intra)+2*usize::from(component!=0 && s.chroma>1);
        let order=if p.alternate { &ALTERNATE } else { &ZIG };
        let weights=&s.weights[matrix];
        let mut n=usize::from(intra);
        let mut parity=coeff[0];
        let mut total=parity;
        while let Some((run,level))=self.coefficient(n==0,intra && p.intra_vlc)? {
            n+=run;
            if n>=64 { return Err(invalid(&format!("coefficient position {n} at bit {}",self.pos))); }
            let k=order[n];
            let q=2*level+if intra { 0 } else { level.signum() };
            coeff[k]=(q*i32::from(weights[k])*scale/32).clamp(-2048,2047);
            parity^=coeff[k];
            total+=coeff[k].abs();
            n+=1;
        }
        // For an integral constant block, a unit mismatch term changes
        // each sample by less than a quarter before final rounding.
        if n==1 && intra && coeff[0]%8==0 { return Ok([coeff[0]/8;64]); }
        coeff[63]^=1-(parity&1);
        Ok(transform(&coeff,total+1))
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

// The eight columns of the cosine matrix come in symmetric pairs
// of outputs. For a pair x and 7-x the even terms agree and the odd
// terms differ only in sign. Keep the original rounding at each pass.
const C: [i32;8]=[16383,22725,21407,19266,16383,12873,8867,4520];

#[inline(always)]
fn line([a,b,c,d,e,f,g,h]: [i32;8], bias: i32) -> [i32;8] {
    let ac=a.wrapping_mul(C[0]).wrapping_add(bias);
    let ec=e.wrapping_mul(C[4]);
    let u=ac.wrapping_add(ec);
    let v=ac.wrapping_sub(ec);
    let x=c.wrapping_mul(C[2]).wrapping_add(g.wrapping_mul(C[6]));
    let y=c.wrapping_mul(C[6]).wrapping_sub(g.wrapping_mul(C[2]));
    let even=[u.wrapping_add(x),v.wrapping_add(y),v.wrapping_sub(y),u.wrapping_sub(x)];
    let odd=|k: [i32;4]| b.wrapping_mul(k[0]).wrapping_add(d.wrapping_mul(k[1]))
        .wrapping_add(f.wrapping_mul(k[2])).wrapping_add(h.wrapping_mul(k[3]));
    let odd=[
        odd([C[1],C[3],C[5],C[7]]),odd([C[3],-C[7],-C[1],-C[5]]),
        odd([C[5],-C[1],C[7],C[3]]),odd([C[7],-C[5],C[3],-C[1]]),
    ];
    let mut out=[0;8];
    for i in 0..4 {
        out[i]=even[i].wrapping_add(odd[i]);
        out[7-i]=even[i].wrapping_sub(odd[i]);
    }
    out
}

#[cold]
fn wide(h: &[[i32;8];8]) -> [i32;64] {
    let matrix=basis();
    let mut out=[0;64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum=32i64*16383;
            for v in 0..8 { sum+=i64::from(h[v][x])*i64::from(matrix[y][v]); }
            out[y*8+x]=(sum>>20).clamp(-256,255) as i32;
        }
    }
    out
}

// Saturation limits the first pass to 8*2048*22725+1024.
// With sum |coeff| <= 8192 the second pass is bounded by
// (8192*22725/2048 + 8)*22725 + 32*16383, also inside i32.
// A row with only DC uses 8*DC, within the same bound.
fn transform(coeff: &[i32;64], total: i32) -> [i32;64] {
    let mut h=[[0;8];8];
    for (row,t) in coeff.as_chunks::<8>().0.iter().zip(&mut h) {
        *t=if row[1..].iter().all(|&x| x==0) { [row[0]*8;8] }
           else { line(*row,1024).map(|x| x>>11) };
    }
    if total>8192 { return wide(&h); }
    let mut out=[0;64];
    for x in 0..8 {
        let col=std::array::from_fn(|y| h[y][x]);
        let data=line(col,32*16383);
        for y in 0..8 { out[y*8+x]=(data[y]>>20).clamp(-256,255); }
    }
    out
}

#[cfg(test)]
fn inverse(coeff: &[i32;64]) -> [i32;64] {
    transform(coeff,coeff.iter().map(|v| v.abs()).sum())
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

    #[test]
    fn short_codes_and_end_of_input() {
        for (i,table) in [ADDRESS,MOTION,PATTERN,I,P,B].into_iter().enumerate() {
            for word in 0u32..2048 {
                let offset=word as usize%8;
                let bytes=(word<<(21-offset)).to_be_bytes();
                for len in 1..=4 {
                    let data=&bytes[..len];
                    let mut direct=Bits {data,pos:offset};
                    let mut fast=Bits {data,pos:offset};
                    let got=match i {
                        0 => fast.address(),
                        1 => fast.motion_code(),
                        2 => fast.pattern(),
                        _ => fast.flags(i-2),
                    };
                    let want=direct.code(table);
                    assert_eq!(got.map_err(|e| e.message),want.map_err(|e| e.message));
                    assert_eq!(fast.pos,direct.pos);
                }
            }
        }
    }

    #[test]
    fn signed_run_level_tables() {
        for (i,table) in [ZERO,ONE].into_iter().enumerate() {
            for &(code,len,v) in table {
                for offset in 0..8 {
                    for sign in [false,true] {
                        let (tail,size,want)=match v {
                            0 => (0,0,None),
                            -1 => {
                                let value=if sign { -2047 } else { 2047 };
                                ((57<<12)|(value as u32&4095),18,Some((57,value)))
                            }
                            _ => (sign as u32,1,Some(((v>>6) as usize,i32::from(v&63)*if sign {-1} else {1}))),
                        };
                        let end=offset+len as usize+size;
                        let data=(((u32::from(code)<<size)|tail)<<(32-end)).to_be_bytes();
                        let mut b=Bits {data:&data,pos:offset};
                        assert_eq!(b.coefficient(false,i!=0).unwrap(),want);
                        assert_eq!(b.pos,end);
                    }
                }
            }
        }
        let mut b=Bits {data:&[],pos:0};
        assert!(b.coefficient(true,false).unwrap_err().message.contains("unexpected end"));
        for level in [0,2048] {
            let mut b=Bits {data:&(0x04000000u32|(level<<8)).to_be_bytes(),pos:0};
            assert!(b.coefficient(false,false).unwrap_err().message.contains("escape level"));
            assert_eq!(b.pos,24);
        }
    }

    // Direct matrix products, including the row DC rule and the bias
    // and shift of each pass, independent of the paired implementation.
    fn direct(coeff: &[i32;64]) -> [i32;64] {
        let m=basis();
        let mut h=[[0;8];8];
        for (row,t) in coeff.as_chunks::<8>().0.iter().zip(&mut h) {
            for x in 0..8 {
                let sum=(0..8).map(|u| row[u]*m[x][u]).sum::<i32>();
                t[x]=if row[1..].iter().all(|&v| v==0) { row[0]*8 } else { (sum+1024)>>11 };
            }
        }
        std::array::from_fn(|i| {
            let sum=(0..8).map(|v| i64::from(h[v][i%8])*i64::from(m[i/8][v])).sum::<i64>();
            ((sum+32*16383)>>20).clamp(-256,255) as i32
        })
    }

    #[test]
    fn paired_idct_matches_matrix() {
        for k in 0..64 {
            for value in [-2048,-1,1,2047] {
                let mut input=[0;64];
                input[k]=value;
                assert_eq!(inverse(&input),direct(&input));
            }
        }
        let mut seed=137u32;
        for i in 0..512 {
            let input=std::array::from_fn(|_| {
                seed^=seed<<13;
                seed^=seed>>17;
                seed^=seed<<5;
                (seed as i32)>>(20+i%10)
            });
            assert_eq!(inverse(&input),direct(&input));
        }
        for last in [0,1] {
            let mut input=[0;64];
            input[..4].fill(-2048);
            input[63]=last;
            assert_eq!(inverse(&input),direct(&input));
        }
    }
}
