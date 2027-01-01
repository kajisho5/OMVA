//! Tile arithmetic decoder (§8.2).

use super::*;

pub(super) struct Symbols<'a> {
    bits: Bits<'a>,
    range: u32,
    value: u32,
    adapt: bool,
}

impl<'a> Symbols<'a> {
    pub fn new(bytes: &'a [u8], adapt: bool) -> R<Self> {
        require(!bytes.is_empty(), "empty AV1 tile")?;
        let bits = Bits::new(bytes);
        let value = 32767 ^ bits.peek(15);
        Ok(Self { bits, range: 32768, value, adapt })
    }

    // The cursor follows the normalized interval. Its next fifteen
    // bits are already in value, padded on the right if necessary.
    pub fn position(&self) -> usize { self.bits.position() }

    pub fn finish(mut self) -> R<()> { trailing(&mut self.bits) }

    pub fn read(&mut self, cdf: &mut [u16]) -> R<usize> {
        let symbol = self.fixed(cdf)?;
        if self.adapt { adapt(cdf,symbol); }
        Ok(symbol)
    }

    pub fn fixed(&mut self, cdf: &[u16]) -> R<usize> {
        let n = cdf.len()-1;
        let mut upper = self.range;
        for (i,&p) in cdf[..n].iter().enumerate() {
            let f = (32768-p as u32) >> 6;
            let lower = ((self.range >> 8)*f >> 1) + 4*(n-i-1) as u32;
            if self.value >= lower {
                let range = upper-lower;
                let shift = 15-range.ilog2();
                require(self.bits.remaining() > shift as usize, "end of AV1 tile before final symbol")?;
                let data = self.bits.peek(15+shift) & ((1 << shift)-1);
                self.bits.skip(shift as usize)?;
                self.value = (((self.value-lower+1) << shift)-1) ^ data;
                self.range = range << shift;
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
}
