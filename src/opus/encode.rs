//! Mono SILK encoder for 20 ms at 8, 12 or 16 kHz.
use super::{invalid,lpc,silk::{excite,noise,splits},synthesis::{gain,predict},tables::*,R};
use crate::unsupported;

// §5.1. Carry propagation can be deferred until the entire packet is known.
struct Writer {
    low: u32,
    width: u32,
    digits: Vec<u16>,
}

impl Writer {
    fn new() -> Self {
        Self { low: 0, width: 1<<31, digits: vec![] }
    }

    fn put(&mut self, pdf: &[u8], index: usize) {
        let before = pdf[..index].iter().map(|&x| u32::from(x)).sum::<u32>();
        let size = u32::from(pdf[index]);
        let unit = self.width >> 8;
        if before!=0 {
            self.low += self.width-unit*(256-before);
            self.width = unit*size;
        } else {
            // The first interval receives the remainder, as in §4.1.
            self.width -= unit*(256-size);
        }
        while self.width<=1<<23 {
            self.digits.push((self.low>>23) as u16);
            self.low = (self.low<<8)&0x7fff_ffff;
            self.width <<= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let limit = u64::from(self.low)+u64::from(self.width);
        let mut unit = 1u64<<31;
        let mut end = loop {
            let start = u64::from(self.low).div_ceil(unit)*unit;
            if start+unit<=limit { break start as u32; }
            unit >>= 1;
        };
        while end!=0 {
            self.digits.push((end>>23) as u16);
            end = (end<<8)&0x7fff_ffff;
        }
        let mut carry = 0;
        for x in self.digits.iter_mut().rev() {
            *x += carry;
            carry = *x>>8;
        }
        let mut bytes: Vec<_> = self.digits.into_iter().map(|x| x as u8).collect();
        while bytes.last()==Some(&0) { bytes.pop(); }
        bytes.resize(bytes.len().max(2),0);
        bytes
    }

    fn partition(&mut self, group: &[usize], sum: usize) {
        if group.len()==1 || sum==0 { return; }
        let (a,b) = group.split_at(group.len()/2);
        let left = a.iter().sum();
        self.put(splits(group.len())[sum-1],left);
        self.partition(a,left);
        self.partition(b,sum-left);
    }

    fn pulses(&mut self, raw: &[i32], ty: usize) {
        let mut blocks = Vec::new();
        for group in raw.chunks_exact(16) {
            let mut pulses = [0;16];
            for (v,&x) in pulses.iter_mut().zip(group) { *v=x.unsigned_abs() as usize; }
            let mut bits = 0;
            while pulses.iter().sum::<usize>()>16 {
                for x in &mut pulses { *x>>=1; }
                bits+=1;
            }
            blocks.push((pulses,pulses.iter().sum::<usize>(),bits));
        }
        let rate = (0..9).max_by_key(|&i| {
            let mut score = u128::from(RATE[0][i]);
            for &(_,sum,bits) in &blocks {
                score = score.saturating_mul(u128::from(COUNT[i][if bits>0 {17} else {sum}]));
            }
            score
        }).unwrap();
        self.put(RATE[0],rate);
        for &(_,sum,bits) in &blocks {
            for b in 0..=bits {
                self.put(COUNT[if b==0 { rate } else { 9 }],if b==bits { sum } else { 17 });
            }
        }
        for &(ref pulses,sum,_) in &blocks { self.partition(pulses,sum); }
        for (group,&(_,_,bits)) in raw.chunks_exact(16).zip(&blocks) {
            for &x in group {
                for b in (0..bits).rev() { self.put(LSB[0],((x.unsigned_abs()>>b)&1) as usize); }
            }
        }
        for (group,&(_,sum,_)) in raw.chunks_exact(16).zip(&blocks) {
            for &x in group {
                if x!=0 { self.put(SIGN[ty*7+sum.min(6)],usize::from(x>0)); }
            }
        }
    }
}

pub struct Encoded {
    pub packet: Vec<u8>,
    pub range: u32,
}

#[derive(Clone)]
pub struct Encoder {
    band: usize,
    last_gain: i32,
    history: [f64;16],
    filters: [[f64;16];32],
}

impl Encoder {
    pub fn new(sample_rate: usize) -> R<Self> {
        let band = match sample_rate {
            8000 => 0,
            12000 => 1,
            16000 => 2,
            _ => return Err(unsupported("unsupported_format",&format!("Opus: input rate {sample_rate} Hz"))),
        };
        let wide = band==2;
        let filters = std::array::from_fn(|i| lpc::coefficients(&lpc::frequencies(wide,i,&[0;16]),wide));
        Ok(Self { band, last_gain: 0, history: [0.0;16], filters })
    }

    /// Encode exactly 20 ms of signed mono PCM. No lookahead or implicit padding.
    pub fn encode(&mut self, pcm: &[i16]) -> R<Encoded> {
        let n = super::silk::rate(self.band)*5;
        if pcm.len()!=4*n {
            return Err(invalid(&format!("expected {} mono samples, got {}",4*n,pcm.len())));
        }
        let mut w = Writer::new();
        let active = pcm.iter().any(|&x| x.unsigned_abs()>16);
        w.put(&[128,128],usize::from(active));
        w.put(&[128,128],0);
        self.channel(&mut w,pcm,active,12.0);
        let range = w.width;
        let mut packet = vec![((4*self.band+1)<<3) as u8];
        packet.extend(w.finish());
        if packet.len()>1276 { return Err(invalid("encoded SILK frame exceeds 1275 bytes")); }
        Ok(Encoded { packet,range })
    }

    fn channel(&mut self,w:&mut Writer,pcm:&[i16],active:bool,level:f64) {
        let n = super::silk::rate(self.band)*5;
        let count = pcm.len()/n;
        let ty = if active { 2 } else { 0 };
        let wide = self.band==2;
        let d = if wide { 16 } else { 10 };
        let mut signal = self.history.to_vec();
        signal.extend(pcm.iter().map(|&x| f64::from(x)));
        let mut best = f64::INFINITY;
        let mut first = 0;
        let mut a = [0.0;16];
        for i in 0..32 {
            let trial = self.filters[i];
            let mut score = 0.0;
            // Four independent samples per tap, with the original summation order.
            for j in (16..signal.len()).step_by(4) {
                let mut prediction = [0.0;4];
                for (k,&tap) in trial[..d].iter().enumerate() {
                    let pos = j-1-k;
                    let window = &signal[pos..pos+4];
                    for x in 0..4 { prediction[x] += tap*window[x]; }
                }
                for x in 0..4 {
                    let error = signal[j+x]-prediction[x];
                    score += error*error;
                }
                if score>=best { break; }
            }
            if score<best { best=score; first=i; a=trial; }
        }
        w.put(TYPE[usize::from(active)],ty);
        let mut seed = 0;
        let mut raw = Vec::with_capacity(4*n);
        let mut synth = self.history.to_vec();
        for s in 0..count {
            let start = 16+s*n;
            let mut peak: f64 = 0.0;
            for j in start..start+n {
                peak = peak.max((signal[j]-predict(&a[..d],&signal[..j])).abs());
            }
            let desired = (0..63).find(|&i| gain(i)*level>=peak).unwrap_or(63);
            let log = if s==0 {
                let log = desired.max(self.last_gain-16);
                w.put(GAIN[ty/2],log as usize/8);
                w.put(FINE[0],log as usize%8);
                log
            } else {
                let delta = (0..=40).find(|&i| (2*i-16).max(self.last_gain+i-4)>=desired).unwrap_or(40);
                w.put(DELTA[0],delta as usize);
                (2*delta-16).max(self.last_gain+delta-4).clamp(0,63)
            };
            self.last_gain = log;
            let g = gain(log);
            for &sample in &signal[start..start+n] {
                let p = predict(&a[..d],&synth);
                seed = noise(seed);
                let target = (sample-p)/g * if seed>>31==0 { 1.0 } else { -1.0 };
                let x = (target-25.0/256.0).round().clamp(-127.0,127.0) as i32;
                raw.push(x);
                synth.push(p+g*f64::from(excite(x,25,seed))/256.0);
                seed = seed.wrapping_add_signed(x);
            }
        }
        w.put(STAGE1[2*usize::from(wide)],first);
        for &i in (if wide { INDEX16 } else { INDEX10 })[first] {
            w.put(if wide { LARGE[i-8] } else { SMALL[i] },4);
        }
        if count==4 { w.put(INTERPOLATE[0],4); }
        raw.resize(raw.len().next_multiple_of(16),0);
        w.put(SEED[0],0);
        w.pulses(&raw,ty);
        self.history.copy_from_slice(&synth[synth.len()-16..]);
    }
}

mod packet;
pub use packet::{PacketEncoder,RateControl,Coding};

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Decoder,range::Range};

    #[test]
    fn carry_and_remainder() {
        let mut w = Writer::new();
        let mut items = Vec::new();
        for i in 0..1024 {
            let index = (i*47+i/7)%41;
            w.put(DELTA[0],index);
            items.push(index);
        }
        let range = w.width;
        let bytes = w.finish();
        let mut r = Range::new(&bytes);
        for i in items { assert_eq!(r.symbol(DELTA[0]),i); }
        assert_eq!(range,r.rng);
        let mut w = Writer::new();
        for _ in 0..16 { w.put(&[128,128],1); }
        assert_eq!(w.finish(),[255,255]);
    }

    #[test]
    fn frame_size_and_rate() {
        assert!(Encoder::new(48000).is_err());
        let mut e = Encoder::new(8000).unwrap();
        assert!(e.encode(&[0;159]).is_err());
        assert!(e.encode(&[0;161]).is_err());
    }

    #[test]
    fn reconstruction() {
        for (band,rate) in [8000,12000,16000].into_iter().enumerate() {
            let mut e = Encoder::new(rate).unwrap();
            let mut d = Decoder::new();
            for amplitude in [0,12000,-32767,1,1000] {
                let signal: Vec<_> = (0..rate/50).map(|i| if i%31<15 { amplitude } else { -amplitude }).collect();
                let coded = e.encode(&signal).unwrap();
                assert_eq!(coded.packet[0],[8,40,72][band]);
                let result = d.decode(&coded.packet).unwrap();
                assert_eq!(result.range,coded.range);
                assert_eq!(result.samples.len(),960);
                if amplitude==0 { assert!(result.samples.iter().all(|x| x.abs()<=2)); }
                if amplitude==12000 {
                    let start = [32,37,37][band];
                    for (x,y) in signal.iter().zip(result.samples[start..].iter().step_by(48000/rate)) {
                        assert!(x.abs_diff(*y)<2500);
                    }
                }
            }
        }
    }
}
