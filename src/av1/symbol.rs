//! Tile arithmetic decoder (§8.2).

use super::*;

pub(super) struct Symbols<'a> {
    bytes: &'a [u8],
    consumed: usize,
    queued: u32,
    range: u32,
    value: u64,
    adapt: bool,
}

impl<'a> Symbols<'a> {
    pub fn new(bytes: &'a [u8], adapt: bool) -> R<Self> {
        require(!bytes.is_empty(), "empty AV1 tile")?;
        let mut head = [0;8];
        let n = bytes.len().min(7);
        head[..n].copy_from_slice(&bytes[..n]);
        let value = (!u64::from_be_bytes(head) >> 1) & !127;
        Ok(Self {bytes,consumed:0,queued:41,range:32768,value,adapt})
    }

    pub fn position(&self) -> usize { self.consumed }

    pub fn finish(self) -> R<()> {
        let mut bits = Bits::new(self.bytes);
        bits.skip(self.consumed)?;
        trailing(&mut bits)
    }

    // §8.2.6 appends the complement of the next bits, padding the
    // original stream with zeroes. Keep the interval in the upper 16
    // bits and shift in those complements directly. Initialization
    // consumes 15 of 56 bits. Refills always start on byte boundaries.
    fn refill(&mut self) {
        let at = (self.consumed+15+self.queued as usize)/8;
        let mut buf = [0;4];
        if let Some(data) = self.bytes.get(at..) {
            let n = data.len().min(4);
            buf[..n].copy_from_slice(&data[..n]);
        }
        self.value |= u64::from(!u32::from_be_bytes(buf)) << (16-self.queued);
        self.queued += 32;
    }

    #[inline]
    fn narrow(&mut self, lower: u32, upper: u32) -> R<()> {
        let range = upper-lower;
        let shift = 15-range.ilog2();
        self.consumed += shift as usize;
        require(self.consumed < self.bytes.len()*8,"end of AV1 tile before final symbol")?;
        self.value = (self.value-(u64::from(lower)<<48)) << shift;
        self.range = range << shift;
        self.queued -= shift;
        if self.queued < 15 { self.refill(); }
        Ok(())
    }

    #[inline]
    pub fn read(&mut self, cdf: &mut [u16]) -> R<usize> {
        let symbol = self.fixed(cdf)?;
        if self.adapt { adapt(cdf,symbol); }
        Ok(symbol)
    }

    #[inline]
    pub fn fixed(&mut self, cdf: &[u16]) -> R<usize> {
        if cdf.len()==3 {
            let split = ((self.range >> 8)*((32768-u32::from(cdf[0])) >> 6) >> 1)+4;
            let second = (self.value>>48) < u64::from(split);
            let (lo,hi) = if second {(0,split)} else {(split,self.range)};
            self.narrow(lo,hi)?;
            return Ok(usize::from(second));
        }
        let n = cdf.len()-1;
        let mut upper = self.range;
        for (i,&p) in cdf[..n].iter().enumerate() {
            let f = (32768-p as u32) >> 6;
            let lower = ((self.range >> 8)*f >> 1) + 4*(n-i-1) as u32;
            if (self.value>>48) as u32 >= lower {
                self.narrow(lower,upper)?;
                return Ok(i);
            }
            upper = lower;
        }
        Err(invalid("no AV1 symbol interval"))
    }

    pub fn bit(&mut self) -> R<bool> {
        Ok(self.fixed(&[16384,32768,0])? != 0)
    }

    pub fn literal(&mut self, n: u32) -> R<u32> {
        let mut x = 0;
        for _ in 0..n { x = 2*x + self.bit()? as u32; }
        Ok(x)
    }
}

#[inline]
fn adapt(cdf: &mut [u16], symbol: usize) {
    let n = cdf.len()-1;
    let count = cdf[n];
    let rate = 3 + (count > 15) as u32 + (count > 31) as u32 + n.ilog2().min(2);
    for (i,v) in cdf[..n-1].iter_mut().enumerate() {
        if i < symbol { *v -= *v >> rate; }
        else { *v += (32768-*v) >> rate; }
    }
    cdf[n] = (count+1).min(32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdf::Cdfs;

    #[test]
    fn initial_distributions() {
        for q in [20,21,60,61,120,121] {
            let mut c = Cdfs::new(q);
            let mut count = 0;
            c.each(|r| {
                count += 1;
                assert!((3..=17).contains(&r.len()));
                assert!(r[0] > 0 && r[..r.len()-1].windows(2).all(|w| w[0] < w[1]));
                assert_eq!(r[r.len()-2..],[32768,0]);
            });
            let index = [20,60,120].iter().filter(|&&limit| q > limit).count();
            assert_eq!(c.txb_skip,cdf::TXB_SKIP[index]);
            assert_eq!(c.coeff_base,cdf::COEFF_BASE[index]);
            // 591 non-coefficient rows, one of four 855-row Q sets,
            // 51 extra MV rows and four independent loop filter deltas.
            assert_eq!(count,591+855+51+4);
        }
    }

    #[test]
    fn adaptation_and_reload() {
        let mut c = Cdfs::new(0);
        let mut distribution = [16384,32768,0];
        for (n,rate) in [(0,4),(15,4),(16,5),(31,5),(32,6)] {
            distribution[0] = 16384;
            distribution[2] = n;
            adapt(&mut distribution,1);
            assert_eq!(distribution,[16384-(16384 >> rate),32768,(n+1).min(32)]);
        }
        adapt(&mut c.mv_sign[1][0],0);
        adapt(&mut c.intra_frame_y_mode[0][0],1);
        assert_eq!(c.mv_sign[1][0],[17408,32768,1]);
        assert_eq!(c.mv_sign[0][0],[16384,32768,0]);
        let next = c.load();
        assert_eq!(next.mv_sign[1][0],[17408,32768,0]);
        assert_eq!(next.intra_frame_y_mode,cdf::INTRA_FRAME_Y_MODE);
    }

    #[test]
    fn boundary_and_renormalization() {
        // The first binary split is 16384 + EC_MIN_PROB. Equality
        // belongs to the first interval. The lower half needs one
        // bit of normalization, the upper half needs two.
        for (value,sym,range,shift) in [(16388u16,0,65520,2),(16387,1,32776,1)] {
            let data = ((32767 ^ value) << 1).to_be_bytes();
            let mut s = Symbols::new(&data,false).unwrap();
            let mut cdf = [16384,32768,0];
            assert_eq!(s.read(&mut cdf).unwrap(),sym);
            assert_eq!((s.range,s.position()),(range,shift));
            assert_eq!(cdf,[16384,32768,0]);
        }
    }

    #[test]
    fn padded_bits_and_exit() {
        let mut s = Symbols::new(&[0x20],true).unwrap();
        let mut cdf = [16384,32768,0];
        assert_eq!(s.read(&mut cdf).unwrap(),0);
        assert_eq!(cdf,[17408,32768,1]);
        s.finish().unwrap();
        let mut s = Symbols::new(&[0xc0],true).unwrap();
        assert_eq!(s.literal(1).unwrap(),1);
        s.finish().unwrap();
        for x in [0,0x21] {
            let bytes = [x];
            let mut s = Symbols::new(&bytes,false).unwrap();
            assert!(!s.bit().unwrap());
            assert!(s.finish().is_err());
        }
        assert!(Symbols::new(&[0],false).unwrap().literal(8).is_err());
    }

    #[test]
    fn refills_match_bitwise_renormalization() {
        let bytes: [u8;173] = std::array::from_fn(|i| (i*97+i*i*13) as u8);
        let mut decoder = Symbols::new(&bytes,false).unwrap();
        let mut bits = Bits::new(&bytes);
        let mut value = 32767 ^ bits.peek(15);
        let mut range = 32768u32;
        for i in 0..600 {
            let prob = [16384,512,30976,14017][i%4];
            let boundary = ((range>>8)*((32768-prob)>>6)>>1)+4;
            let second = value < boundary;
            assert_eq!(decoder.fixed(&[prob as u16,32768,0]).unwrap(),second as usize);
            if second { range = boundary; }
            else { range -= boundary; value -= boundary; }
            while range < 32768 {
                range *= 2;
                value = value*2 + 1-(bits.peek(16)&1);
                bits.skip(1).unwrap();
            }
            assert_eq!(decoder.position(),bits.position());
            assert_eq!(decoder.range,range);
            assert_eq!(decoder.value>>48,u64::from(value));
        }
    }
}

#[test]
fn short_multi_symbol_tiles_match_padded_bit_reads() {
    // AV1 §8.2. Check partial refills and the -14 padding limit
    // with four symbol intervals, including a minimum probability.
    for len in 1..=33 {
        let data: Vec<_> = (0..len).map(|i| (len*13+i*91) as u8).collect();
        let bit = |i:usize| data.get(i/8).map_or(0,|v| u32::from(v>>(7-i%8)&1));
        let mut value = (0..15).fold(0,|v,i| 2*v+1-bit(i));
        let mut range = 32768u32;
        let mut used = 0;
        let mut decoder = Symbols::new(&data,false).unwrap();
        let cdf = [64,8192,24576,32768,0];
        loop {
            let mut top = range;
            let mut symbol = 0;
            loop {
                let f = (32768-u32::from(cdf[symbol]))>>6;
                let lower = ((range>>8)*f>>1)+4*(3-symbol as u32);
                if value>=lower {
                    value -= lower;
                    range = top-lower;
                    break;
                }
                top = lower;
                symbol += 1;
            }
            while range<32768 {
                value = value*2+1-bit(used+15);
                range *= 2;
                used += 1;
            }
            let result = decoder.fixed(&cdf);
            if used>=len*8 {
                assert!(result.is_err());
                break;
            }
            assert_eq!(result.unwrap(),symbol);
            assert_eq!(decoder.position(),used);
            assert_eq!(decoder.range,range);
            assert_eq!(decoder.value>>48,u64::from(value));
        }
    }
}
