//! Frequency envelopes (§§6 and 7).
use super::{Bits,R,book::Book,invalid};

struct Class {
    dim: usize,
    bits: usize,
    master: usize,
    books: Vec<Option<usize>>,
}

pub(super) struct Lines {
    partitions: Vec<usize>,
    classes: Vec<Class>,
    multiplier: usize,
    x: Vec<usize>,
    order: Vec<usize>,
    neighbors: Vec<(usize,usize)>,
}

pub(super) struct Lsp {
    order: usize,
    rate: usize,
    bark: usize,
    bits: usize,
    offset: usize,
    books: Vec<usize>,
}

pub(super) enum Floor {
    Zero(Lsp),
    One(Lines),
}

impl Floor {
    pub fn read(b: &mut Bits, books: &[Book]) -> R<Self> {
        match b.get(16)? {
            0 => {
                let (order,rate,bark,bits,offset)=(b.get(8)?,b.get(16)?,b.get(16)?,b.get(6)?,b.get(8)?);
                if order==0 || rate==0 || bark==0 { return Err(invalid("zero floor 0 order, rate or Bark size")); }
                let mut list=Vec::new();
                for _ in 0..=b.get(4)? {
                    let i=b.index(8,books.len())?;
                    if !books[i].has_lookup() { return Err(invalid("floor 0 requires vector lookup")); }
                    list.push(i);
                }
                Ok(Self::Zero(Lsp { order,rate,bark,bits,offset,books:list }))
            }
            1 => {
                let mut partitions=Vec::new();
                for _ in 0..b.get(5)? { partitions.push(b.get(4)?); }
                let mut classes=Vec::new();
                for _ in 0..partitions.iter().max().map_or(0,|x| x+1) {
                    let dim=b.get(3)?+1;
                    let bits=b.get(2)?;
                    let master=if bits==0 {0} else {b.index(8,books.len())?};
                    let mut list=Vec::new();
                    for _ in 0..1<<bits { list.push(b.index(8,books.len()+1)?.checked_sub(1)); }
                    classes.push(Class { dim,bits,master,books:list });
                }
                let multiplier=b.get(2)?+1;
                let width=b.get(4)?;
                let mut x=vec![0,1<<width];
                let mut neighbors=Vec::new();
                for &p in &partitions {
                    for _ in 0..classes[p].dim {
                        let v=b.get(width)?;
                        if x.len()>=65 || x.contains(&v) { return Err(invalid(&format!("floor 1 point {} at {v}",x.len()))); }
                        let (mut lo,mut hi)=(0,1);
                        for (i,&t) in x.iter().enumerate() {
                            if t<v && t>x[lo] { lo=i; }
                            if t>v && t<x[hi] { hi=i; }
                        }
                        neighbors.push((lo,hi));
                        x.push(v);
                    }
                }
                let mut order: Vec<_>=(0..x.len()).collect();
                order.sort_unstable_by_key(|&i| x[i]);
                Ok(Self::One(Lines { partitions,classes,multiplier,x,order,neighbors }))
            }
            kind => Err(invalid(&format!("floor type {kind}"))),
        }
    }
}

// §10.1. Keep the published decimal values.
const DB: [f64;256]=[
    1.0649863e-07, 1.1341951e-07, 1.2079015e-07, 1.2863978e-07,
    1.3699951e-07, 1.4590251e-07, 1.5538408e-07, 1.6548181e-07,
    1.7623575e-07, 1.8768855e-07, 1.9988561e-07, 2.1287530e-07,
    2.2670913e-07, 2.4144197e-07, 2.5713223e-07, 2.7384213e-07,
    2.9163793e-07, 3.1059021e-07, 3.3077411e-07, 3.5226968e-07,
    3.7516214e-07, 3.9954229e-07, 4.2550680e-07, 4.5315863e-07,
    4.8260743e-07, 5.1396998e-07, 5.4737065e-07, 5.8294187e-07,
    6.2082472e-07, 6.6116941e-07, 7.0413592e-07, 7.4989464e-07,
    7.9862701e-07, 8.5052630e-07, 9.0579828e-07, 9.6466216e-07,
    1.0273513e-06, 1.0941144e-06, 1.1652161e-06, 1.2409384e-06,
    1.3215816e-06, 1.4074654e-06, 1.4989305e-06, 1.5963394e-06,
    1.7000785e-06, 1.8105592e-06, 1.9282195e-06, 2.0535261e-06,
    2.1869758e-06, 2.3290978e-06, 2.4804557e-06, 2.6416497e-06,
    2.8133190e-06, 2.9961443e-06, 3.1908506e-06, 3.3982101e-06,
    3.6190449e-06, 3.8542308e-06, 4.1047004e-06, 4.3714470e-06,
    4.6555282e-06, 4.9580707e-06, 5.2802740e-06, 5.6234160e-06,
    5.9888572e-06, 6.3780469e-06, 6.7925283e-06, 7.2339451e-06,
    7.7040476e-06, 8.2047000e-06, 8.7378876e-06, 9.3057248e-06,
    9.9104632e-06, 1.0554501e-05, 1.1240392e-05, 1.1970856e-05,
    1.2748789e-05, 1.3577278e-05, 1.4459606e-05, 1.5399272e-05,
    1.6400004e-05, 1.7465768e-05, 1.8600792e-05, 1.9809576e-05,
    2.1096914e-05, 2.2467911e-05, 2.3928002e-05, 2.5482978e-05,
    2.7139006e-05, 2.8902651e-05, 3.0780908e-05, 3.2781225e-05,
    3.4911534e-05, 3.7180282e-05, 3.9596466e-05, 4.2169667e-05,
    4.4910090e-05, 4.7828601e-05, 5.0936773e-05, 5.4246931e-05,
    5.7772202e-05, 6.1526565e-05, 6.5524908e-05, 6.9783085e-05,
    7.4317983e-05, 7.9147585e-05, 8.4291040e-05, 8.9768747e-05,
    9.5602426e-05, 0.00010181521, 0.00010843174, 0.00011547824,
    0.00012298267, 0.00013097477, 0.00013948625, 0.00014855085,
    0.00015820453, 0.00016848555, 0.00017943469, 0.00019109536,
    0.00020351382, 0.00021673929, 0.00023082423, 0.00024582449,
    0.00026179955, 0.00027881276, 0.00029693158, 0.00031622787,
    0.00033677814, 0.00035866388, 0.00038197188, 0.00040679456,
    0.00043323036, 0.00046138411, 0.00049136745, 0.00052329927,
    0.00055730621, 0.00059352311, 0.00063209358, 0.00067317058,
    0.00071691700, 0.00076350630, 0.00081312324, 0.00086596457,
    0.00092223983, 0.00098217216, 0.0010459992, 0.0011139742,
    0.0011863665, 0.0012634633, 0.0013455702, 0.0014330129,
    0.0015261382, 0.0016253153, 0.0017309374, 0.0018434235,
    0.0019632195, 0.0020908006, 0.0022266726, 0.0023713743,
    0.0025254795, 0.0026895994, 0.0028643847, 0.0030505286,
    0.0032487691, 0.0034598925, 0.0036847358, 0.0039241906,
    0.0041792066, 0.0044507950, 0.0047400328, 0.0050480668,
    0.0053761186, 0.0057254891, 0.0060975636, 0.0064938176,
    0.0069158225, 0.0073652516, 0.0078438871, 0.0083536271,
    0.0088964928, 0.009474637, 0.010090352, 0.010746080,
    0.011444421, 0.012188144, 0.012980198, 0.013823725,
    0.014722068, 0.015678791, 0.016697687, 0.017782797,
    0.018938423, 0.020169149, 0.021479854, 0.022875735,
    0.024362330, 0.025945531, 0.027631618, 0.029427276,
    0.031339626, 0.033376252, 0.035545228, 0.037855157,
    0.040315199, 0.042935108, 0.045725273, 0.048696758,
    0.051861348, 0.055231591, 0.058820850, 0.062643361,
    0.066714279, 0.071049749, 0.075666962, 0.080584227,
    0.085821044, 0.091398179, 0.097337747, 0.10366330,
    0.11039993, 0.11757434, 0.12521498, 0.13335215,
    0.14201813, 0.15124727, 0.16107617, 0.17154380,
    0.18269168, 0.19456402, 0.20720788, 0.22067342,
    0.23501402, 0.25028656, 0.26655159, 0.28387361,
    0.30232132, 0.32196786, 0.34289114, 0.36517414,
    0.38890521, 0.41417847, 0.44109412, 0.46975890,
    0.50028648, 0.53279791, 0.56742212, 0.60429640,
    0.64356699, 0.68538959, 0.72993007, 0.77736504,
    0.82788260, 0.88168307, 0.9389798, 1.,
];

fn point(x: usize, x0: usize, y0: i32, x1: usize, y1: i32) -> i32 {
    y0+(y1-y0)*(x-x0) as i32/(x1-x0) as i32
}

fn unwrap_y(v: i32, pred: i32, range: i32) -> i32 {
    let up=range-pred;
    if v>=2*pred.min(up) {
        if up>pred {v} else {range-1-v}
    } else if v&1!=0 { pred-(v+1)/2 } else { pred+v/2 }
}

impl Lines {
    fn curve(&self, b: &mut Bits, books: &[Book], n: usize) -> R<Option<Vec<f64>>> {
        if !b.flag()? { return Ok(None); }
        let range=[256,128,86,64][self.multiplier-1];
        let width=super::ilog(range-1);
        let mut y=[0;65];
        let mut active=[false;65];
        for i in 0..2 {
            y[i]=b.index(width,range)? as i32;
            active[i]=true;
        }
        let mut i=2;
        for &p in &self.partitions {
            let class=&self.classes[p];
            let mut word=if class.bits==0 {0} else {books[class.master].scalar(b)?};
            for _ in 0..class.dim {
                let code=class.books[word&(class.books.len()-1)];
                word>>=class.bits;
                let v=if let Some(k)=code {books[k].scalar(b)? as i32} else {0};
                let (lo,hi)=self.neighbors[i-2];
                let pred=point(self.x[i],self.x[lo],y[lo],self.x[hi],y[hi]);
                y[i]=unwrap_y(v,pred,range as i32);
                if !(0..range as i32).contains(&y[i]) { return Err(invalid(&format!("floor 1 amplitude at {i}"))); }
                if v!=0 {
                    active[i]=true;
                    active[lo]=true;
                    active[hi]=true;
                }
                i+=1;
            }
        }
        let mut curve=Vec::with_capacity(n);
        let mut x0=0;
        let mut y0=y[0]*self.multiplier as i32;
        for &i in &self.order[1..] {
            if !active[i] { continue; }
            let x1=self.x[i];
            let y1=y[i]*self.multiplier as i32;
            for x in x0..x1.min(n) { curve.push(DB[point(x,x0,y0,x1,y1) as usize]); }
            x0=x1;
            y0=y1;
        }
        curve.resize(n,DB[y0 as usize]);
        Ok(Some(curve))
    }
}

fn bark(x: f64) -> f64 {
    let atan=|t| crate::math::degrees(1.0,t)*std::f64::consts::PI/180.0;
    13.1*atan(0.00074*x)+2.24*atan(0.0000000185*x*x)+0.0001*x
}

impl Lsp {
    fn curve(&self, b: &mut Bits, books: &[Book], n: usize) -> R<Option<Vec<f64>>> {
        use crate::math::{cos_pi,exp2};
        let low=self.bits.min(32);
        let amp=b.get(low)? as u64+((b.get(self.bits-low)? as u64)<<low);
        if amp==0 { return Ok(None); }
        let book=&books[self.books[b.index(super::ilog(self.books.len()),self.books.len())?]];
        let mut cosines=Vec::new();
        let mut last=0.0;
        while cosines.len()<self.order {
            let base=last;
            book.vector(b,self.order-cosines.len(),|_,v| {
                last=base+v;
                cosines.push(cos_pi(last/std::f64::consts::PI));
            })?;
        }
        let nyquist=self.rate as f64/2.0;
        let scale=self.bark as f64/bark(nyquist);
        let a=amp as f64*self.offset as f64/((1u64<<self.bits)-1) as f64;
        let mut previous=self.bark;
        let mut value=0.0;
        let mut result=Vec::with_capacity(n);
        for i in 0..n {
            let k=((bark(nyquist*i as f64/n as f64)*scale) as usize).min(self.bark-1);
            if k!=previous {
                let w=cos_pi(k as f64/self.bark as f64);
                let (mut p,mut q)=if self.order%2==0 {((1.0-w)*0.5,(1.0+w)*0.5)} else {(1.0-w*w,0.25)};
                for (j,c) in cosines.iter().enumerate() {
                    let term=4.0*(c-w)*(c-w);
                    if j%2==0 {q*=term;} else {p*=term;}
                }
                value=exp2(0.11512925*(a/(p+q).sqrt()-self.offset as f64)*std::f64::consts::LOG2_E);
                if !value.is_finite() { return Err(invalid("singular floor 0 filter")); }
                previous=k;
            }
            result.push(value);
        }
        Ok(Some(result))
    }
}

impl Floor {
    pub fn decode(&self, b: &mut Bits, books: &[Book], n: usize) -> R<Option<Vec<f64>>> {
        let result=match self {
            Self::Zero(f) => f.curve(b,books,n),
            Self::One(f) => f.curve(b,books,n),
        };
        if b.ended { Ok(None) } else { result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_points() {
        assert_eq!(point(1,0,12,3,5),10);
        assert_eq!(point(2,0,5,3,12),9);
        assert_eq!([0,1,2,3,4,5].map(|v| unwrap_y(v,2,8)),[2,1,3,0,4,5]);
        assert_eq!([0,1,2,3,4,5].map(|v| unwrap_y(v,6,8)),[6,5,7,4,3,2]);
        assert_eq!(DB[255],1.0);
        assert!(DB.windows(2).all(|w| w[0]<w[1]));
        assert_eq!(bark(0.0),0.0);
    }

    #[test]
    fn single_band() {
        let cfg=Lsp { order:1,rate:48000,bark:1,bits:2,offset:20,books:vec![0] };
        let books=[crate::vorbis::book::test_book(vec![std::f64::consts::FRAC_PI_2])];
        for amp in 0..=3 {
            let got=cfg.curve(&mut Bits::new(&[amp]),&books,32).unwrap();
            if amp==0 { assert!(got.is_none()); continue; }
            // At Bark bin zero the denominator is one for this angle.
            let expected=[0.0,0.2154435,0.4641589,1.0][amp as usize];
            assert!(got.unwrap().iter().all(|x| (x-expected).abs()<1e-6));
        }
        assert!(cfg.curve(&mut Bits::new(&[7]),&books,32).is_err());
    }
}
