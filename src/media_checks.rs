//! Full-range video diagnostics. All coordinates are in the luma grid.
use crate::{corrupt, math, unsupported, R};

#[derive(Clone, Copy)]
pub enum Layout { Rgb, Yuv444, Yuv422, Yuv420 }

#[derive(Clone, Copy)]
pub struct Frame<'a> {
    w: usize, h: usize, peak: u32, layout: Layout, data: [&'a [u16];3],
}

impl<'a> Frame<'a> {
    pub fn new(w: usize,h: usize,bits: u8,layout: Layout,data: [&'a [u16];3]) -> R<Self> {
        if !(8..=16).contains(&bits) {
            return Err(unsupported("unsupported_format","checks require 8 to 16 bits"));
        }
        let peak = (1u32<<bits)-1;
        let (sx,sy) = match layout {
            Layout::Yuv420 => (2,2), Layout::Yuv422 => (2,1), _ => (1,1),
        };
        for (i,p) in data.iter().enumerate() {
            let n = if i==0 { w.checked_mul(h) } else { w.div_ceil(sx).checked_mul(h.div_ceil(sy)) };
            if p.is_empty() || n!=Some(p.len()) || p.iter().any(|&x| x as u32>peak) {
                return Err(corrupt("invalid_bitstream",&format!("invalid grid or depth in check plane {i}")));
            }
        }
        Ok(Self { w,h,peak,layout,data })
    }

    fn y(self,i: usize) -> f64 {
        let [r,g,b] = self.data;
        let v = match self.layout {
            Layout::Rgb => 0.2126*r[i] as f64+0.7152*g[i] as f64+0.0722*b[i] as f64,
            _ => r[i] as f64,
        };
        v/self.peak as f64
    }

    /// Exclusive right and bottom bounds. None means all pixels are black.
    pub fn active(self, black: f64) -> R<Option<[usize;4]>> {
        threshold(black)?;
        let (mut x,mut y,mut right,mut bottom) = (self.w,self.h,0,0);
        for i in 0..self.data[0].len() {
            if self.y(i)>black {
                x = x.min(i%self.w); y = y.min(i/self.w);
                right = right.max(i%self.w+1); bottom = bottom.max(i/self.w+1);
            }
        }
        Ok((right>0).then_some([x,y,right,bottom]))
    }

    /// Excess mean absolute jump on block boundaries, relative to interior edges.
    pub fn blocking(self, block: usize) -> R<f64> {
        if block<2 || block>=self.w.max(self.h) {
            return Err(unsupported("unsupported_format","no measurable block grid"));
        }
        let mut total = [0.;2];
        let mut n = [0.;2];
        for i in 0..self.data[0].len() {
            for (pos,stride) in [(i%self.w,1),(i/self.w,self.w)] {
                if pos>0 {
                    let k = usize::from(pos%block==0);
                    total[k] += (self.y(i)-self.y(i-stride)).abs();
                    n[k] += 1.;
                }
            }
        }
        Ok((total[1]/n[1]-total[0]/n[0]).max(0.))
    }

    /// Low Laplacian variance can indicate blur, or a featureless scene.
    pub fn focus(self) -> R<f64> {
        if self.w<3 || self.h<3 {
            return Err(unsupported("unsupported_format","focus needs a 3 by 3 window"));
        }
        let (mut n,mut avg,mut m2) = (0.,0.,0.);
        for y in 1..self.h-1 {
            for x in 1..self.w-1 {
                let i = y*self.w+x;
                let v = self.y(i-1)+self.y(i+1)+self.y(i-self.w)+self.y(i+self.w)-4.*self.y(i);
                n += 1.;
                let d = v-avg;
                avg += d/n;
                m2 += d*(v-avg);
            }
        }
        Ok(m2/n)
    }

    pub fn cut(self, other: Self, limit: f64) -> R<bool> {
        threshold(limit)?;
        if self.w!=other.w || self.h!=other.h {
            return Err(corrupt("invalid_bitstream","scene grids differ"));
        }
        let n = self.data[0].len();
        let sum: f64 = (0..n).map(|i| (self.y(i)-other.y(i)).abs()).sum();
        Ok(sum/n as f64>limit)
    }

    fn histogram(self) -> [f64;64] {
        let mut hist = [0.;64];
        for i in 0..self.data[0].len() { hist[((self.y(i)*64.) as usize).min(63)] += 1.; }
        for p in &mut hist { *p /= self.data[0].len() as f64; }
        hist
    }
}

fn threshold(x: f64) -> R<()> {
    if !(0.0..=1.0).contains(&x) {
        return Err(corrupt("invalid_bitstream","check threshold outside 0 to 1"));
    }
    Ok(())
}

/// Pick the earliest histogram nearest the mean in squared Euclidean distance.
pub fn representative(frames: &[Frame<'_>]) -> R<usize> {
    if frames.is_empty() { return Err(corrupt("invalid_bitstream","empty scene")); }
    let mut mean = [0.;64];
    for frame in frames {
        for (m,h) in mean.iter_mut().zip(frame.histogram()) { *m += h/frames.len() as f64; }
    }
    let mut best = (0,f64::INFINITY);
    for (i,frame) in frames.iter().enumerate() {
        let d = frame.histogram().iter().zip(mean).map(|(v,m)| (v-m)*(v-m)).sum();
        if d<best.1 { best = (i,d); }
    }
    Ok(best.0)
}

/// WCAG general flash screen on one second of uniform-field relative luminance.
/// No spatial or saturated-red analysis. A low count cannot establish safety.
pub fn general_flashes(one_second: &[f64]) -> R<usize> {
    let Some(&first) = one_second.first() else {
        return Err(corrupt("invalid_bitstream","missing flash luminance"));
    };
    threshold(first)?;
    let (mut low,mut high,mut direction,mut changes) = (first,first,0,0);
    for &v in &one_second[1..] {
        threshold(v)?;
        low = low.min(v);
        high = high.max(v);
        if direction!=1 && low<0.8 && v>=low+0.1 {
            direction = 1;
            high = v;
            changes += 1;
        } else if direction != -1 && v<0.8 && high>=v+0.1 {
            direction = -1;
            low = v;
            changes += 1;
        }
    }
    Ok(changes/2)
}

pub struct Levels {
    pub peak_dbfs: f64,
    pub rms_dbfs: f64,
    pub crest_db: Option<f64>,
    pub replay_gain_db: Option<f64>,
}

/// BS.1770 track gain relative to the caller's target, before peak limiting.
/// Crest factor measures peak to RMS, distinct from proprietary DR scores.
pub fn levels(samples: &[i16], channels: usize, rate: u32, target_lufs: f64) -> R<Levels> {
    if !(1..=2).contains(&channels) || !matches!(rate,44100|48000) ||
        !(-100.0..=0.).contains(&target_lufs) {
        return Err(unsupported("unsupported_format","track gain requires mono/stereo 44.1/48 kHz and -100 to 0 LUFS"));
    }
    if samples.is_empty() || !samples.len().is_multiple_of(channels) {
        return Err(corrupt("invalid_bitstream","incomplete PCM for levels"));
    }
    let mut meter = crate::measure::loudness::Meter::new(channels,rate,16);
    let mut peak = 0.;
    let mut sum = 0.;
    let mut buffer = [0i32;1024];
    for part in samples.chunks(1024) {
        for (s,&v) in buffer.iter_mut().zip(part) {
            *s = i32::from(v);
            let x = v as f64/32768.;
            if x.abs()>peak { peak = x.abs(); }
            sum += x*x;
        }
        meter.push(&buffer[..part.len()]);
    }
    let peak_dbfs = 20.*math::log10(peak);
    let rms_dbfs = 10.*math::log10(sum/samples.len() as f64);
    Ok(Levels { peak_dbfs,rms_dbfs,crest_db:(peak>0.).then(|| peak_dbfs-rms_dbfs),
        replay_gain_db:meter.finish().integrated_lufs.map(|x| target_lufs-x) })
}
