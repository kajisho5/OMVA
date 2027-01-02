//! SILK symbol order and conditional contexts, RFC 6716 §§4.2.3–4.2.7.
use super::{range::Range, tables::*, R};
use crate::unsupported;

#[derive(Default)]
pub(super) struct Parameters {
    pub gains: [i32;4],
    pub first: usize,
    pub second: [i32;16],
    pub weight: i32,
    pub pitch: Option<i32>,
    pub lag: [usize;4],
    pub taps: [&'static [i32];4],
    pub scale: i32,
    pub excitation: Vec<i32>,
}

pub(super) struct Interval {
    pub weights: [i32;2],
    pub mid: Parameters,
    pub side: Option<Parameters>,
}

fn weights(r: &mut Range) -> [i32;2] {
    let n = r.symbol(WEIGHTS[0]);
    let mut part = |high| {
        let i: usize = high*3 + r.symbol(WEIGHTS[1]);
        let delta = ((STEREO[i+1]-STEREO[i])*6554) >> 16;
        STEREO[i]+delta*(2*r.symbol(WEIGHTS[2]) as i32+1)
    };
    let a = part(n/5);
    let b = part(n%5);
    [a-b,b]
}

pub(super) fn splits(size: usize) -> &'static [&'static [u8]] {
    match size {
        16 => SPLIT16,
        8 => SPLIT8,
        4 => SPLIT4,
        _ => SPLIT2,
    }
}

fn partition(r: &mut Range, group: &mut [i32], sum: usize) {
    if sum == 0 { return; }
    if group.len() == 1 {
        group[0] = sum as i32;
        return;
    }
    let left = r.symbol(splits(group.len())[sum-1]);
    let (a,b) = group.split_at_mut(group.len()/2);
    partition(r,a,left);
    partition(r,b,sum-left);
}

pub(super) fn noise(seed: u32) -> u32 {
    seed.wrapping_mul(196314165).wrapping_add(907633515)
}

pub(super) fn excite(raw: i32, offset: i32, seed: u32) -> i32 {
    let e = (raw << 8)-raw.signum()*20+offset;
    if seed >> 31 != 0 { -e } else { e }
}

fn excitation(r: &mut Range, ty: usize, samples: usize) -> Vec<i32> {
    let mut seed = r.symbol(SEED[0]) as u32;
    let rate = r.symbol(RATE[usize::from(ty >= 4)]);
    let mut blocks = [(0,0);20];
    let blocks = &mut blocks[..samples.div_ceil(16)];
    for (sum,bits) in blocks.iter_mut() {
        *sum = r.symbol(COUNT[rate]);
        while *sum == 17 {
            *bits += 1;
            *sum = r.symbol(COUNT[if *bits==10 { 10 } else { 9 }]);
        }
    }
    let mut values = vec![0;blocks.len()*16];
    for (&(sum,_),group) in blocks.iter().zip(values.chunks_exact_mut(16)) {
        partition(r,group,sum);
    }
    for (&(_,bits),group) in blocks.iter().zip(values.chunks_exact_mut(16)) {
        for x in group {
            for _ in 0..bits { *x = 2*(*x)+r.symbol(LSB[0]) as i32; }
        }
    }
    let offset = [25,60,25,60,8,25][ty];
    for (&(sum,_),group) in blocks.iter().zip(values.chunks_exact_mut(16)) {
        let pdf = SIGN[ty*7+sum.min(6)];
        for x in group {
            if *x != 0 && r.symbol(pdf)==0 { *x = -*x; }
            seed = noise(seed);
            let raw = *x;
            *x = excite(raw,offset,seed);
            seed = seed.wrapping_add_signed(raw);
        }
    }
    values.truncate(samples);
    values
}

pub(super) fn rate(band: usize) -> usize { [8,12,16][band] }

fn parameters(r: &mut Range, band: usize, count: usize, active: bool,
              previous: Option<&Parameters>, scale: bool) -> Parameters {
    let mut p = Parameters::default();
    let ty = r.symbol(TYPE[usize::from(active)]);
    for (s,g) in p.gains[..count].iter_mut().enumerate() {
        // Negative entries represent relative indices, including delta zero.
        *g = if s==0 && previous.is_none() {
            (8*r.symbol(GAIN[ty/2])+r.symbol(FINE[0])) as i32
        } else {
            -1-r.symbol(DELTA[0]) as i32
        };
    }
    let wide = band == 2;
    p.first = r.symbol(STAGE1[2*usize::from(wide)+usize::from(ty>=4)]);
    let index = if wide { INDEX16 } else { INDEX10 };
    for (x,&i) in p.second.iter_mut().zip(index[p.first]) {
        *x = r.symbol(if wide { LARGE[i-8] } else { SMALL[i] }) as i32-4;
        if x.abs()==4 { *x += x.signum()*r.symbol(EXTENSION[0]) as i32; }
    }
    p.weight = if count==4 { r.symbol(INTERPOLATE[0]) as i32 } else { 4 };
    if ty >= 4 {
        let prior = previous.and_then(|q| q.pitch);
        let d = if prior.is_some() { r.symbol(LAG[0]) } else { 0 };
        let khz = rate(band) as i32;
        let pitch = if d==0 {
            khz*2 + r.symbol(HIGH[0]) as i32*(khz/2) + r.symbol(LOW[band]) as i32
        } else {
            prior.unwrap_or_default()+d as i32-9
        };
        p.pitch = Some(pitch);
        let kind = 2*usize::from(band!=0)+usize::from(count==4);
        let contour = [SHORT_NB,LONG_NB,SHORT,LONG][kind][r.symbol(CONTOUR[kind])];
        let period = r.symbol(PERIOD[0]);
        for (s,&change) in contour.iter().enumerate() {
            p.lag[s] = (pitch+change).clamp(2*khz,18*khz) as usize;
            p.taps[s] = [TAP0,TAP1,TAP2][period][r.symbol(FILTER[period])];
        }
        p.scale = if scale { [15565,12288,8192][r.symbol(SCALE[0])] } else { 15565 };
    }
    p.excitation = excitation(r,ty,count*5*rate(band));
    p
}

pub(super) fn read(data: &[u8], band: usize, duration: usize, stereo: bool) -> R<(Vec<Interval>,u32)> {
    let (frames,r) = layer(data,band,duration,stereo)?;
    if r.tell()+17<=data.len()*8 {
        return Err(unsupported("unsupported_format","Opus: redundant CELT frame after SILK"));
    }
    Ok((frames,r.rng))
}

pub(super) fn layer(data:&[u8],band:usize,duration:usize,stereo:bool) -> R<(Vec<Interval>,Range<'_>)> {
    if data.len()<2 { return Err(unsupported("unsupported_format","Opus: missing frame requires concealment")); }
    let mut r = Range::new(data);
    let n = (duration/960).max(1);
    let count = if duration==480 { 2 } else { 4 };
    let channels = 1+usize::from(stereo);
    let mut vad = [[false;3];2];
    let mut fec = [0;2];
    for c in 0..channels {
        for bit in &mut vad[c][..n] { *bit = r.bit(1); }
        fec[c] = usize::from(r.bit(1));
    }
    for mask in &mut fec[..channels] {
        if *mask!=0 && n>1 { *mask = r.symbol(LBRR[n-2]); }
    }
    // Redundant speech precedes the primary frames and has its own contexts.
    let mut last = [None,None];
    for i in 0..n {
        for c in 0..channels {
            last[c] = if fec[c] & (1<<i) != 0 {
                if stereo && c==0 {
                    weights(&mut r);
                    if fec[1] & (1<<i) == 0 { r.symbol(MID[0]); }
                }
                Some(parameters(&mut r,band,count,true,last[c].as_ref(),last[c].is_none()))
            } else { None };
        }
    }
    let mut frames: Vec<Interval> = Vec::with_capacity(n);
    for i in 0..n {
        let weights = if stereo { weights(&mut r) } else { [0;2] };
        let side = stereo && (vad[1][i] || r.symbol(MID[0])==0);
        let prev = frames.last();
        let mid = parameters(&mut r,band,count,vad[0][i],prev.map(|q| &q.mid),i==0);
        let side = side.then(|| parameters(&mut r,band,count,vad[1][i],prev.and_then(|q| q.side.as_ref()),i==0));
        frames.push(Interval { weights,mid,side });
    }
    Ok((frames,r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn books() {
        for group in [LBRR,WEIGHTS,MID,TYPE,GAIN,FINE,DELTA,STAGE1,SMALL,LARGE,EXTENSION,
            INTERPOLATE,HIGH,LOW,LAG,CONTOUR,PERIOD,FILTER,SCALE,SEED,RATE,COUNT,
            SPLIT16,SPLIT8,SPLIT4,SPLIT2,LSB,SIGN] {
            for row in group { assert_eq!(row.iter().copied().map(u32::from).sum::<u32>(),256); }
        }
        for (wide,index) in [INDEX10,INDEX16].iter().enumerate() {
            assert_eq!(index.len(),32);
            for row in *index {
                assert_eq!(row.len(),10+6*wide);
                assert!(row.iter().all(|v| v/8==wide));
            }
        }
        assert_eq!(INDEX10[6],&[0,2,2,2,2,2,2,2,2,1]);
        for half in [16,8,4,2] {
            for (i,row) in splits(half).iter().enumerate() { assert_eq!(row.len(),i+2); }
        }
        assert_eq!(COUNT[10][17],0);
    }

    #[test]
    fn zero_extension() {
        let (frames,_) = read(&[0,0],1,480,false).unwrap();
        let p = &frames[0].mid;
        assert_eq!(p.gains[..2],[0,-1]);
        assert_eq!(p.excitation.len(),120);
        assert!(p.excitation.iter().all(|v| v.abs()==25));
        assert_eq!(p.excitation[0],25);
        assert_eq!(p.second[..10],[-4;10]);
        assert!(read(&[],0,960,false).is_err());
        assert!(read(&[0;100],0,960,false).is_err());
    }
}
