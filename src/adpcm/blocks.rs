use super::{bad,no,R,State,Codec::{self,*},STEP,MS_COEFFICIENTS,xa};

/// One stream. Keep it between calls to preserve Yamaha, OKI, ima4 and
/// XA history. An error never advances the predictor state.
#[derive(Clone)]
pub struct Adpcm {
    codec:Codec,channels:usize,bits:u8,table:Vec<(i16,i16)>,choice:Option<[u8;2]>,
    history:[State;2],xa:[xa::History;2],started:bool,
}

impl Adpcm {
    pub fn new(codec:Codec,channels:usize) -> R<Self> {
        if !(1..=2).contains(&channels) { return Err(no("expected one or two ADPCM channels")); }
        let state = match codec { Yamaha=>State::Width(0,127),_=>State::Index(0,0,codec==Oki) };
        Ok(Self { codec,channels,bits:4,choice:None,table:MS_COEFFICIENTS.to_vec(),
            history:[state;2],xa:Default::default(),started:false })
    }

    pub fn codec(&self) -> Codec { self.codec }
    pub fn channels(&self) -> usize { self.channels }
    pub fn bits(&self) -> u8 { self.bits }
    pub(super) fn selection(&self) -> Option<[u8;2]> { self.choice }
    pub fn coefficients(&self) -> &[(i16,i16)] { &self.table }

    /// Set the DVI or XA sample width before the first block.
    pub fn with_bits(mut self,bits:u8) -> R<Self> {
        if self.started || !matches!((self.codec,bits),(_,4)|(Ima,3)|(Xa,8)) {
            return Err(no("invalid ADPCM width or change in a running stream"));
        }
        self.bits = bits;
        Ok(self)
    }

    /// Accept the full table, including the seven mandatory WAVE pairs.
    pub fn with_coefficients(mut self,pairs:&[(i16,i16)]) -> R<Self> {
        if self.codec!=Microsoft || !pairs.starts_with(&MS_COEFFICIENTS) || pairs.len()>256 {
            return Err(bad("invalid MS ADPCM coefficient table"));
        }
        self.table = pairs.to_vec();
        self.choice = None;
        Ok(self)
    }

    /// Force one index per channel for MS or XA encoding, or pass None
    /// for an independent search per channel and block.
    pub fn predictors(&mut self,choice:Option<[u8;2]>) -> R<()> {
        let count = match self.codec { Microsoft=>self.table.len(),Xa=>4,_=>return Err(no("no linear predictor table")) };
        if choice.is_some_and(|ids| ids[..self.channels].iter().any(|&i| i as usize>=count)) {
            return Err(bad("ADPCM predictor outside table"));
        }
        self.choice = choice;
        Ok(())
    }

    pub fn block_frames(&self,bytes:usize) -> R<usize> {
        let n = self.channels;
        if bytes==0 || bytes>1<<20 { return Err(bad("ADPCM block length outside 1 to 1048576")); }
        match self.codec {
            QuickTime if bytes==34*n => Ok(64),
            Microsoft if bytes>=7*n => Ok(2+2*(bytes-7*n)/n),
            Ima if bytes>=4*n => {
                let tail = bytes-4*n;
                if (self.bits==3 && !tail.is_multiple_of(12*n)) ||
                    (self.bits==4 && n==2 && !tail.is_multiple_of(4*n)) {
                    return Err(bad("incomplete interleaved IMA word group"));
                }
                Ok(1+tail*8/n/self.bits as usize)
            },
            Oki|Yamaha => Ok(bytes*2/n),
            Xa if bytes==128 => Ok(896/self.bits as usize/n),
            _ => Err(bad("invalid ADPCM block size for channel count")),
        }
    }

    pub fn decode(&mut self,b:&[u8]) -> R<Vec<i16>> {
        let n = self.channels;
        let frames = self.block_frames(b.len())?;
        let mut states = self.history;
        let mut pcm = vec![0;frames*n];
        match self.codec {
            Xa => xa::decode(&mut self.xa,n,self.bits,b,&mut pcm)?,
            Yamaha|Oki => {
                for (i,v) in pcm.iter_mut().enumerate() {
                    let hi = (i%2==0)==(self.codec==Oki);
                    *v = states[i%n].apply(if hi { b[i/2]>>4 } else { b[i/2]&15 })?;
                }
            },
            QuickTime => for (ch,block) in b.chunks_exact(34).enumerate() {
                let (mut state,_,_) = QuickTime.header(block)?;
                // The nine-bit predictor is a seek point. During continuous
                // playback keep the seven lost low bits if the index and
                // predictor still describe the same state.
                if let (State::Index(p,i,_),State::Index(q,j,_)) = (state,states[ch]) {
                    if self.started && i==j && p.abs_diff(q)<=127 { state = states[ch]; }
                }
                for (t,&x) in block[2..].iter().enumerate() {
                    pcm[ch+2*t*n] = state.apply(x&15)?;
                    pcm[ch+(2*t+1)*n] = state.apply(x>>4)?;
                }
                states[ch] = state;
            },
            Ima => for ch in 0..n {
                let (state,_,initial) = Ima.header(&b[4*ch..])?;
                states[ch] = if self.bits==3 { State::Three(i32::from(initial[0]),i32::from(b[4*ch+2])) } else { state };
                pcm[ch] = initial[0];
                let width = self.bits as usize;
                for t in 0..frames-1 {
                    let bit = t*width;
                    let byte = |k:usize| b[4*n+4*(n*(k/4)+ch)+k%4];
                    let mut code = byte(bit/8)>>(bit%8);
                    if bit%8+width>8 { code |= byte(bit/8+1)<<(8-bit%8); }
                    pcm[(t+1)*n+ch] = states[ch].apply(code&((1<<width)-1))?;
                }
            },
            Microsoft => {
                for ch in 0..n {
                    let pair = *self.table.get(b[ch] as usize).ok_or_else(|| bad("MS predictor index outside coefficient table"))?;
                    let get = |base:usize| {
                        let at = base*n+2*ch;
                        i16::from_le_bytes([b[at],b[at+1]])
                    };
                    let delta = get(1);
                    if delta<16 { return Err(bad("invalid MS ADPCM initial delta")); }
                    pcm[ch] = get(5);
                    pcm[n+ch] = get(3);
                    states[ch] = State::Linear(i64::from(get(3)),i64::from(get(5)),pair,i64::from(delta));
                }
                for (i,v) in pcm[2*n..].iter_mut().enumerate() {
                    let x = b[7*n+i/2];
                    *v = states[i%n].apply(if i%2==0 { x>>4 } else { x&15 })?;
                }
            },
        }
        self.history = states;
        self.started = true;
        Ok(pcm)
    }

    pub fn encode(&mut self,pcm:&[i16]) -> R<Vec<u8>> {
        let n = self.channels;
        if pcm.is_empty() || pcm.len()>2_000_000 || !pcm.len().is_multiple_of(n) {
            return Err(bad("invalid ADPCM block sample count"));
        }
        let frames = pcm.len()/n;
        let len = match self.codec {
            Microsoft if frames>=2 && pcm.len().is_multiple_of(2) => 7*n+(pcm.len()-2*n)/2,
            QuickTime => 34*n,
            Ima if ((pcm.len()-n)*self.bits as usize).is_multiple_of(8) => 4*n+(pcm.len()-n)*self.bits as usize/8,
            Oki|Yamaha => pcm.len()/2,
            Xa => 128,
            _ => return Err(bad("incomplete ADPCM block")),
        };
        if self.block_frames(len)?!=frames { return Err(bad("PCM count does not fill ADPCM packet")); }
        let mut states = self.history;
        let mut out = vec![0;len];
        match self.codec {
            Xa => xa::encode(&mut self.xa,n,self.bits,self.choice,pcm,&mut out),
            Microsoft => self.ms(pcm,&mut out)?,
            Oki|Yamaha => {
                if self.codec==Oki && pcm.iter().any(|x| !(-2048..=2047).contains(x)) {
                    return Err(bad("Dialogic samples must fit 12 bits"));
                }
                for (i,&v) in pcm.iter().enumerate() {
                    let code = states[i%n].best(v)?;
                    if (i%2==0)==(self.codec==Oki) { out[i/2] |= code<<4; } else { out[i/2] |= code; }
                }
            },
            QuickTime|Ima => for ch in 0..n {
                let qt = self.codec==QuickTime;
                let start = usize::from(!qt);
                let mut sample = if qt { i32::from(pcm[ch].saturating_add(64)&!127) } else { i32::from(pcm[ch]) };
                let jump = pcm.get(n+ch).map_or(0,|&x| i32::from(x.abs_diff(pcm[ch])));
                let mut index = STEP.partition_point(|&s| s<jump).min(88) as i32;
                if qt && self.started {
                    if let State::Index(p,i,_) = states[ch] { sample=p; index=i; }
                }
                let mut state = if self.bits==3 { State::Three(sample,index) } else { State::Index(sample,index,false) };
                if qt {
                    let header = (sample as i16&!127)|index as i16;
                    out[ch*34..ch*34+2].copy_from_slice(&header.to_be_bytes());
                } else {
                    out[ch*4..ch*4+2].copy_from_slice(&pcm[ch].to_le_bytes());
                    out[ch*4+2] = index as u8;
                }
                for t in start..frames {
                    let code = state.best(pcm[t*n+ch])?;
                    let bit = (t-start)*self.bits as usize;
                    let byte = |k:usize| if qt { 34*ch+2+k } else { 4*n+4*(n*(k/4)+ch)+k%4 };
                    out[byte(bit/8)] |= code<<(bit%8);
                    if bit%8+self.bits as usize>8 { out[byte(bit/8+1)] |= code>>(8-bit%8); }
                }
                states[ch] = state;
            },
        }
        self.history = states;
        self.started = true;
        Ok(out)
    }

    fn ms(&self,pcm:&[i16],out:&mut [u8]) -> R<()> {
        let n = self.channels;
        for ch in 0..n {
            let (first,second) = (pcm[ch],pcm[n+ch]);
            let initial = first.abs_diff(second).clamp(16,32767);
            let mut best = u64::MAX;
            let mut trial = Vec::new();
            let mut winner = Vec::new();
            for (id,&pair) in self.table.iter().enumerate() {
                if self.choice.is_some_and(|v| v[ch] as usize!=id) { continue; }
                // Estimate residual size from the first few uncompressed
                // frames. Score both initial deltas on decoded samples.
                let mut residual = 0;
                let count = (pcm.len()/n-2).min(16);
                for i in 0..count {
                    let p = &pcm[i*n+ch..];
                    let prediction = (i64::from(p[n])*i64::from(pair.0)+i64::from(p[0])*i64::from(pair.1))/256;
                    residual+=(i64::from(p[2*n])-prediction).abs();
                }
                let estimate = (residual/(count.max(1)*3) as i64).clamp(16,32767) as u16;
                for delta in [initial,estimate] {
                    let mut state = State::Linear(i64::from(second),i64::from(first),pair,i64::from(delta));
                    let mut score = 0;
                    trial.clear();
                    for &x in pcm[2*n..].iter().skip(ch).step_by(n) {
                        let code = state.best(x)?;
                        let State::Linear(value,..) = state else { return Err(bad("expected linear ADPCM state")); };
                        score+=(value-i64::from(x)).unsigned_abs().pow(2);
                        if score>=best { break; }
                        trial.push(code);
                    }
                    if score<best {
                        best = score;
                        out[ch] = id as u8;
                        let at = n+2*ch;
                        out[at..at+2].copy_from_slice(&delta.to_le_bytes());
                        std::mem::swap(&mut trial,&mut winner);
                    }
                    if initial==estimate || best==0 { break; }
                }
                if best==0 { break; }
            }
            for (base,s) in [(3,second),(5,first)] {
                let at = base*n+2*ch;
                out[at..at+2].copy_from_slice(&s.to_le_bytes());
            }
            for (i,&code) in winner.iter().enumerate() {
                let k = i*n+ch;
                out[7*n+k/2] |= code<<(4*(1-k%2));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differential_rounding_and_nibble_order() {
        assert_eq!(Oki.decode(&[0xab,0xca,0x2b,0xef,0x4e,0xc4,0xae]).unwrap()[13],-555);
        assert_eq!(Yamaha.decode(&[0x77;4]).unwrap(),[238,808,2174,5451,13311,32162,32767,32767]);
        let mut y = Adpcm::new(Yamaha,2).unwrap();
        assert_eq!(y.decode(&[0xf7,1]).unwrap(),[238,-238,352,-200]);
        assert_eq!(y.decode(&[255,8]).unwrap(),[-159,-711,-240,-630]);
        let mut a = Adpcm::new(Oki,2).unwrap();
        assert_eq!(a.decode(&[0x18,0x87]).unwrap(),[6,-2,4,28]);
    }

    #[test]
    fn wave_coefficients() {
        let mut pairs = MS_COEFFICIENTS.to_vec();
        pairs.push((-256,512));
        let mut codec = Adpcm::new(Microsoft,2).unwrap().with_coefficients(&pairs).unwrap();
        for (i,&(a,b)) in pairs.iter().enumerate() {
            let data = [i as u8,0,16,0,17,0,48,0,0,0,112,0,0,0,0x1f];
            let p = codec.decode(&data).unwrap();
            let pred = (i32::from(a)*48+i32::from(b)*112)/256;
            assert_eq!(p,[112,0,48,0,pred as i16+16,-17]);
            codec.predictors(Some([i as u8,0])).unwrap();
            let packed = codec.encode(&p).unwrap();
            assert_eq!(&packed[..2],&[i as u8,0]);
        }
        assert!(codec.predictors(Some([8,0])).is_err());
        assert_eq!(codec.encode(&[1,2,3,4]).unwrap().len(),14);
        assert!(codec.decode(&[255;14]).is_err());
    }

    #[test]
    fn filtered_channels() {
        let mut block = [0;128];
        block[..16].fill(0x2c);
        block[16] = 0xf7;
        let mut xa = Adpcm::new(Xa,2).unwrap();
        assert_eq!(&xa.decode(&block).unwrap()[..12],&[7,-1,13,-2,18,-3,22,-4,25,-5,27,-6]);
        let mut eight = Adpcm::new(Xa,2).unwrap().with_bits(8).unwrap();
        block[..16].fill(2);
        block[16..20].copy_from_slice(&[1,255,2,254]);
        let pcm = eight.decode(&block).unwrap();
        assert_eq!([pcm[0],pcm[1],pcm[56],pcm[57]],[64,-64,128,-128]);
    }
}
