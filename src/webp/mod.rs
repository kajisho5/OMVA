//! RFC 9649 WebP. Frames are complete canvases in straight RGBA byte order.
mod encode;
mod entropy;
mod transform;

use crate::{corrupt, unsupported, PErr, R};

#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<Frame>,
    pub background: [u8; 4],
    /// None for stills, zero for infinite looping.
    pub loops: Option<u16>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub rgba: Vec<u8>,
    pub duration_ms: u32,
}

fn bad(reason: &str) -> PErr { corrupt("invalid_bitstream", reason) }
fn limit(reason: &str) -> PErr { unsupported("unsupported_format", reason) }

fn area(w: usize, h: usize, frames: usize) -> R<usize> {
    if w == 0 || h == 0 || frames == 0 {
        return Err(bad("WebP empty image or frame list"));
    }
    if frames > 65536 || w > ((1 << 26) / h) / frames {
        return Err(limit("WebP exceeds 64 Mi pixels or 65536 frames"));
    }
    Ok(w * h)
}

fn u24(b: &[u8]) -> usize {
    usize::from(b[0]) | usize::from(b[1]) << 8 | usize::from(b[2]) << 16
}

fn chunk<'a>(input: &mut &'a [u8]) -> R<(&'a [u8], &'a [u8])> {
    let b = *input;
    if b.len() < 8 { return Err(bad("WebP truncated chunk header")); }
    let n = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    if n > b.len() - 8 { return Err(bad("WebP truncated chunk payload")); }
    *input = &b[8+n..];
    if n & 1 != 0 {
        *input = input.strip_prefix(&[0]).ok_or_else(|| bad("WebP missing zero padding"))?;
    }
    Ok((&b[..4], &b[8..8+n]))
}

fn alpha(b: &[u8], w: usize, h: usize) -> R<Vec<u8>> {
    let (&flags, raw) = b.split_first().ok_or_else(|| bad("WebP empty ALPH"))?;
    let mut a: Vec<u8> = match flags & 3 {
        0 if raw.len() == w*h => raw.to_vec(),
        0 => return Err(bad("WebP wrong ALPH length")),
        1 => transform::decode(raw, w, h)?.into_iter().map(|p| (p >> 8) as u8).collect(),
        _ => return Err(limit("WebP unknown ALPH compression")),
    };
    let filter = (flags >> 2) & 3;
    if filter != 0 {
        for i in 1..a.len() {
            let predictor = if i < w { a[i-1] }
            else if i % w == 0 || filter == 2 { a[i-w] }
            else if filter == 1 { a[i-1] }
            else {
                (i16::from(a[i-1]) + i16::from(a[i-w]) - i16::from(a[i-w-1])).clamp(0,255) as u8
            };
            a[i] = a[i].wrapping_add(predictor);
        }
    }
    Ok(a)
}

fn pixels(tag: &[u8], b: &[u8], mask: Option<&[u8]>, expected: Option<(usize,usize)>) -> R<(usize, usize, Vec<u8>)> {
    let lossless = tag == b"VP8L";
    let (w,h) = if lossless {
        if b.len() < 5 || b[0] != 47 || b[4] >> 5 != 0 {
            return Err(bad("WebP invalid VP8L signature or version"));
        }
        if mask.is_some() { return Err(limit("WebP separate ALPH with VP8L")); }
        (1 + (u24(&b[1..]) & 16383), 1 + ((u24(&b[2..]) >> 6) & 16383))
    } else {
        if b.len() < 10 || b[0] & 17 != 16 || b[3..6] != [157,1,42] {
            return Err(bad("WebP expected a visible VP8 key frame"));
        }
        if (b[7] | b[9]) >> 6 != 0 { return Err(limit("WebP scaled VP8 key frame")); }
        (u24(&b[6..]) & 16383, usize::from(u16::from_le_bytes([b[8],b[9]])))
    };
    if expected.is_some_and(|s| s != (w,h)) { return Err(bad("WebP frame dimensions disagree")); }
    let n = area(w,h,1)?;
    let mut rgba = Vec::new();
    if lossless {
        let colors = transform::decode(&b[5..], w,h)?;
        rgba.reserve(n*4);
        for p in colors { rgba.extend_from_slice(&p.rotate_left(8).to_be_bytes()); }
    } else {
        let frame = crate::vp8::Decoder::new().decode(b)?.ok_or_else(|| bad("WebP invisible VP8"))?;
        let a = mask.map(|m| alpha(m,w,h)).transpose()?;
        rgba.reserve(n*4);
        let [y,u,v] = frame.planes;
        let byte = |x: i32| ((x + 128) >> 8).clamp(0,255) as u8;
        for (i, &luma) in y.iter().enumerate() {
            let c = i / w / 2 * w.div_ceil(2) + i % w / 2;
            let (cb,cr) = (i32::from(u[c])-128, i32::from(v[c])-128);
            let l = (i32::from(luma)-16)*298;
            rgba.extend_from_slice(&[byte(l+409*cr),byte(l-100*cb-208*cr),byte(l+516*cb),
                a.as_ref().map_or(255, |a| a[i])]);
        }
    }
    Ok((w,h,rgba))
}

// RFC 9649 section 2.7.1.1. Use linear light, with the sRGB transfer
// function from CSS Color 4. Thresholds are halfway between byte codes.
fn over(dst: &mut [u8], src: &[u8]) {
    if src[3] == 255 { dst.copy_from_slice(src); return; }
    if src[3] == 0 {
        if dst[3] == 0 { dst.fill(0); }
        return;
    }
    if dst[3] == 0 { dst.copy_from_slice(src); return; }
    static LINEAR: std::sync::OnceLock<[f64;512]> = std::sync::OnceLock::new();
    let table = LINEAR.get_or_init(|| std::array::from_fn(|i| {
        let x = i as f64 / 510.0;
        if x <= 0.04045 { x/12.92 }
        else { crate::math::exp2(2.4*crate::math::log10((x+0.055)/1.055)/std::f64::consts::LOG10_2) }
    }));
    let a = u32::from(src[3])*255;
    let b = u32::from(dst[3])*(255-u32::from(src[3]));
    for k in 0..3 {
        let x = (table[2*src[k] as usize]*a as f64 + table[2*dst[k] as usize]*b as f64)/(a+b) as f64;
        dst[k] = (table.partition_point(|&v| v <= x)/2).min(255) as u8;
    }
    dst[3] = ((a+b+127)/255) as u8;
}

impl Image {
    fn render(&mut self, b: &[u8], canvas: &mut Vec<u8>) -> R<()> {
        if b.len() < 16 { return Err(bad("WebP short ANMF")); }
        let (x,y) = (2*u24(b),2*u24(&b[3..]));
        let (w,h) = (1+u24(&b[6..]),1+u24(&b[9..]));
        if x+w > self.width || y+h > self.height { return Err(bad("WebP ANMF outside canvas")); }
        let n = area(self.width,self.height,self.frames.len()+1)?;
        let mut data = &b[16..];
        let mut mask = None;
        let mut frame = None;
        while !data.is_empty() {
            let (tag,p) = chunk(&mut data)?;
            match tag {
                b"ALPH" if mask.is_none() && frame.is_none() => mask = Some(p),
                b"VP8 " | b"VP8L" if frame.is_none() => frame = Some((tag,p)),
                b"ALPH" | b"VP8 " | b"VP8L" => return Err(bad("WebP duplicate or late ANMF data")),
                _ => (),
            }
        }
        let (tag,p) = frame.ok_or_else(|| bad("WebP ANMF missing frame"))?;
        let (_,_,rgba) = pixels(tag,p,mask,Some((w,h)))?;
        // A full replacement needs neither the background nor a row copy.
        if (w,h) == (self.width,self.height) && b[15] & 2 != 0 {
            *canvas = rgba;
        } else {
            if canvas.is_empty() { *canvas = self.background.repeat(n); }
            for (j,row) in rgba.chunks_exact(w*4).enumerate() {
                let start = 4*((y+j)*self.width+x);
                let dst = &mut canvas[start..start+4*w];
                if b[15] & 2 != 0 { dst.copy_from_slice(row); }
                else {
                    for (d,s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) { over(d,s); }
                }
            }
        }
        self.frames.push(Frame { rgba: canvas.clone(), duration_ms: u24(&b[12..]) as u32 });
        if b[15] & 1 != 0 {
            for j in y..y+h {
                let start = (j*self.width+x)*4;
                for p in canvas[start..start+w*4].chunks_exact_mut(4) { p.copy_from_slice(&self.background); }
            }
        }
        Ok(())
    }
}

pub fn decode(data: &[u8]) -> R<Image> {
    let mut file = data;
    let (riff,p) = chunk(&mut file)?;
    if riff != b"RIFF" || !file.is_empty() { return Err(bad("WebP invalid RIFF size or tag")); }
    let mut input = p.strip_prefix(b"WEBP").ok_or_else(|| bad("WebP missing WEBP signature"))?;
    let mut img = Image { width:0, height:0, background:[0;4], loops:None, frames:Vec::new() };
    let mut dims = None;
    let mut animated = false;
    let mut needs_profile = false;
    let mut mask = None;
    let mut canvas = Vec::new();
    let mut first = true;
    while !input.is_empty() {
        let (tag,b) = chunk(&mut input)?;
        match tag {
            b"VP8X" if first && b.len() >= 10 => {
                needs_profile = b[0] & 0x20 != 0;
                animated = b[0] & 2 != 0;
                img.width = 1+u24(&b[4..]);
                img.height = 1+u24(&b[7..]);
                area(img.width,img.height,1)?;
                dims = Some((img.width,img.height));
            }
            b"ICCP" => return Err(limit("WebP embedded ICC color conversion")),
            b"ANIM" | b"ANMF" if !animated => (),
            // RFC 9649 §2.7 requires ICCP before reconstruction chunks.
            // A present profile already returns unsupported above.
            b"ANIM" | b"ALPH" | b"VP8 " | b"VP8L" if needs_profile =>
                return Err(bad("WebP missing declared ICC profile before image data")),
            b"ANIM" if img.loops.is_none() && b.len() == 6 => {
                img.background = [b[2],b[1],b[0],b[3]];
                img.loops = Some(u16::from_le_bytes([b[4],b[5]]));
            }
            b"ANMF" if img.loops.is_some() => img.render(b,&mut canvas)?,
            b"ALPH" if !animated && dims.is_some() && img.frames.is_empty() && mask.is_none() => mask = Some(b),
            b"VP8 " | b"VP8L" if !animated && img.frames.is_empty() => {
                let (w,h,rgba) = pixels(tag,b,mask,dims)?;
                img.width = w;
                img.height = h;
                img.frames.push(Frame { rgba, duration_ms:0 });
            }
            b"VP8X" | b"ANIM" | b"ANMF" | b"VP8 " | b"VP8L" | b"ALPH" =>
                return Err(bad("WebP misplaced, duplicate or malformed image chunk")),
            _ => (),
        }
        first = false;
    }
    if img.frames.is_empty() { return Err(bad("WebP missing image data")); }
    Ok(img)
}

fn put24(out: &mut Vec<u8>, v: usize) { out.extend_from_slice(&(v as u32).to_le_bytes()[..3]); }

fn append(out: &mut Vec<u8>, tag: &[u8;4], data: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 { out.push(0); }
}

/// Lossless VP8L, including RGB values underneath fully transparent pixels.
pub fn encode(img: &Image) -> R<Vec<u8>> {
    let (w,h) = (img.width,img.height);
    let n = area(w,h,img.frames.len())?;
    if w > 16384 || h > 16384 { return Err(limit("WebP VP8L maximum side is 16384")); }
    if img.loops.is_none() && img.frames.len() != 1 { return Err(bad("WebP still requires one frame")); }
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    if let Some(loops) = img.loops {
        let alpha = img.frames.iter().any(|f| f.rgba.chunks_exact(4).any(|p| p[3]!=255));
        let mut x = vec![2 | (alpha as u8)<<4,0,0,0];
        put24(&mut x,w-1);
        put24(&mut x,h-1);
        append(&mut out,b"VP8X",&x);
        let [r,g,b,a] = img.background;
        let [l,h] = loops.to_le_bytes();
        append(&mut out,b"ANIM",&[b,g,r,a,l,h]);
    }
    for f in &img.frames {
        if f.rgba.len() != 4*n || f.duration_ms > 0xffffff || img.loops.is_none() && f.duration_ms != 0 {
            return Err(bad("WebP wrong RGBA length or frame duration"));
        }
        let payload = encode::lossless(w,h,&f.rgba)?;
        if img.loops.is_some() {
            let mut m = vec![0;6];
            put24(&mut m,w-1);
            put24(&mut m,h-1);
            put24(&mut m,f.duration_ms as usize);
            m.push(2);
            append(&mut m,b"VP8L",&payload);
            append(&mut out,b"ANMF",&m);
        } else {
            append(&mut out,b"VP8L",&payload);
        }
    }
    let size = (out.len()-8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Image {
        Image { width:3, height:1, background:[30,40,50,255], loops:Some(258),
            frames:vec![Frame { rgba:vec![1,2,3,0,4,5,6,255,7,8,9,128], duration_ms:0x123456 }] }
    }

    #[test]
    fn animation_header_and_hidden_rgb() {
        let img = sample();
        let bytes = encode(&img).unwrap();
        assert_eq!(decode(&bytes).unwrap(),img);
        for i in 0..bytes.len() { assert!(decode(&bytes[..i]).is_err()); }
    }

    #[test]
    fn missing_declared_profile_is_not_srgb() {
        let mut data = encode(&sample()).unwrap();
        data[20] |= 0x20;
        assert_eq!(decode(&data).unwrap_err().code,"invalid_bitstream");
        // An actual profile remains unsupported.
        let mut profile = Vec::new();
        append(&mut profile,b"ICCP",&[1,2]);
        data.splice(30..30,profile);
        let size = (data.len()-8) as u32;
        data[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(decode(&data).unwrap_err().code,"unsupported_format");
    }

    #[test]
    fn filter_edges_and_gradient() {
        for (filter,want) in [(0,[200,80,10,90]),(1,[200,24,210,44]),(2,[200,24,210,114]),
                              (3,[200,24,210,124])] {
            assert_eq!(alpha(&[filter<<2,200,80,10,90],2,2).unwrap(),want);
        }
        assert!(alpha(&[0,2],2,1).is_err());
    }

    #[test]
    fn compositing_and_rectangle_disposal() {
        let mut dark = [0,0,0,255];
        over(&mut dark,&[10,10,10,128]);
        assert_eq!(dark,[5,5,5,255]);
        let mut faint = [0,0,0,2];
        over(&mut faint,&[0,0,0,127]);
        assert_eq!(faint[3],128);
        let mut img = sample();
        let mut canvas = [0,0,0,255].repeat(3);
        let mut b = vec![0;16];
        b[0] = 1;
        b[15] = 1;
        append(&mut b,b"VP8L",&encode::lossless(1,1,&[255,255,255,128]).unwrap());
        img.render(&b,&mut canvas).unwrap();
        assert_eq!(&img.frames[1].rgba[8..], &[188,188,188,255]);
        assert_eq!(&canvas[8..],&img.background);
        assert_eq!(&canvas[..8],&[0,0,0,255,0,0,0,255]);
        b[0] = 2;
        assert!(img.render(&b,&mut canvas).is_err());
    }

    #[test]
    fn padding_and_bounds() {
        let mut input = &b"JUNK\x01\0\0\0ab"[..];
        assert!(chunk(&mut input).is_err());
        let mut img = sample();
        img.width = usize::MAX;
        assert!(encode(&img).is_err());
        let mut b = encode(&sample()).unwrap();
        b[24] = 0;
        assert!(decode(&b).is_err());
    }
}
