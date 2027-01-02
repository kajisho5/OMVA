//! Exponent expansion and parametric bit allocation, §§6.1–6.2.
use super::{Bits,invalid,R,tables::*};

#[derive(Clone)]
pub(super) struct Bandwidth {
    pub start: usize,
    pub end: usize,
    pub exponents: [u8;256],
    pub fine: i32,
    pub gain: i32,
    pub delta: [i32;50],
}

impl Default for Bandwidth {
    fn default() -> Self {
        Self { start:0, end:0, exponents:[0;256], fine:0, gain:4, delta:[0;50] }
    }
}

#[derive(Clone,Copy)]
pub(super) struct Allocation {
    pub rate: usize,
    pub slow: i32,
    pub fast: i32,
    pub gain: i32,
    pub knee: i32,
    pub floor: i32,
    pub coarse: i32,
    /// The fine offset that all channels have, also one that is used from a later block on.
    pub shared: i32,
    /// The last fine offset of the coupling channel, which outlasts blocks without coupling.
    pub coupled: Option<i32>,
    pub leak: [i32;2],
}

impl Allocation {
    pub fn new(rate: usize) -> Self {
        Self { rate, slow:19, fast:83, gain:0x4d8, knee:0x900, floor:-2048, coarse:0, shared:0, coupled:None, leak:[768;2] }
    }

    pub fn read(&mut self, b: &mut Bits) -> R<()> {
        self.slow = [15,17,19,21][b.get(2)?];
        self.fast = [63,83,103,123][b.get(2)?];
        self.gain = [0x540,0x4d8,0x478,0x410][b.get(2)?];
        self.knee = [0,0x700,0x900,0xb00][b.get(2)?];
        self.floor = [0x2f0,0x2b0,0x270,0x230,0x1f0,0x170,0xf0,-2048][b.get(3)?];
        Ok(())
    }
}

fn band(i: usize) -> usize { BAND.partition_point(|&start| start<=i)-1 }

impl Bandwidth {
    pub fn expand(&mut self, b: &mut Bits, strategy: usize) -> R<()> {
        let step = 1<<(strategy-1);
        let mut x = b.get(4)? as i32;
        let mut pos = self.start;
        if pos==0 {
            self.exponents[0] = x as u8;
            pos=1;
        } else { x*=2; }
        while pos<self.end {
            let group = b.get(7)?;
            if group>=125 { return Err(invalid(&format!("exponent group {group} at bit {}",b.pos-7))); }
            for digit in [group/25,group/5%5,group%5] {
                x+=digit as i32-2;
                if !(0..=24).contains(&x) {
                    return Err(invalid(&format!("exponent {x} at bin {pos}, bit {}",b.pos-7)));
                }
                if pos<self.end { self.exponents[pos..(pos+step).min(self.end)].fill(x as u8); }
                pos+=step;
            }
        }
        Ok(())
    }

    pub fn adjust(&mut self, b: &mut Bits) -> R<()> {
        self.delta.fill(0);
        let mut start = 0;
        for _ in 0..=b.get(3)? {
            start+=b.get(5)?;
            let end = start+b.get(4)?;
            let code = b.get(3)? as i32;
            let v = (code-if code>=4 {3} else {4})*128;
            self.delta.get_mut(start..end).ok_or_else(|| invalid(&format!("delta bands {start}..{end} at bit {}",b.pos)))?.fill(v);
            start=end;
        }
        Ok(())
    }

    pub fn mask(&self, a: &Allocation) -> [i32;50] {
        let first = band(self.start);
        let last = band(self.end-1)+1;
        let mut energy = [0i32;51];
        for j in first..last {
            let from = self.start.max(BAND[j]);
            let to = self.end.min(BAND[j+1]);
            let mut v = 3072-i32::from(self.exponents[from])*128;
            for &x in &self.exponents[from+1..to] {
                let next = 3072-i32::from(x)*128;
                v = v.max(next)+LOG[(v.abs_diff(next) as usize/2).min(255)];
            }
            energy[j]=v;
        }
        let threshold = [&HEAR0,&HEAR1,&HEAR2][a.rate];
        let mut mask = [0;50];
        let [mut fast,mut slow] = a.leak;
        let fg = (self.gain+1)*128;
        let mut low = 0;
        let mut initial = first==0;
        for j in first..last {
            let cur = energy[j];
            let next = energy[j+1];
            if j==6 && last==7 {
                // The last LFE band retains the previous compensation.
            } else if first==0 && j<22 {
                if j>=20 { low=(low-128).max(0); }
                else if cur+256==next { low=if j<7 {384} else {320}; }
                else if cur>next { low=(low-64).max(0); }
            } else { low=0; }
            let excite = if initial {
                fast=cur-fg;
                slow=cur-a.gain;
                if j>=2 && (j==6 || cur<=next) { initial=false; }
                fast-low
            } else {
                fast=(fast-a.fast).max(cur-fg);
                slow=(slow-a.slow).max(cur-a.gain);
                (fast-low).max(slow)
            };
            mask[j]=(excite+((a.knee-cur).max(0)>>2)).max(threshold[j])+self.delta[j];
        }
        mask
    }

    pub fn pointers(&self, a: &Allocation, mask: &[i32;50], out: &mut [u8;256]) {
        let snr = ((a.coarse-15)*16+self.fine)*4;
        for j in band(self.start)..=band(self.end-1) {
            let m = ((mask[j]-snr-a.floor).max(0)&0x1fe0)+a.floor;
            let range = self.start.max(BAND[j])..self.end.min(BAND[j+1]);
            for (p,&x) in out[range.clone()].iter_mut().zip(&self.exponents[range]) {
                *p = BAP[((3072-128*i32::from(x)-m)>>5).clamp(0,63) as usize];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_and_masks() {
        assert_eq!((band(0),band(37),band(252)),(0,31,49));
        assert!(BAND.windows(2).all(|p| p[1]>p[0]));
        assert_eq!((LOG[0],LOG[255]),(64,0));
        assert!(LOG.windows(2).all(|p| p[1]<=p[0]));
        assert!(BAP.windows(2).all(|p| p[1]>=p[0]));
        let a = Allocation::new(0);
        let ch = Bandwidth { end:7,..Bandwidth::default() };
        assert_eq!(ch.mask(&a)[..7],[2432;7]);
        let mut out = [0;256];
        ch.pointers(&a,&[3072;50],&mut out);
        assert_eq!(out[..7],[0;7]);
    }

    #[test]
    fn differential() {
        let mut ch = Bandwidth { end:7,..Bandwidth::default() };
        let mut bits = Bits { data:&[0x43,0x40],pos:0 };
        // 4, then group 26 = (-1,-2,-1), each repeated twice.
        ch.expand(&mut bits,2).unwrap();
        assert_eq!(ch.exponents[..7],[4,3,3,1,1,0,0]);
        assert_eq!(bits.pos,11);
        for data in [[0,0],[0xff,0xff]] {
            assert!(ch.expand(&mut Bits { data:&data,pos:0 },2).is_err());
        }
    }
}
