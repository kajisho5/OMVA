//! Binary arithmetic decoding (§9.3). Context numbers in the syntax
//! decoder are table numbers and increments, as in Tables 51 and 130.
use super::*;
use contexts::TABLES;

#[derive(Clone,Copy,Default)]
struct State {
    fast: u32, slow: u32, shift0: u32, shift1: u32,
}

impl State {
    fn init(value: u8, shift: u8, qp: i32) -> Self {
        let m = (value >> 3) as i32-4;
        let n = (value&7) as i32*18+1;
        let pre = (((m*(qp.clamp(0,63)-16)) >> 1)+n).clamp(1,127) as u32;
        let shift0 = (shift >> 2) as u32+2;
        let shift1 = (shift&3) as u32+3+shift0;
        Self { fast:pre<<3,slow:pre<<7,shift0,shift1 }
    }

    fn adapt(&mut self, bin: u32) {
        self.fast = self.fast-(self.fast>>self.shift0)+((1023*bin)>>self.shift0);
        self.slow = self.slow-(self.slow>>self.shift1)+((16383*bin)>>self.shift1);
    }
}

#[derive(Clone)]
pub(super) struct Models {
    state: [State;378],
    start: [usize;75],
}

impl Models {
    pub fn new(kind: u32, swap: bool, qp: i32) -> Self {
        let init = match kind { 2 => 0,1 => 1+swap as usize,_ => 2-swap as usize };
        let mut model = Self { state:[State::default();378],start:[0;75] };
        let mut at = 0;
        for (i,&(shifts,values)) in TABLES.iter().enumerate() {
            let len = shifts.len();
            let first = 3-values.len()/len;
            model.start[i] = at;
            if init >= first {
                let base = (init-first)*len;
                for (j,&shift) in shifts.iter().enumerate() {
                    model.state[at+j] = State::init(values[base+j],shift,qp);
                }
            }
            at += len;
        }
        model
    }
}

pub(super) struct Cabac<'a> {
    data: &'a [u8],
    bits: Reader<'a>,
    range: u32, offset: u32,
    pub models: Models,
}

impl<'a> Cabac<'a> {
    pub fn new(data: &'a [u8], models: Models) -> R<Self> {
        let mut bits = Reader::new(data);
        let offset = bits.u(9)?;
        check(offset < 510,"VVC CABAC offset outside initial interval")?;
        Ok(Self { data,bits,range:510,offset,models })
    }

    pub fn pos(&self) -> usize { self.bits.pos() }

    pub fn bin(&mut self, table: usize, inc: usize) -> R<bool> {
        let t = table-52;
        check(inc < TABLES[t].0.len(),"invalid VVC context increment")?;
        let s = &mut self.models.state[self.models.start[t]+inc];
        check(s.shift0 != 0,"VVC inter context in intra slice")?;
        let p = s.slow+(s.fast<<4);
        let mps = p>>14;
        let small = if mps == 0 { p } else { 32767-p };
        let lps = (((self.range>>5)*(small>>9))>>1)+4;
        self.range -= lps;
        let mut bit = mps;
        if self.offset >= self.range {
            self.offset -= self.range;
            self.range = lps;
            bit ^= 1;
        }
        s.adapt(bit);
        if self.range < 256 {
            let n = self.range.leading_zeros()-23;
            self.range <<= n;
            self.offset = (self.offset<<n) | self.bits.u(n)?;
        }
        Ok(bit != 0)
    }

    pub fn bypass(&mut self) -> R<bool> {
        self.offset = (self.offset<<1)|self.bits.u(1)?;
        let one = self.offset >= self.range;
        if one { self.offset -= self.range; }
        Ok(one)
    }

    pub fn bits(&mut self, n: u32) -> R<u32> {
        check(n <= 32,"oversized VVC bypass code")?;
        let mut value = 0;
        for _ in 0..n { value = (value<<1)|self.bypass()? as u32; }
        Ok(value)
    }

    pub fn unary(&mut self, max: u32) -> R<u32> {
        let mut n = 0;
        while n < max && self.bypass()? { n += 1; }
        Ok(n)
    }

    // n is the number of symbols, including zero.
    pub fn truncated(&mut self, n: u32) -> R<u32> {
        check(n > 0 && n < 1<<31,"invalid VVC truncated binary alphabet")?;
        let k = n.ilog2();
        let split = (2<<k)-n;
        let v = self.bits(k)?;
        if v < split { Ok(v) } else { Ok(2*v+self.bypass()? as u32-split) }
    }

    pub fn eg(&mut self, k: u32) -> R<u32> {
        let mut len = k;
        while self.bypass()? {
            len += 1;
            check(len <= 30,"VVC CABAC Exp-Golomb overflow")?;
        }
        Ok((1<<len)-(1<<k)+self.bits(len)?)
    }

    pub fn remainder(&mut self, rice: u32, range: u32) -> R<u32> {
        check(rice <= 12 && (15..=20).contains(&range),"invalid VVC coefficient coding range")?;
        let prefix = self.unary(6)?;
        if prefix < 6 { return Ok((prefix<<rice)+self.bits(rice)?); }
        let limit = 26-range;
        let ext = self.unary(limit)?;
        let len = if ext == limit { range } else { ext+rice+1 };
        Ok((6<<rice)+(((1<<ext)-1)<<(rice+1))+self.bits(len)?)
    }

    // §9.3.4.3.5. The alignment one is already in the offset register.
    pub fn terminate(&mut self) -> R<usize> {
        check(self.offset >= self.range-2,"missing VVC CABAC termination")?;
        let last = self.bits.pos()-1;
        check((self.data[last/8]>>(7-last%8))&1 == 1,"missing VVC CABAC stop bit")?;
        self.bits.align()?;
        Ok(self.bits.pos()/8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_dimensions_and_sums() {
        let mut totals = [0;4];
        for &(h,v) in &TABLES {
            assert!(matches!(v.len()/h.len(),2|3));
            assert_eq!(v.len()%h.len(),0);
            assert!(v.iter().all(|&x| x < 64));
            totals[0] += v.len();
            totals[1] += v.iter().map(|&x| x as usize).sum::<usize>();
            totals[2] += h.len();
            totals[3] += h.iter().map(|&x| x as usize).sum::<usize>()*(v.len()/h.len());
        }
        assert_eq!(totals,[1097,31128,378,6907]);
    }

    #[test]
    fn two_adaptation_rates_and_slice_init_swap() {
        let mut s = State::init(60,0,16);
        assert_eq!((s.fast,s.slow,s.shift0,s.shift1),(584,9344,2,5));
        s.adapt(0);
        assert_eq!((s.fast,s.slow),(438,9052));
        s.adapt(1);
        assert_eq!((s.fast,s.slow),(584,9281));
        let p = Models::new(1,true,16);
        let b = Models::new(0,false,16);
        for (x,y) in p.state.iter().zip(&b.state) { assert_eq!((x.fast,x.slow),(y.fast,y.slow)); }
        assert_eq!(p.state[0].fast,19*8);
    }

    #[test]
    fn interval_sides_and_renormalization() {
        // Table 57, I slice at QP 16. pState = 18688, MPS 1, LPS range 206.
        for (offset,one,range,next) in [(303,true,304,303),(304,false,412,1)] {
            let bytes = ((offset as u16)<<7|64).to_be_bytes();
            let mut c = Cabac::new(&bytes,Models::new(2,false,16)).unwrap();
            assert_eq!(c.bin(57,0).unwrap(),one);
            assert_eq!((c.range,c.offset),(range,next));
        }
    }

    #[test]
    fn termination_consumes_the_last_offset_bit() {
        for (bytes,ok) in [([254,128],true),([254,0],false),([254,129],false),([0,128],false)] {
            let mut c = Cabac::new(&bytes,Models::new(2,false,22)).unwrap();
            assert_eq!(c.terminate().is_ok(),ok);
        }
        assert!(Cabac::new(&[255,0],Models::new(2,false,22)).is_err());
    }
}
