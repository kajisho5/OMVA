//! CD-ROM XA at the coded sample rate. No drive-specific interpolation.
use super::{R,bad,signed};

#[derive(Default,Clone,Copy)]
pub(super) struct History(i32,i32);
impl History {
    fn predict(self,filter:usize) -> i32 {
        let (a,b) = [(0,0),(60,0),(115,-52),(98,-55)][filter];
        (a*self.0+b*self.1+32)>>6
    }
    fn put(&mut self,v:i32) -> i16 {
        self.1 = self.0;
        self.0 = v.clamp(-32768,32767);
        self.0 as i16
    }
}

pub(super) fn decode(history:&mut [History;2],n:usize,bits:u8,b:&[u8],out:&mut [i16]) -> R<()> {
    if b[..4]!=b[4..8] || b[8..12]!=b[12..16] { return Err(bad("XA group header copies disagree")); }
    let units = 32/bits as usize;
    if b[4..4+units].iter().any(|&h| h>=64) { return Err(bad("reserved XA filter bits")); }
    for k in 0..units {
        let h = b[4+k];
        let filter = (h>>4) as usize;
        let shift = match h&15 { 13..=15=>9,s=>s };
        let state = &mut history[k%n];
        for j in 0..28 {
            let word = &b[16+4*j..];
            let v = if bits==4 { signed(word[k/2]>>(4*(k%2)))<<12 } else { i32::from(word[k] as i8)<<8 };
            let p = state.predict(filter);
            out[(k/n*28+j)*n+k%n] = state.put(p+(v>>shift));
        }
    }
    Ok(())
}

pub(super) fn encode(history:&mut [History;2],n:usize,bits:u8,choice:Option<[u8;2]>,pcm:&[i16],out:&mut [u8]) {
    let units = 32/bits as usize;
    let range = 1<<(bits-1);
    for k in 0..units {
        let ch = k%n;
        let mut best = u64::MAX;
        let mut next = history[ch];
        let mut codes = [0;28];
        for filter in 0..4 {
            if choice.is_some_and(|c| c[ch] as usize!=filter) { continue; }
            for shift in (0..=16-bits).rev() {
                let step = 1<<(16-bits-shift);
                let mut state = history[ch];
                let mut trial = [0;28];
                let mut error = 0;
                for (j,code) in trial.iter_mut().enumerate() {
                    let target = pcm[(k/n*28+j)*n+ch];
                    let p = state.predict(filter);
                    let v = (i32::from(target)-p+step/2).div_euclid(step).clamp(-range,range-1);
                    *code = v as u8;
                    let y = state.put(p+v*step);
                    error+=u64::from(y.abs_diff(target)).pow(2);
                    if error>=best { break; }
                }
                if error<best {
                    best = error;
                    out[4+k] = (filter as u8)<<4|shift;
                    next = state;
                    codes = trial;
                }
                if best==0 { break; }
            }
            if best==0 { break; }
        }
        history[ch] = next;
        for (j,code) in codes.into_iter().enumerate() {
            if bits==4 { out[16+j*4+k/2] |= (code&15)<<(4*(k%2)); }
            else { out[16+j*4+k] = code; }
        }
    }
    out.copy_within(4..8,0);
    if bits==8 { out.copy_within(4..8,8); }
    out.copy_within(8..12,12);
}
