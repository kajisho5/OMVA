//! Basic long-block encoder following §7.2.
use super::{allocation::{Allocation,Bandwidth},crc,decode::{GROUP,LEVELS,WIDTH},
    feature,frame_words,invalid,split,tables::WINDOW,R,KBPS,RATES};
use crate::math::cos_pi;

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    bits: usize,
}

impl Writer {
    fn put(&mut self, n: usize, v: usize) {
        for k in (0..n).rev() {
            if self.bits%8==0 { self.bytes.push(0); }
            self.bytes[self.bits/8] |= (((v>>k)&1) as u8)<<(7-self.bits%8);
            self.bits+=1;
        }
    }
}

fn forward(input: &[f64;512], end: usize) -> [f64;256] {
    // §7.2.3.2 samples a cosine at odd multiples of pi/1024. Rows
    // are contiguous in frequency to accumulate several bins in parallel.
    static MATRIX: std::sync::OnceLock<Vec<[f64;256]>> = std::sync::OnceLock::new();
    let matrix=MATRIX.get_or_init(|| {
        let cos: Vec<_>=(0..2048).map(|i| cos_pi(i as f64/1024.0)).collect();
        (0..512).map(|n| std::array::from_fn(|k| cos[((2*n+257)*(2*k+1))&2047])).collect()
    });
    let mut x = [0.0;256];
    for (&sample,row) in input.iter().zip(matrix) {
        for (v,&c) in x[..end].iter_mut().zip(row) { *v-=sample*c; }
    }
    for v in &mut x[..end] { *v/=256.0; }
    x
}

struct Spectrum {
    band: Bandwidth,
    mask: [i32;50],
    blocks: [[f64;256];6],
    bap: [u8;256],
}

impl Spectrum {
    fn new(blocks: [[f64;256];6], end: usize, a: &Allocation) -> Self {
        let mut band = Bandwidth { end,..Bandwidth::default() };
        // One D15 set is shared by all six blocks. Only reduce exponents
        // when enforcing the two-step differential in either direction.
        let e = &mut band.exponents;
        for i in 0..end {
            let peak = blocks.iter().map(|v| v[i].abs()).fold(0.0,f64::max);
            let mut x = 0;
            while x<24 && peak*f64::from(1u32<<x)<0.5 { x+=1; }
            e[i] = if i==0 { x.min(15) } else { x.min(e[i-1]+2) };
        }
        for i in (1..end).rev() { e[i-1]=e[i-1].min(e[i]+2); }
        let mask=band.mask(a);
        Self { band,mask,blocks,bap:[0;256] }
    }

    fn exponents(&self, w: &mut Writer) {
        let e=&self.band.exponents;
        w.put(4,e[0] as usize);
        for i in (1..self.band.end).step_by(3) {
            let mut value=0;
            for j in i..i+3 { value=5*value+usize::from(e[j]+2-e[j-1]); }
            w.put(7,value);
        }
        if self.band.end!=7 { w.put(2,0); }
    }
}

fn allocation(channels: &mut [Spectrum], a: &mut Allocation, snr: usize) -> usize {
    a.coarse=(snr/16) as i32;
    let mut counts=[0usize;16];
    for c in channels {
        c.band.fine=(snr%16) as i32;
        if snr==0 { c.bap.fill(0); }
        else { c.band.pointers(a,&c.mask,&mut c.bap); }
        for &v in &c.bap[..c.band.end] { counts[v as usize]+=1; }
    }
    counts.iter().enumerate().map(|(i,&v)| v.div_ceil(GROUP.get(i).copied().unwrap_or(1))*WIDTH[i]).sum()
}

fn quantize(v: f64, code: usize) -> usize {
    if code>=6 {
        let half = 1<<(WIDTH[code]-1);
        let scaled = (v*f64::from(half)).round() as i32;
        return (scaled.clamp(-half,half-1)&(half*2-1)) as usize;
    }
    let n = LEVELS[code];
    ((v*n as f64*0.5).round() as i32+(n/2) as i32).clamp(0,n as i32-1) as usize
}

fn mantissas(w: &mut Writer, channels: &[Spectrum], block: usize) {
    let mut words: Vec<(usize,usize)> = Vec::new();
    let mut pending=[0;6];
    let mut slots=[0;6];
    for c in channels {
        for i in 0..c.band.end {
            let code=c.bap[i] as usize;
            if code==0 { continue; }
            let value=c.blocks[block][i]*f64::from(1u32<<c.band.exponents[i]);
            let digit=quantize(value,code);
            if code>=6 { words.push((WIDTH[code],digit)); }
            else {
                if pending[code]==0 {
                    slots[code]=words.len();
                    words.push((WIDTH[code],0));
                    pending[code]=GROUP[code];
                }
                pending[code]-=1;
                words[slots[code]].1+=digit*LEVELS[code].pow(pending[code] as u32);
            }
        }
    }
    for (n,v) in words { w.put(n,v); }
}

pub(super) fn checksums(frame: &mut [u8]) {
    let mid=split(frame.len());
    // crc1 is transmitted before the bytes it checks. Run the polynomial
    // register backwards from the required all-zero state at the split.
    let mut first=0u16;
    frame[2..4].fill(0);
    for &v in frame[2..mid].iter().rev() {
        for _ in 0..8 {
            first=(first>>1)^if first&1!=0 { 0xc002 } else { 0 };
        }
        first^=u16::from(v)<<8;
    }
    frame[2..4].copy_from_slice(&first.to_be_bytes());
    let end=frame.len()-2;
    let mut last=crc(&frame[mid..end]);
    if last==0x0b77 {
        frame[end-1]^=1;
        last=crc(&frame[mid..end]);
    }
    frame[end..].copy_from_slice(&last.to_be_bytes());
}

pub struct Encoder {
    rate: usize,
    count: usize,
    bitrate: usize,
    phase: usize,
    history: Vec<[i16;256]>,
}

impl Encoder {
    /// Mono, stereo or 5.1, in speaker order. Bitrate in kilobits per second.
    pub fn new(rate: usize, count: usize, kbps: usize) -> R<Self> {
        let rate=RATES.iter().position(|&v| v==rate).ok_or_else(|| feature(&format!("input rate {rate}")))?;
        let bitrate=KBPS.iter().position(|&v| v==kbps).ok_or_else(|| feature(&format!("{kbps} kb/s")))?;
        if !matches!(count,1|2|6) || kbps<count*48 {
            return Err(feature(&format!("{count} channels at {kbps} kb/s")));
        }
        Ok(Self { rate,count,bitrate,phase:0,history:vec![[0;256];count] })
    }

    fn prefix(&self, code: usize, spectra: &[Spectrum], snr: usize) -> Writer {
        let mut w=Writer::default();
        w.put(16,0x0b77);
        w.put(16,0);
        w.put(2,self.rate);
        w.put(6,code);
        w.put(5,8);
        w.put(3,0);
        match self.count {
            1 => w.put(3,1),
            2 => { w.put(3,2); w.put(2,0); }
            _ => { w.put(3,7); w.put(4,0); }
        }
        let lfe=self.count==6;
        let nf=self.count-usize::from(lfe);
        w.put(1,usize::from(lfe));
        w.put(5,31);
        w.put(8,0); // No optional BSI.
        w.put(2*nf+1,0); // Long blocks, dither and dynamic range control off.
        w.put(2,2); // Independent spectra.
        if nf==2 { w.put(5,16); }
        for _ in 0..nf { w.put(2,1); }
        if lfe { w.put(1,1); }
        for c in &spectra[..nf] { w.put(6,(c.band.end-73)/3); }
        for c in spectra { c.exponents(&mut w); }
        w.put(1,1);
        for v in [2,1,1,2] { w.put(2,v); }
        w.put(3,4);
        w.put(1,1);
        w.put(6,snr/16);
        for _ in spectra { w.put(4,snr&15); w.put(3,4); }
        w.put(2,0);
        w
    }

    /// One syncframe for exactly 1,536 interleaved samples per channel.
    /// The long transform introduces 256 samples of delay.
    pub fn encode(&mut self, pcm: &[i16]) -> R<Vec<u8>> {
        if pcm.len()!=1536*self.count {
            return Err(invalid(&format!("expected {} PCM values, got {}",1536*self.count,pcm.len())));
        }
        let rate=RATES[self.rate];
        let phase=self.phase+KBPS[self.bitrate]*96000%rate;
        let code=self.bitrate*2+usize::from(phase>=rate);
        let bytes=2*frame_words(rate,code)?;
        let boundary=split(bytes)*8;
        let lfe=self.count==6;
        let nf=self.count-usize::from(lfe);
        let mut params=Allocation { floor:0x1f0,..Allocation::new(self.rate) };
        let mut spectra=Vec::new();
        let mut history=self.history.clone();
        for (ch,prev) in history.iter_mut().enumerate() {
            let source=if lfe { [0,2,1,4,5,3][ch] } else { ch };
            let end=if ch==nf { 7 } else { 253 };
            let blocks=std::array::from_fn(|block| {
                let mut input=[0.0;512];
                for n in 0..256 {
                    input[n]=f64::from(prev[n])*WINDOW[n]/32768.0;
                    prev[n]=pcm[(block*256+n)*self.count+source];
                    input[n+256]=f64::from(prev[n])*WINDOW[255-n]/32768.0;
                }
                forward(&input,end)
            });
            spectra.push(Spectrum::new(blocks,end,&params));
        }
        let prefix=self.prefix(code,&spectra,0).bits;
        // Later blocks reuse the strategy, exponents and allocation.
        let overhead=4*nf+6+usize::from(lfe)+usize::from(nf==2);
        let mut lo=0;
        let mut hi=1024;
        while hi-lo>1 {
            let mid=(lo+hi)/2;
            let bits=allocation(&mut spectra,&mut params,mid);
            if prefix+overhead+2*bits<=boundary && prefix+5*overhead+6*bits+18<=bytes*8 {
                lo=mid;
            } else { hi=mid; }
        }
        let bits=allocation(&mut spectra,&mut params,lo);
        let mut w=self.prefix(code,&spectra,lo);
        // Silent blocks may need skip bytes to keep block 5 in the final 3/8.
        let mut pad=boundary.saturating_sub(prefix+5*(overhead+bits));
        for block in 0..6 {
            if block>0 {
                w.put(overhead-1,0);
                if block>=2 && pad>0 {
                    let skip=pad.saturating_sub(9).div_ceil(8).min(511);
                    w.put(1,1);
                    w.put(9,skip);
                    for _ in 0..skip { w.put(8,0); }
                    pad=pad.saturating_sub(9+8*skip);
                } else { w.put(1,0); }
            }
            if block==5 && w.bits<boundary { return Err(invalid("encoder last block begins too early")); }
            mantissas(&mut w,&spectra,block);
            if block==1 && w.bits>boundary { return Err(invalid("encoder exceeds first CRC region")); }
        }
        if w.bits+18>bytes*8 { return Err(invalid("encoder exceeds frame budget")); }
        w.bytes.resize(bytes,0);
        checksums(&mut w.bytes);
        self.history=history;
        self.phase=phase%rate;
        Ok(w.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Decoder,inspect};

    #[test]
    fn quantizers() {
        let silent=Spectrum::new([[0.0;256];6],253,&Allocation::new(0));
        assert_eq!(silent.band.exponents[..6],[15,17,19,21,23,24]);
        assert_eq!(quantize(-1.0,1),0);
        assert_eq!(quantize(0.0,2),2);
        assert_eq!(quantize(1.0,4),10);
        assert_eq!(quantize(-1.0,6),16);
        assert_eq!(quantize(1.0,15),32767);
        assert_eq!(quantize(-0.25,14),14336);
    }

    #[test]
    fn crc_regions() {
        let mut frame=[0u8;140];
        frame[0..6].copy_from_slice(&[11,119,0,0,65,64]);
        checksums(&mut frame);
        assert!(inspect(&frame).is_ok());
        assert_eq!(crc(&frame[2..86]),0);
        assert_eq!(crc(&frame[86..]),0);
        for i in 2..frame.len() {
            let mut bad=frame;
            bad[i]^=1;
            assert!(inspect(&bad).is_err());
        }
    }

    #[test]
    fn shape_and_delay() {
        assert!(Encoder::new(96000,1,96).is_err());
        assert!(Encoder::new(44100,3,192).is_err());
        assert!(Encoder::new(44100,6,128).is_err());
        assert!(Encoder::new(44100,1,130).is_err());
        let mut e=Encoder::new(44100,1,640).unwrap();
        assert!(e.encode(&[0;1535]).is_err());
        let mut d=Decoder::new();
        let empty=e.encode(&[0;1536]).unwrap();
        assert_eq!(empty.len(),2786);
        assert_eq!(d.decode(&empty).unwrap().planes[0],[0.0;1536]);
        let mut impulse=[0;1536];
        impulse[33]=24000;
        let x=e.encode(&impulse).unwrap();
        let pcm=d.decode(&x).unwrap();
        let y=&pcm.planes[0];
        assert_eq!(y.iter().enumerate().max_by(|a,b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0,289);
        assert!(y[289]>22500.0/32768.0);
    }
}
