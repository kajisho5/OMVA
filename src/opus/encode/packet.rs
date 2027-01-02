//! Bounded rate search and packetization (RFC 6716 §§2.1, 3, 4.2, 5).
use super::{Encoded,Encoder,Writer,invalid,unsupported,R,WEIGHTS,MID};

#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub enum RateControl { Constant, Variable }

#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub enum Coding { Auto, Silk, Celt, Hybrid }

#[derive(Clone)]
pub struct PacketEncoder {
    channels:usize,
    rate:usize,
    bps:usize,
    control:RateControl,
    coding:Coding,
    mid:Encoder,
    side:Encoder,
    fraction:usize,
}

fn limit(message:&str) -> crate::PErr { unsupported("unsupported_format",message) }

impl PacketEncoder {
    /// PCM rate 8, 12 or 16 kHz. The bit rate includes Opus packet headers.
    pub fn new(rate:usize,channels:usize,bps:usize,control:RateControl,coding:Coding) -> R<Self> {
        if !(1..=2).contains(&channels) || !(6000..=510000).contains(&bps) {
            return Err(invalid("expected 1 or 2 channels and 6000..510000 bits per second"));
        }
        let mid = Encoder::new(rate)?;
        Ok(Self {rate,channels,bps,control,coding,side:mid.clone(),mid,fraction:0})
    }

    // Compare energy in first differences with total energy. High-frequency
    // material favors the transform. This is a heuristic, not a speech detector.
    fn select(&self,pcm:&[i16],ticks:usize) -> Coding {
        if self.coding!=Coding::Auto { return self.coding; }
        if ticks<4 { return Coding::Celt; }
        let mut energy = 0i64;
        let mut detail = 0i64;
        for (i,&v) in pcm.iter().enumerate() {
            let x = i64::from(v);
            energy += x*x;
            if i>=self.channels {
                let d = x-i64::from(pcm[i-self.channels]);
                detail += d*d;
            }
        }
        if detail>energy { Coding::Celt }
        else if detail*3>energy { Coding::Hybrid }
        else { Coding::Silk }
    }

    /// One interleaved packet. An error never advances the predictor or byte clock.
    pub fn encode(&mut self,pcm:&[i16]) -> R<Encoded> {
        let step = self.rate/400*self.channels;
        let ticks = pcm.len()/step;
        if !pcm.len().is_multiple_of(step) || !matches!(ticks,1|2|4|8|16|24) {
            return Err(invalid("expected 2.5, 5, 10, 20, 40 or 60 ms interleaved PCM"));
        }
        let mode = self.select(pcm,ticks);
        let per = ticks.min(8);
        let conf = match mode {
            Coding::Silk if per>=4 => 4*self.mid.band+usize::from(per==8),
            Coding::Celt if pcm.iter().all(|&x| x==0) =>
                (if self.rate==8000 {16} else {20})+per.trailing_zeros() as usize,
            Coding::Celt => return Err(limit("Opus: non-silent CELT pulse allocation unavailable")),
            Coding::Hybrid => return Err(limit("Opus: hybrid CELT energy coding unavailable")),
            _ => return Err(limit("Opus: SILK requires at least 10 ms")),
        };
        let mut state = self.clone();
        let total = self.bps*ticks+self.fraction;
        let budget = total/3200;
        state.fraction = total%3200;
        let count = ticks/per;
        let toc = ((conf<<3)|((self.channels-1)<<2)) as u8;
        let mut frames = vec![];
        let mut range = 0;
        let overhead = if count==1 { 1 } else { 2+2*(count-1) };
        let mut left = budget.saturating_sub(overhead);
        for block in pcm.chunks_exact(per*step) {
            let cap = (left/(count-frames.len())).min(1275);
            let payload = if mode==Coding::Celt {
                state.mid = Encoder::new(self.rate)?;
                state.side = state.mid.clone();
                range = 1<<24;
                vec![255,254]
            } else {
                let mut mid = Vec::new();
                let mut side = Vec::new();
                for p in block.chunks_exact(self.channels) {
                    let l = i32::from(p[0]);
                    let r = i32::from(p[self.channels-1]);
                    mid.push(((l+r)/2) as i16);
                    if self.channels==2 { side.push(((l-r)/2) as i16); }
                }
                let mut chosen = None;
                // Search the quantizer step using actual packet sizes. Carry
                // propagation and shell boundaries make cost non-monotone.
                for level in [64.0,48.0,32.0,24.0,16.0,12.0,8.0,6.0,4.0,3.0,2.0,1.5,1.0,0.75,0.5,0.25,0.125] {
                    let mut trial = state.clone();
                    let (data,r) = trial.speech(&mid,&side,level);
                    if data.len()<=cap {
                        chosen = Some(data);
                        range = r;
                        state = trial;
                        break;
                    }
                }
                chosen.ok_or_else(|| limit("Opus: SILK frame does not fit packet budget"))?
            };
            left = left.saturating_sub(payload.len());
            frames.push(payload);
        }
        let target = if self.control==RateControl::Constant {Some(budget)} else {None};
        let packet = pack(toc,&frames,target)?;
        if packet.len()>budget { return Err(limit("Opus: byte budget below minimum packet length")); }
        *self = state;
        Ok(Encoded { packet,range })
    }

    fn speech(&mut self,mid:&[i16],side:&[i16],level:f64) -> (Vec<u8>,u32) {
        let mut w = Writer::new();
        let active = |p:&[i16]| p.iter().any(|&s| s.unsigned_abs()>16);
        for p in [mid,side].into_iter().take(self.channels) {
            w.put(&[128,128],usize::from(active(p)));
            w.put(&[128,128],0);
        }
        if self.channels==2 {
            // Table 7, interval [-820,820], center subdivision gives
            // two zero weights. Code the actual side residual separately.
            w.put(WEIGHTS[0],12);
            for _ in 0..2 { w.put(WEIGHTS[1],1); w.put(WEIGHTS[2],2); }
            if !active(side) { w.put(MID[0],0); }
        }
        self.mid.channel(&mut w,mid,active(mid),level);
        if self.channels==2 { self.side.channel(&mut w,side,active(side),level); }
        let range = w.width;
        (w.finish(),range)
    }
}

fn pack(toc:u8,frames:&[Vec<u8>],target:Option<usize>) -> R<Vec<u8>> {
    if frames.len()==1 && target.is_none_or(|n| n==1+frames[0].len()) {
        let mut packet = vec![toc];
        packet.extend(&frames[0]);
        return Ok(packet);
    }
    let vbr = frames.windows(2).any(|w| w[0].len()!=w[1].len());
    let mut packet = vec![toc|3,frames.len() as u8|if vbr {128} else {0}];
    let mut lengths = vec![];
    if vbr {
        for f in &frames[..frames.len()-1] {
            let n = f.len();
            if n<252 { lengths.push(n as u8); }
            else { lengths.extend([(252+n%4) as u8,((n-252)/4) as u8]); }
        }
    }
    let size = 2+lengths.len()+frames.iter().map(Vec::len).sum::<usize>();
    let mut gap = target.unwrap_or(size).checked_sub(size).ok_or_else(|| limit("Opus: framing exceeds byte budget"))?;
    if gap!=0 {
        packet[1] |= 64;
        while gap>255 { packet.push(255); gap-=255; }
        packet.push((gap-1) as u8);
    }
    packet.extend(lengths);
    for f in frames { packet.extend(f); }
    packet.resize(target.unwrap_or(size),0);
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus::{parse,Decoder};

    #[test]
    fn packet_clock_and_channels() {
        for rate in [8000,12000,16000] {
            for ch in [1,2] {
                for control in [RateControl::Constant,RateControl::Variable] {
                    let mut e = PacketEncoder::new(rate,ch,128000,control,Coding::Auto).unwrap();
                    let mut d = Decoder::new();
                    for ms in [10,20,40,60] {
                        let x:Vec<_> = (0..rate*ms/1000).flat_map(|i| {
                            let v = (12000.0*crate::math::sin_pi(0.05*i as f64)) as i16;
                            [v,-v/2].into_iter().take(ch)
                        }).collect();
                        let p = e.encode(&x).unwrap();
                        if control==RateControl::Constant { assert_eq!(p.packet.len(),16*ms); }
                        if ch==2 {
                            for frame in parse(&p.packet).unwrap().frames {
                                let band = e.mid.band;
                                let (intervals,_) = crate::opus::silk::read(frame,band,ms.min(20)*48,true).unwrap();
                                assert_eq!(intervals[0].weights,[0,0]);
                            }
                        }
                        let a = d.decode(&p.packet).unwrap();
                        assert_eq!(a.channels,ch);
                        assert_eq!(a.samples.len(),48*ms*ch);
                        assert_eq!(a.range,p.range);
                        let delay = match rate {8000=>32,_=>37};
                        let mut error = 0i64;
                        for (src,dst) in x.chunks_exact(ch).zip(a.samples[delay*ch..].chunks_exact(ch).step_by(48000/rate)) {
                            for (&s,&v) in src.iter().zip(dst) { error += i64::from(s.abs_diff(v)).pow(2); }
                        }
                        assert!(error<900*900*x.len() as i64,"{rate} {ch} {ms} {error}");
                    }
                }
            }
        }
    }

    #[test]
    fn padding_and_lengths() {
        let f = vec![vec![1;252],vec![2;1275],vec![3;10]];
        for extra in [0,1,2,254,255,256,510,511,700] {
            let n = 2+4+252+1275+10+extra;
            let p = pack(8,&f,Some(n)).unwrap();
            assert_eq!(p.len(),n);
            assert_eq!(parse(&p).unwrap().frames,f);
        }
    }

    #[test]
    fn silence_and_limits() {
        for b in [5999,510001,usize::MAX] {
            assert!(PacketEncoder::new(16000,1,b,RateControl::Constant,Coding::Auto).is_err());
        }
        let mut e = PacketEncoder::new(16000,2,510000,RateControl::Constant,Coding::Auto).unwrap();
        let mut bytes = 0;
        for _ in 0..4 {
            assert!(e.encode(&[7;80]).is_err());
            let p = e.encode(&[0;80]).unwrap();
            bytes += p.packet.len();
            assert_eq!(Decoder::new().decode(&p.packet).unwrap().samples,vec![0;240]);
        }
        assert_eq!(bytes,637);
        let mut low = PacketEncoder::new(8000,1,6000,RateControl::Constant,Coding::Silk).unwrap();
        assert_eq!(low.encode(&[0;160]).unwrap().packet.len(),15);
        assert!(low.encode(&[0;40]).is_err());
    }
}

#[cfg(test)]
mod damage {
    use super::*;
    #[test]
    fn malformed_interleaved_pcm() {
        let mut enc = PacketEncoder::new(16000,2,64000,RateControl::Constant,Coding::Auto).unwrap();
        let mut state = 8251u32;
        let mut next = || { state = state.wrapping_mul(1664525).wrapping_add(1013904223); state };
        let data:Vec<_> = (0..4096).map(|_| next() as i16).collect();
        for _ in 0..2048 {
            let n = (next() as usize%2048)*2+1;
            assert!(enc.encode(&data[..n]).is_err());
        }
        assert_eq!(enc.encode(&[0;640]).unwrap().packet,
            PacketEncoder::new(16000,2,64000,RateControl::Constant,Coding::Auto).unwrap().encode(&[0;640]).unwrap().packet);
    }
}
