//! Deterministic full-range test patterns and signed PCM synthesis.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }

#[derive(Clone,Copy)]
pub enum Layout { Rgb,Yuv444,Yuv422,Yuv420 }

#[derive(Clone,Copy)]
pub enum Pattern {
    Gradient { vertical:bool },
    Mandelbrot { iterations:u16 },
    Zone { cycles:f64 },
    /// Consecutive packed R:G:B values, blue changing fastest.
    Colors { first:u64 },
    Bars75,
    Bars100,
    Noise { seed:u32 },
}

fn escape(x:f64,y:f64,limit:u16) -> f64 {
    let (mut a,mut b) = (0.,0.);
    for n in 1..=limit {
        (a,b) = (a*a-b*b+x,2.*a*b+y);
        if a*a+b*b>4. { return n as f64/limit as f64; }
    }
    0.
}

/// Enumerate RGB codes in tiles for depths too large for one full chart.
pub fn image(layout:Layout,w:usize,h:usize,bits:u8,pattern:Pattern) -> R<[Vec<u16>;3]> {
    let n = w.checked_mul(h).ok_or_else(|| bad("test image dimensions overflow"))?;
    if !(8..=16).contains(&bits) || n>1<<24 {
        return Err(unsupported("unsupported_format","test image needs 8–16 bits and at most 2^24 pixels"));
    }
    if n==0 { return Err(bad("empty test image")); }
    let mut state = 0;
    match pattern {
        Pattern::Colors{first} if first>(1u64<<(3*bits))-n as u64 => return Err(bad("color tile exceeds RGB code space")),
        Pattern::Mandelbrot{iterations} if !(1..=4096).contains(&iterations) => return Err(bad("iteration count outside 1 to 4096")),
        Pattern::Zone{cycles} if !(0.0..=1e6).contains(&cycles) => return Err(bad("invalid zone plate frequency")),
        Pattern::Noise{seed} => state = seed,
        _ => {}
    }
    let (sx,sy) = match layout {
        Layout::Yuv420 => (2,2),Layout::Yuv422 => (2,1),_ => (1,1),
    };
    let (cw,ch) = (w.div_ceil(sx),h.div_ceil(sy));
    let mut out = [vec![0;n],vec![0;cw*ch],vec![0;cw*ch]];
    let mask = (1u64<<bits)-1;
    let max = mask as f64;
    let mid = (max+1.)/2.;
    let quant = |v:f64| v.round().clamp(0.,max) as u16;
    let mut random = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state>>(32-bits)) as f64
    };
    for j in 0..ch {
        for i in 0..cw {
            let (mut cb,mut cr,mut count) = (0.,0.,0.);
            for y in j*sy..((j+1)*sy).min(h) {
                for x in i*sx..((i+1)*sx).min(w) {
                    let k = y*w+x;
                    let u = x as f64/(w-1).max(1) as f64;
                    let v = y as f64/(h-1).max(1) as f64;
                    let [r,g,b] = match pattern {
                        Pattern::Gradient{vertical} => {
                            let (pos,len) = if vertical { (y,h) } else { (x,w) };
                            let span = (len-1).max(1) as u64;
                            let code = (mask*pos as u64+span/2)/span;
                            [code as f64;3]
                        }
                        Pattern::Mandelbrot{iterations} => [max*escape(3.*u-2.,2.*v-1.,iterations);3],
                        Pattern::Zone{cycles} => {
                            let dx = (2.*x as f64+1.-w as f64)/w.min(h) as f64;
                            let dy = (2.*y as f64+1.-h as f64)/w.min(h) as f64;
                            [0.5*max*(1.+math::cos_pi(2.*cycles*(dx*dx+dy*dy)));3]
                        }
                        Pattern::Colors{first} => {
                            let code = first+k as u64;
                            [2*bits,bits,0].map(|shift| ((code>>shift)&mask) as f64)
                        }
                        Pattern::Bars75|Pattern::Bars100 => {
                            let high = if matches!(pattern,Pattern::Bars75) { 0.75*max } else { max };
                            let color = [7,6,3,2,5,4,1,0][8*x/w];
                            [4,2,1].map(|bit| if color&bit!=0 { high } else { 0. })
                        }
                        Pattern::Noise{..} => [random(),random(),random()],
                    };
                    if matches!(layout,Layout::Rgb) {
                        out[0][k] = quant(r);
                        out[1][k] = quant(g);
                        out[2][k] = quant(b);
                    } else {
                        // Equal channels have exactly zero chroma. Reapplying
                        // floating weights can move a half-code below the tie.
                        let l = if r==g && g==b { r } else { 0.2126*r+0.7152*g+0.0722*b };
                        out[0][k] = quant(l);
                        cb += mid+(b-l)/1.8556;
                        cr += mid+(r-l)/1.5748;
                        count += 1.;
                    }
                }
            }
            if count>0. {
                out[1][j*cw+i] = quant(cb/count);
                out[2][j*cw+i] = quant(cr/count);
            }
        }
    }
    Ok(out)
}

/// Evaluate amplitude as a function of seconds and zero-based channel.
pub fn sound(rate:u32,channels:usize,frames:usize,mut f:impl FnMut(f64,usize)->f64) -> R<Vec<i16>> {
    let n = frames.checked_mul(channels).ok_or_else(|| bad("PCM length overflow"))?;
    if !(8000..=192000).contains(&rate) || !(1..=8).contains(&channels) || n>1<<24 {
        return Err(unsupported("unsupported_format","use 8–192 kHz, 1 to 8 channels, at most 2^24 samples"));
    }
    if frames==0 { return Err(bad("empty PCM request")); }
    let mut pcm = Vec::with_capacity(n);
    for i in 0..frames {
        for ch in 0..channels {
            let v = f(i as f64/rate as f64,ch);
            if !(-1.0..=1.).contains(&v) { return Err(bad("sound expression outside unit amplitude")); }
            pcm.push((v*32768.).round().min(32767.) as i16);
        }
    }
    Ok(pcm)
}

/// Even-length circularly symmetric FIR with integer delay N/2. The real frequency
/// samples span DC through Nyquist inclusive and are reflected before IDFT.
pub fn fir(gains:&[f64]) -> R<Vec<f64>> {
    if !(2..=2049).contains(&gains.len()) || gains.iter().any(|x| x.abs()>1e6 || !x.is_finite()) {
        return Err(bad("FIR needs 2 to 2049 finite gains of magnitude at most 1e6"));
    }
    let half = gains.len()-1;
    let n = 2*half;
    let mut taps = Vec::with_capacity(n);
    for i in 0..=half {
        let t = i as f64-half as f64;
        let mut sum = gains[0]+if (i+half).is_multiple_of(2) { gains[half] } else { -gains[half] };
        for (k,&g) in gains.iter().enumerate().take(half).skip(1) {
            sum += 2.*g*math::cos_pi(k as f64*t/half as f64);
        }
        taps.push(sum/n as f64);
    }
    // Cosine is even about the integer delay. DC and Nyquist occur once.
    for i in (1..half).rev() { taps.push(taps[i]); }
    Ok(taps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_gradient_codes_on_every_grid() {
        for bits in 8..=16 {
            let max = (1u64<<bits)-1;
            for (layout,n) in [(Layout::Rgb,15),(Layout::Yuv444,15),(Layout::Yuv422,9),(Layout::Yuv420,6)] {
                for vertical in [true,false] {
                    let planes = image(layout,5,3,bits,Pattern::Gradient{vertical}).unwrap();
                    for (i,&code) in planes[0].iter().enumerate() {
                        let quarter = if vertical { i/5*2 } else { i%5 };
                        assert_eq!(u64::from(code),(max*quarter as u64+2)/4);
                    }
                    for p in &planes[1..] {
                        assert_eq!(p.len(),n);
                        if matches!(layout,Layout::Rgb) { assert_eq!(p,&planes[0]); }
                        else { assert!(p.iter().all(|&v| v==1<<(bits-1))); }
                    }
                }
            }
        }
        assert_eq!(image(Layout::Rgb,1,1,8,Pattern::Gradient{vertical:true}).unwrap()[0],[0]);
    }

    #[test]
    fn circular_symmetry_and_endpoints() {
        let taps = fir(&[1.,-2.,3.,4.,-1.]).unwrap();
        assert_eq!(taps.len(),8);
        assert_eq!(taps[4],1.25);
        assert_eq!(taps[0],0.25);
        for k in 1..4 { assert_eq!(taps[4-k],taps[4+k]); }
        assert_eq!(sound(48000,8,1,|_,ch| if ch==0 {-1.} else {1.}).unwrap(),[i16::MIN,32767,32767,32767,32767,32767,32767,32767]);
    }
}
