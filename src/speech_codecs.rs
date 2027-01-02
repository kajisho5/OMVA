//! Speech transport parameters and a fixed configuration SBC filter bank.
use crate::{math,corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

#[derive(Clone,Copy,PartialEq)]
pub enum Syntax { Gsm,G728,G729,G723(u8),Ilbc20,Ilbc30,Amr{wide:bool,mode:u8,good:bool},Lc3(u16) }

impl Syntax {
    // Prefix and suffix widths include padding. The caller selects the exact mode.
    fn layout(self) -> R<(usize,usize,Vec<usize>)> {
        use Syntax::*;
        Ok(match self {
            Gsm => {
                let mut n = vec![6,6,5,5,4,4,3,3];
                for _ in 0..4 { n.extend([7,2,2,6]); n.extend([3;13]); }
                (4,13,n)
            }
            G728 => (0,0,vec![10;4]),
            G729 => (0,0,vec![1,7,5,5,8,1,13,4,3,4,5,13,4,3,4]),
            G723(m) => {
                let bytes = *[24,20,4].get(m as usize).ok_or_else(|| bad("reserved G723 mode"))?;
                (0,0,vec![8;bytes])
            }
            Ilbc20 => (0,0,vec![1;304]),
            Ilbc30 => (0,0,vec![1;400]),
            Amr{wide,mode,good} => {
                let sizes:&[usize] = if wide { &[132,177,253,285,317,365,397,461,477] }
                    else { &[95,103,118,134,148,159,204,244,39] };
                let count = *sizes.get(mode as usize).ok_or_else(|| no("unsupported AMR mode"))?;
                (8,(mode as usize)*8+4*usize::from(good),vec![1;count])
            }
            Lc3(n @ 20..=400) => (0,0,vec![1;8*n as usize]),
            Lc3(_) => return Err(no("LC3 requires 20 to 400 bytes per channel")),
        })
    }
    /// RFC 3551 fields, G723 octets, iLBC or LC3 wire bits or AMR storage speech bits.
    pub fn write(self,values:&[u16]) -> R<Vec<u8>> {
        let (prefix,tag,widths) = self.layout()?;
        if values.len()!=widths.len() { return Err(bad("wrong speech field count")); }
        let mut out = vec![0u8;(prefix+widths.iter().sum::<usize>()).div_ceil(8)];
        let mut pos = 0;
        for (n,v) in std::iter::once((prefix,tag)).chain(widths.into_iter().zip(values.iter().map(|&x| x as usize))) {
            if v>=1<<n { return Err(bad("speech field out of range")); }
            for i in (0..n).rev() {
                out[pos/8] |= (((v>>i)&1) as u8)<<(7-pos%8);
                pos+=1;
            }
        }
        if let Self::G723(m) = self {
            if out[0]&3!=m || (m==0 && out[12]&1!=0) { return Err(bad("G723 header or Z bit mismatch")); }
        }
        Ok(out)
    }
    pub fn read(self,src:&[u8]) -> R<Vec<u16>> {
        let (mut pos,tag,widths) = self.layout()?;
        if src.len()!=(pos+widths.iter().sum::<usize>()).div_ceil(8) { return Err(bad("speech frame size mismatch")); }
        // RFC 4867 sections 5.3 and 4.4.3 require zero padding on
        // transmission but ignore it on receipt. FT and Q still matter.
        if matches!(self,Self::Amr{..}) && usize::from(src[0]&0x7c)!=tag {
            return Err(bad("AMR mode or quality mismatch"));
        }
        let mut values = Vec::with_capacity(widths.len());
        for n in widths {
            let mut v = 0;
            for _ in 0..n {
                v = 2*v+((src[pos/8]>>(7-pos%8))&1) as u16;
                pos+=1;
            }
            values.push(v);
        }
        if !matches!(self,Self::Amr{..}) && self.write(&values)?!=src { return Err(bad("speech signature, mode or canonical padding mismatch")); }
        Ok(values)
    }
}
const H:[f64;40] = [
0.00000000E+00,5.36548976E-04,1.49188357E-03,2.73370904E-03,
3.83720193E-03,3.89205149E-03,1.86581691E-03,-3.06012286E-03,
1.09137620E-02,2.04385087E-02,2.88757392E-02,3.21939290E-02,
2.58767811E-02,6.13245186E-03,-2.88217274E-02,-7.76463494E-02,
1.35593274E-01,1.94987841E-01,2.46636662E-01,2.81828203E-01,
2.94315332E-01,2.81828203E-01,2.46636662E-01,1.94987841E-01,
-1.35593274E-01,-7.76463494E-02,-2.88217274E-02,6.13245186E-03,
2.58767811E-02,3.21939290E-02,2.88757392E-02,2.04385087E-02,
-1.09137620E-02,-3.06012286E-03,1.86581691E-03,3.89205149E-03,
3.83720193E-03,2.73370904E-03,1.49188357E-03,5.36548976E-04,
];

fn crc(b:&[u8]) -> u8 {
    let mut r = 15u8;
    for j in [1,2,4,5] {
        r ^= b[j];
        for _ in 0..8 { r = (r<<1)^if r>=128 {29} else {0}; }
    }
    r
}

/// Continuous 16 kHz mono, 16 blocks, four subbands. A full bitpool gives
/// each band its maximum 16 bits regardless of the scale factors.
pub fn sbc_encode(pcm:&[i16]) -> R<Vec<u8>> {
    if pcm.is_empty() || pcm.len()>1<<20 || pcm.len()%64!=0 { return Err(bad("need 64-sample SBC frames up to 1 Mi samples")); }
    let mut out = Vec::with_capacity(pcm.len()/64*134);
    let basis:[[f64;8];4] = std::array::from_fn(|m| std::array::from_fn(|j|
        math::cos_pi((m as f64+0.5)*(j as f64-2.)/4.)));
    let mut hist = [0.;40];
    for frame in pcm.chunks_exact(64) {
        let mut bands = [[0.;4];16];
        let mut sf = [0u8;4];
        for (p,row) in frame.chunks_exact(4).zip(&mut bands) {
            hist.copy_within(..36,4);
            for j in 0..4 { hist[j] = p[3-j] as f64; }
            for (m,v) in row.iter_mut().enumerate() {
                *v = (0..40).map(|j| hist[j]*H[j]*basis[m][j%8]).sum::<f64>();
                while v.abs()>=(2u32<<sf[m]) as f64 {
                    if sf[m]==15 { return Err(no("SBC scale factor overflow")); }
                    sf[m]+=1;
                }
            }
        }
        let mut b = [156,50,64,0,sf[0]*16+sf[1],sf[2]*16+sf[3]];
        b[3] = crc(&b);
        out.extend(b);
        for row in bands {
            for (m,v) in row.iter().enumerate() {
                let q = ((v/(2u32<<sf[m]) as f64+1.)*32767.5) as u16;
                out.extend(q.to_be_bytes());
            }
        }
    }
    Ok(out)
}

pub fn sbc_decode(bytes:&[u8]) -> R<Vec<i16>> {
    if bytes.is_empty() || bytes.len()%134!=0 || bytes.len()>134*16384 { return Err(bad("invalid fixed profile SBC length")); }
    let mut out = Vec::with_capacity(bytes.len()/134*64);
    let basis:[[f64;4];8] = std::array::from_fn(|j| std::array::from_fn(|m|
        math::cos_pi((m as f64+0.5)*((j+2) as f64/4.))));
    let mut delay = [[0.;4];10];
    for b in bytes.chunks_exact(134) {
        if b[..3]!=[156,50,64] { return Err(no("need mono 16 kHz SNR SBC, 16 blocks, four bands, pool 64")); }
        if crc(b)!=b[3] { return Err(bad("SBC CRC mismatch")); }
        for row in b[6..].chunks_exact(8) {
            delay.rotate_right(1);
            for m in 0..4 {
                let q = u16::from_be_bytes([row[2*m],row[2*m+1]]);
                let sf = (b[4+m/2]>>(4-4*(m%2)))&15;
                delay[0][m] = ((2.*q as f64+1.)/65535.-1.)*(2u32<<sf) as f64;
            }
            for j in 0..4 {
                let mut y = 0.;
                for (age,row) in delay.iter().enumerate() {
                    let phase = j+4*(age%2);
                    let sample:f64 = row.iter().enumerate().map(|(m,v)| v*basis[phase][m]).sum();
                    y-=4.*sample*H[4*age+j];
                }
                out.push(y.round() as i16);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amr_padding_is_ignored_on_read_and_cleared_on_write() {
        for (wide,mode,n) in [(false,0,95),(false,8,39),(true,0,132),(true,8,477)] {
            let fmt = Syntax::Amr{wide,mode,good:true};
            let bits = vec![1;n];
            let clean = fmt.write(&bits).unwrap();
            assert_eq!(clean[0],mode*8+4);
            let mut padded = clean.clone();
            padded[0] |= 0x83;
            *padded.last_mut().unwrap() |= (1<<(8-n%8))-1;
            let decoded = fmt.read(&padded).unwrap();
            assert_eq!(decoded,bits);
            assert_eq!(fmt.write(&decoded).unwrap(),clean);
            for bit in 2..=6 {
                padded[0] ^= 1<<bit;
                assert!(fmt.read(&padded).is_err());
                padded[0] ^= 1<<bit;
            }
            assert!(fmt.read(&padded[1..]).is_err());
        }
    }

    #[test]
    fn sbc_frame_checks() {
        for n in [0,1,63,65] { assert!(sbc_encode(&vec![0;n]).is_err()); }
        let mut p = [0;128];
        let silence = sbc_encode(&p).unwrap();
        assert_eq!(&silence[..3],&[156,50,64]);
        assert_eq!(&silence[6..10],&[127,255,127,255]);
        assert_eq!(sbc_decode(&silence).unwrap(),p);
        p[40]=16000;
        let data = sbc_encode(&p).unwrap();
        assert!(sbc_decode(&data).unwrap()[77].abs_diff(16000)<100);
        for j in 0..6 {
            let mut bad = data.clone();
            bad[134+j] ^= 1;
            assert!(sbc_decode(&bad).is_err());
        }
        assert!(sbc_decode(&data[1..]).is_err());
    }
}
