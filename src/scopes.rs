//! RGB8 rasters, 256 by 256 pixels, top row first.
use crate::{math, corrupt, unsupported, R};

pub type Image = Vec<[u8;3]>;
#[derive(Clone, Copy)]
pub enum Layout { Rgb, Yuv444, Yuv422, Yuv420 }
#[derive(Clone, Copy)]
pub enum Video { Waveform, Vectorscope, Histogram, Chromaticity }

fn unit(x: f64) -> usize { (x.clamp(0.,1.)*255.).round() as usize }

fn plot(out: &mut Image, x: usize, y: usize) {
    let pixel = &mut out[(255-y)*256+x];
    for (v,step) in pixel.iter_mut().zip([20,80,45]) { *v = v.saturating_add(step); }
}

fn linear(x: f64) -> f64 {
    let v = x.clamp(0.,1.);
    if v <= 0.04045 { v/12.92 }
    else { math::exp2(2.4*math::log10((v+0.055)/1.055)/std::f64::consts::LOG10_2) }
}

/// Full-range sRGB or BT.709 matrix Y'CbCr with sRGB transfer.
/// Subsampled chroma covers the corresponding 2x1 or 2x2 cell.
pub fn video(kind: Video, layout: Layout, w: usize, h: usize, bits: u8,
             data: [&[u16];3]) -> R<Image> {
    if !(8..=16).contains(&bits) {
        return Err(unsupported("unsupported_format","scope requires 8 to 16 bits"));
    }
    let (sx,sy) = match layout {
        Layout::Yuv420 => (2,2), Layout::Yuv422 => (2,1), _ => (1,1),
    };
    let cw = w.div_ceil(sx);
    let peak = (1u32<<bits)-1;
    for (i,p) in data.iter().enumerate() {
        let n = if i==0 { w.checked_mul(h) } else { cw.checked_mul(h.div_ceil(sy)) };
        if p.is_empty() || n != Some(p.len()) || p.iter().any(|&v| v as u32>peak) {
            return Err(corrupt("invalid_bitstream",&format!("scope plane {i} has invalid length or code value")));
        }
    }
    let mut out = vec![[0;3];65536];
    let mut bins = [0usize;256];
    let scale = peak as f64;
    for (i,&sample) in data[0].iter().enumerate() {
        let x = i%w;
        let c = (i/w/sy)*cw+x/sx;
        let a = sample as f64/scale;
        let b = data[1][c] as f64/scale;
        let d = data[2][c] as f64/scale;
        // BT.709 Table 3. Work in exact code units until raster rounding.
        // A tiny negative error in B'-Y' would move neutral grey left.
        let rgb = matches!(layout,Layout::Rgb);
        let (red,green,blue) = (i64::from(sample),i64::from(data[1][c]),i64::from(data[2][c]));
        let max = i64::from(peak);
        let luma = if rgb { 2126*red+7152*green+722*blue } else { 10000*red };
        let level = |n:i64,den:i64| ((255*n+den/2)/den).clamp(0,255) as usize;
        match kind {
            Video::Waveform => plot(&mut out,unit(x as f64/(w-1).max(1) as f64),level(luma,10000*max)),
            Video::Vectorscope => {
                let axis = |code,weight| {
                    if rgb { level(10000*code-luma+weight*max,2*weight*max) }
                    else { level(2*code-1,2*max) }
                };
                plot(&mut out,axis(if rgb {blue} else {green},9278),axis(if rgb {red} else {blue},7874));
            }
            Video::Histogram => bins[level(luma,10000*max)] += 1,
            Video::Chromaticity => {
                let (r,g,blue) = if rgb { (a,b,d) } else {
                    let zero = (scale+1.)/(2.*scale);
                    let (u,v) = (b-zero,d-zero);
                    (a+1.5748*v,a-0.1873*u-0.4681*v,a+1.8556*u)
                };
                let (r,g,b) = (linear(r),linear(g),linear(blue));
                let xx = 0.4124*r+0.3576*g+0.1805*b;
                let yy = 0.2126*r+0.7152*g+0.0722*b;
                let zz = 0.0193*r+0.1192*g+0.9505*b;
                let sum = xx+yy+zz;
                if sum>0. { plot(&mut out,unit(xx/sum),unit(yy/sum)); }
            }
        }
    }
    if matches!(kind,Video::Histogram) {
        let max = bins.iter().copied().max().unwrap_or(1);
        for (x,count) in bins.into_iter().enumerate() {
            for y in 0..(count as u128*256).div_ceil(max as u128) as usize {
                plot(&mut out,x,y);
            }
        }
    }
    Ok(out)
}

pub enum Audio { Waveform, Spectrogram, Phase, Peak }

/// Interleaved signed PCM16. Waveform and spectrogram use channel zero.
/// Phase plots L against R. Peak bars are linear relative to full scale.
pub fn audio(kind: Audio, channels: usize, rate: u32, samples: &[i16]) -> R<Image> {
    if !(1..=8).contains(&channels) || !(8000..=192000).contains(&rate) {
        return Err(unsupported("unsupported_format","scope needs 1–8 channels at 8–192 kHz"));
    }
    if samples.is_empty() || !samples.len().is_multiple_of(channels) {
        return Err(corrupt("invalid_bitstream","audio scope needs complete PCM frames"));
    }
    let n = samples.len()/channels;
    let mut out = vec![[0;3];65536];
    let code = |s: i16| ((s as i32+32768)>>8) as usize;
    match kind {
        Audio::Waveform => {
            for (i,p) in samples.chunks_exact(channels).enumerate() {
                plot(&mut out,unit(i as f64/(n-1).max(1) as f64),code(p[0]));
            }
        }
        Audio::Phase => {
            if channels!=2 { return Err(unsupported("unsupported_format","phase scope needs stereo")); }
            for p in samples.chunks_exact(2) { plot(&mut out,code(p[0]),code(p[1])); }
        }
        Audio::Peak => {
            for c in 0..channels {
                let peak = samples[c..].iter().step_by(channels).map(|s| s.unsigned_abs()).max().unwrap_or(0);
                for x in c*256/channels..(c+1)*256/channels-1 {
                    for y in 0..(peak as usize).div_ceil(128) { plot(&mut out,x,y); }
                }
            }
        }
        Audio::Spectrogram => {
            if n<512 { return Err(unsupported("unsupported_format","spectrogram needs 512 samples per channel")); }
            // Rectangular windows. Row k above the bottom represents k*rate/512 Hz.
            let table: Vec<_> = (0..512).map(|i| math::turn(i as f64/256.)).collect();
            let mut previous = None;
            for x in 0..256 {
                let start = (x as u128*(n-512) as u128/255) as usize;
                if previous==Some(start) {
                    for row in out.chunks_exact_mut(256) { row[x] = row[x-1]; }
                    continue;
                }
                previous = Some(start);
                for k in 0..256 {
                    let (mut re,mut im) = (0.,0.);
                    for j in 0..512 {
                        let s = samples[(start+j)*channels] as f64/32768.;
                        let (a,b) = table[(k*j)%512];
                        re += s*a; im -= s*b;
                    }
                    let divisor = if k==0 { 512. } else { 256. };
                    let power = (re*re+im*im)/(divisor*divisor);
                    let v = unit(1.+math::log10(power.max(1e-8))/8.) as u8;
                    out[(255-k)*256+x] = [v,v,v];
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_rgb_has_one_chroma_location() {
        let ramp:Vec<_> = (0..=255).collect();
        let image = video(Video::Vectorscope,Layout::Rgb,256,1,8,[&ramp;3]).unwrap();
        assert_eq!(image[127*256+128],[255;3]);
        assert_eq!(image.iter().filter(|&&v| v!=[0;3]).count(),1);
        let red = video(Video::Vectorscope,Layout::Rgb,1,1,8,[&[255],&[0],&[0]]).unwrap();
        assert_eq!(red[98],[20,80,45]);
        let green = video(Video::Vectorscope,Layout::Rgb,1,1,8,[&[0],&[96],&[0]]).unwrap();
        assert_eq!(green[171*256+90],[20,80,45]);
        let white = video(Video::Histogram,Layout::Rgb,1,1,8,[&[255];3]).unwrap();
        assert_eq!(white[255],[20,80,45]);
        assert!(video(Video::Histogram,Layout::Rgb,1,1,8,[&[256];3]).is_err());
    }

    #[test]
    fn audio_boundaries() {
        let phase = audio(Audio::Phase,2,48000,&[i16::MIN,i16::MAX]).unwrap();
        assert_eq!(phase[0],[20,80,45]);
        let peak = audio(Audio::Peak,8,8000,&[0,0,0,0,0,0,0,i16::MIN]).unwrap();
        assert_eq!(peak[224],[20,80,45]);
        assert_eq!(peak[223],[0;3]);
        assert!(audio(Audio::Spectrogram,1,48000,&[0;511]).is_err());
        let silence = audio(Audio::Spectrogram,1,48000,&[0;512]).unwrap();
        assert!(silence.iter().all(|p| p==&[0;3]));
        let mut step = [0;513];
        step[0] = i16::MIN;
        let img = audio(Audio::Spectrogram,1,48000,&step).unwrap();
        for row in img.chunks_exact(256) {
            assert_ne!(row[0],[0;3]);
            assert!(row[..255].iter().all(|p| p==&row[0]));
            assert_eq!(row[255],[0;3]);
        }
    }
}
