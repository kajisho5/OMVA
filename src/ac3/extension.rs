//! E-AC-3 spectral extension (§§E.1.3.3 and E.2.6).
use super::{invalid,Bits,R};

pub(super) struct Extension {
    pub active: bool,
    pub selected: [bool;6],
    pub begin: usize,
    source: usize,
    merged: [bool;17],
    bands: Vec<usize>,
    offset: [f64;6],
    gain: [[f64;15];6],
}

impl Default for Extension {
    fn default() -> Self {
        Self {
            active:false,selected:[false;6],begin:0,source:0,
            merged:std::array::from_fn(|i| matches!(i,8|10|12|14|16)),
            bands:Vec::new(),offset:[0.0;6],gain:[[0.0;15];6],
        }
    }
}

impl Extension {
    pub fn read(&mut self, b: &mut Bits, block: usize, nf: usize, mono: bool) -> R<()> {
        let previous=self.selected;
        let count=self.bands.len();
        if block==0 || b.bit()? {
            self.active=b.bit()?;
            if !self.active {
                self.selected.fill(false);
                return Ok(());
            }
            for flag in &mut self.selected[1..=nf] { *flag=mono || b.bit()?; }
            let from=b.get(2)?;
            let first=[2,3,4,5,6,7,9,11][b.get(3)?];
            let end=[5,6,7,9,11,13,15,17][b.get(3)?];
            if from>=first || first>=end {
                return Err(invalid(&format!("spectral extension {from}/{first}/{end} at block {block}")));
            }
            if b.bit()? {
                for flag in &mut self.merged[first+1..end] { *flag=b.bit()?; }
            }
            self.source=25+12*from;
            self.begin=25+12*first;
            self.bands.clear();
            self.bands.push(self.begin);
            for i in first+1..end {
                if !self.merged[i] { self.bands.push(25+12*i); }
            }
            self.bands.push(25+12*end);
        }
        if !self.active { return Ok(()); }
        for (ch,&had) in previous.iter().enumerate().take(nf+1).skip(1) {
            if !self.selected[ch] { continue; }
            if !had || b.bit()? {
                self.offset[ch]=b.get(5)? as f64/32.0;
                let shift=3*b.get(2)?;
                for scale in &mut self.gain[ch][..self.bands.len()-1] {
                    let exponent=b.get(4)?;
                    let mantissa=b.get(2)? as f64;
                    let fraction=if exponent==15 {mantissa/4.0} else {(mantissa+4.0)/8.0};
                    *scale=32.0*fraction/f64::from(1u32<<(exponent+shift));
                }
            } else if count!=self.bands.len() {
                return Err(invalid(&format!("missing spectral extension coordinates at block {block}, channel {ch}")));
            }
        }
        Ok(())
    }

    pub fn apply(&self, ch: usize, x: &mut [f64;256], attenuation: Option<usize>, mut noise: impl FnMut() -> f64) {
        let mut copy=self.source;
        let mut wrap=[false;15];
        let mut rms=[0.0;15];
        for (k,band) in self.bands.windows(2).enumerate() {
            let width=band[1]-band[0];
            wrap[k]=copy+width>self.begin;
            if wrap[k] { copy=self.source; }
            let mut energy=0.0;
            for i in band[0]..band[1] {
                if copy==self.begin { copy=self.source; }
                x[i]=x[copy];
                energy+=x[i]*x[i];
                copy+=1;
            }
            rms[k]=(energy/width as f64).sqrt();
        }
        // Measure energy before applying the five-bin notches.
        if let Some(code)=attenuation {
            for (k,&bin) in self.bands[..self.bands.len()-1].iter().enumerate() {
                if k==0 || wrap[k] {
                    for (i,j) in [0,1,2,1,0].into_iter().enumerate() {
                        x[bin-2+i]*=NOTCH[code][j];
                    }
                }
            }
        }
        let end=self.bands[self.bands.len()-1] as f64;
        for (k,band) in self.bands.windows(2).enumerate() {
            let ratio=((band[0]+band[1]) as f64/(2.0*end)-self.offset[ch]).clamp(0.0,1.0);
            let signal=(1.0-ratio).sqrt();
            let random=ratio.sqrt()*rms[k];
            for bin in &mut x[band[0]..band[1]] {
                *bin=(*bin*signal+noise()*random)*self.gain[ch][k];
            }
        }
    }
}

// Table E.2.12.
const NOTCH: [[f64;3];32] = [
    [0.954841604,0.911722489,0.870550563],
    [0.911722489,0.831237896,0.757858283],
    [0.870550563,0.757858283,0.659753955],
    [0.831237896,0.690956440,0.574349177],
    [0.793700526,0.629960525,0.500000000],
    [0.757858283,0.574349177,0.435275282],
    [0.723634619,0.523647061,0.378929142],
    [0.690956440,0.477420802,0.329876978],
    [0.659753955,0.435275282,0.287174589],
    [0.629960525,0.396850263,0.250000000],
    [0.601512518,0.361817309,0.217637641],
    [0.574349177,0.329876978,0.189464571],
    [0.548412490,0.300756259,0.164938489],
    [0.523647061,0.274206245,0.143587294],
    [0.500000000,0.250000000,0.125000000],
    [0.477420802,0.227930622,0.108818820],
    [0.455861244,0.207809474,0.094732285],
    [0.435275282,0.189464571,0.082469244],
    [0.415618948,0.172739110,0.071793647],
    [0.396850263,0.157490131,0.062500000],
    [0.378929142,0.143587294,0.054409410],
    [0.361817309,0.130911765,0.047366143],
    [0.345478220,0.119355200,0.041234622],
    [0.329876978,0.108818820,0.035896824],
    [0.314980262,0.099212566,0.031250000],
    [0.300756259,0.090454327,0.027204705],
    [0.287174589,0.082469244,0.023683071],
    [0.274206245,0.075189065,0.020617311],
    [0.261823531,0.068551561,0.017948412],
    [0.250000000,0.062500000,0.015625000],
    [0.238710401,0.056982656,0.013602353],
    [0.227930622,0.051952369,0.011841536],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping() {
        let mut spx=Extension { source:25, begin:49, bands:vec![49,61,85,121], ..Extension::default() };
        spx.gain[1].fill(1.0);
        spx.offset[1]=31.0/32.0;
        let mut x=std::array::from_fn(|i| if i<49 { i as f64 } else { 0.0 });
        spx.apply(1,&mut x,None,|| 0.0);
        assert_eq!(&x[49..61],&x[25..37]);
        assert_eq!(&x[61..85],&x[25..49]);
        assert_eq!(&x[85..109],&x[25..49]);
        assert_eq!(&x[109..121],&x[25..37]);
        assert_eq!(x[121],0.0);
        assert!(NOTCH.windows(2).all(|v| (0..3).all(|i| v[0][i]>v[1][i])));
        assert_eq!(NOTCH[4][2],0.5);
    }

    #[test]
    fn blending() {
        let mut spx=Extension { source:25, begin:49, bands:vec![49,61], ..Extension::default() };
        spx.gain[1][0]=2.0;
        let mut x=[0.0;256];
        x[25..31].fill(2.0);
        spx.apply(1,&mut x,Some(4),|| 1.0);
        let noise=(2.0f64*55.0/61.0).sqrt();
        assert!((x[60]-2.0*noise).abs()<1e-12);
        assert!((x[49]-2.0*(noise+(6.0f64/61.0).sqrt())).abs()<1e-12);
        let mut b=Bits { data:&[0xe0,0,0,0,0,0],pos:0 };
        assert!(spx.read(&mut b,0,1,true).is_err());
    }
}
