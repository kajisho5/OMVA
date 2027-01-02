//! RFC 9649 WebP. Frames are complete canvases in straight RGBA byte order.
mod encode;
mod entropy;
mod transform;

use crate::{corrupt, unsupported, PErr, R};
use std::ops::Range;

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
    if b.len() < 8 { return Err(corrupt("truncated","the WebP file ends within the header of a chunk")); }
    let n = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    if n > b.len() - 8 { return Err(corrupt("truncated","the WebP file ends within a chunk")); }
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

/// A picture as it is coded.
pub enum Coded {
    /// The planes Y, Cb and Cr of VP8 in 4:2:0, and how opaque it is, if the file says so.
    Lossy([Vec<u8>; 3], Option<Vec<u8>>),
    /// RGBA.
    Lossless(Vec<u8>),
}

fn coded(tag: &[u8], b: &[u8], mask: Option<&[u8]>, expected: Option<(usize,usize)>) -> R<(usize, usize, Coded)> {
    let lossless = tag == b"VP8L";
    let (w,h) = dimensions(tag,b)?;
    if lossless && mask.is_some() { return Err(limit("WebP separate ALPH with VP8L")); }
    if expected.is_some_and(|s| s != (w,h)) { return Err(bad("WebP frame dimensions disagree")); }
    let n = area(w,h,1)?;
    if lossless {
        let colors = transform::decode(&b[5..], w,h)?;
        let mut rgba = Vec::with_capacity(n*4);
        for p in colors { rgba.extend_from_slice(&p.rotate_left(8).to_be_bytes()); }
        return Ok((w,h,Coded::Lossless(rgba)));
    }
    let frame = crate::vp8::Decoder::new().decode(b)?.ok_or_else(|| bad("WebP invisible VP8"))?;
    Ok((w,h,Coded::Lossy(frame.planes,mask.map(|m| alpha(m,w,h)).transpose()?)))
}

/// The size that the data of a picture states.
fn dimensions(tag: &[u8], b: &[u8]) -> R<(usize,usize)> {
    if tag == b"VP8L" {
        if b.len() < 5 || b[0] != 47 || b[4] >> 5 != 0 {
            return Err(bad("WebP invalid VP8L signature or version"));
        }
        return Ok((1 + (u24(&b[1..]) & 16383), 1 + ((u24(&b[2..]) >> 6) & 16383)));
    }
    if b.len() < 10 || b[0] & 17 != 16 || b[3..6] != [157,1,42] {
        return Err(bad("WebP expected a visible VP8 key frame"));
    }
    if (b[7] | b[9]) >> 6 != 0 { return Err(limit("WebP scaled VP8 key frame")); }
    Ok((u24(&b[6..]) & 16383, usize::from(u16::from_le_bytes([b[8],b[9]]))))
}

fn pixels(tag: &[u8], b: &[u8], mask: Option<&[u8]>, expected: Option<(usize,usize)>) -> R<(usize, usize, Vec<u8>)> {
    let (w,h,coded) = coded(tag,b,mask,expected)?;
    let (planes,a) = match coded {
        Coded::Lossless(rgba) => return Ok((w,h,rgba)),
        Coded::Lossy(planes,a) => (planes,a),
    };
    let mut rgba = Vec::with_capacity(4*w*h);
    let [y,u,v] = planes;
    let byte = |x: i32| ((x + 128) >> 8).clamp(0,255) as u8;
    for (i, &luma) in y.iter().enumerate() {
        let c = i / w / 2 * w.div_ceil(2) + i % w / 2;
        let (cb,cr) = (i32::from(u[c])-128, i32::from(v[c])-128);
        let l = (i32::from(luma)-16)*298;
        rgba.extend_from_slice(&[byte(l+409*cr),byte(l-100*cb-208*cr),byte(l+516*cb),
            a.as_ref().map_or(255, |a| a[i])]);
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

/// Where the pictures of a file lie, and what else it says.
pub struct Layout {
    pub width: usize,
    pub height: usize,
    pub background: [u8; 4],
    /// `None` for a still picture.
    pub loops: Option<u16>,
    /// The contents of the ANMF chunks, or the chunks of the still picture.
    pub parts: Vec<Part>,
    pub exif: Option<Range<usize>>,
    pub has_profile: bool,
    pub has_xmp: bool,
    /// Behind the last chunk.
    pub end: usize,
}

pub struct Part {
    pub data: Range<usize>,
    pub duration_ms: u32,
    /// Whether nothing of the pictures before it remains visible.
    pub is_whole: bool,
}

/// Reads the structure of a file without decoding its pictures. Bytes behind the file are
/// no error.
pub fn layout(data: &[u8]) -> R<Layout> {
    let mut rest = data;
    let (riff,p) = chunk(&mut rest)?;
    if riff != b"RIFF" { return Err(bad("WebP invalid RIFF tag")); }
    let mut input = p.strip_prefix(b"WEBP").ok_or_else(|| bad("WebP missing WEBP signature"))?;
    let end = data.len()-rest.len();
    let mut file = Layout { width:0, height:0, background:[0;4], loops:None, parts:Vec::new(),
        exif:None, has_profile:false, has_xmp:false, end };
    let mut dims = None;
    let mut animated = false;
    let mut needs_profile = false;
    let mut mask = None;
    let mut first = true;
    // A slice of `data` as a range of it.
    let range = |b: &[u8]| { let start = b.as_ptr().addr()-data.as_ptr().addr(); start..start+b.len() };
    while !input.is_empty() {
        let (tag,b) = chunk(&mut input)?;
        match tag {
            b"VP8X" if first && b.len() >= 10 => {
                needs_profile = b[0] & 0x20 != 0;
                animated = b[0] & 2 != 0;
                file.width = 1+u24(&b[4..]);
                file.height = 1+u24(&b[7..]);
                area(file.width,file.height,1)?;
                dims = Some((file.width,file.height));
            }
            b"ICCP" => file.has_profile = true,
            b"EXIF" if file.exif.is_none() => file.exif = Some(range(b)),
            b"XMP " => file.has_xmp = true,
            b"ANIM" | b"ANMF" if !animated => (),
            // RFC 9649 §2.7 requires ICCP before reconstruction chunks.
            b"ANIM" | b"ALPH" | b"VP8 " | b"VP8L" if needs_profile && !file.has_profile =>
                return Err(bad("WebP missing declared ICC profile before image data")),
            b"ANIM" if file.loops.is_none() && b.len() == 6 => {
                file.background = [b[2],b[1],b[0],b[3]];
                file.loops = Some(u16::from_le_bytes([b[4],b[5]]));
            }
            b"ANMF" if file.loops.is_some() => {
                let f = Fragment::read(b,file.width,file.height)?;
                file.parts.push(Part { data:range(b), duration_ms:f.duration_ms, is_whole:f.is_whole(file.width,file.height) });
            }
            b"ALPH" if !animated && dims.is_some() && file.parts.is_empty() && mask.is_none() => mask = Some(range(b)),
            b"VP8 " | b"VP8L" if !animated && file.parts.is_empty() => {
                let size = dimensions(tag,b)?;
                if dims.is_some_and(|dims| dims != size) { return Err(bad("WebP frame dimensions disagree")); }
                (file.width,file.height) = size;
                // With the headers of the chunks, as a picture of an animation has them.
                let b = range(b);
                let start = mask.take().map_or(b.start,|mask: Range<usize>| mask.start)-8;
                file.parts.push(Part { data:start..b.end+b.len()%2, duration_ms:0, is_whole:true });
            }
            b"VP8X" | b"ANIM" | b"ANMF" | b"VP8 " | b"VP8L" | b"ALPH" =>
                return Err(bad("WebP misplaced, duplicate or malformed image chunk")),
            _ => (),
        }
        first = false;
    }
    if file.parts.is_empty() { return Err(bad("WebP missing image data")); }
    Ok(file)
}

/// The tag and the data of a picture, and its ALPH chunk.
type Chunks<'a> = (&'a [u8], &'a [u8], Option<&'a [u8]>);

fn picture(mut data: &[u8]) -> R<Chunks<'_>> {
    let mut mask = None;
    let mut frame = None;
    while !data.is_empty() {
        let (tag,p) = chunk(&mut data)?;
        match tag {
            b"ALPH" if mask.is_none() && frame.is_none() => mask = Some(p),
            b"VP8 " | b"VP8L" if frame.is_none() => frame = Some((tag,p)),
            b"ALPH" | b"VP8 " | b"VP8L" => return Err(bad("WebP duplicate or late image data")),
            _ => (),
        }
    }
    let (tag,p) = frame.ok_or_else(|| bad("WebP picture without data"))?;
    Ok((tag,p,mask))
}

/// The part of a still picture.
pub fn still(part: &[u8]) -> R<(usize, usize, Coded)> {
    let (tag,p,mask) = picture(part)?;
    coded(tag,p,mask,None)
}

/// The size of the picture in the part of a still one, and whether it is lossy.
pub fn still_size(part: &[u8]) -> R<(usize, usize, bool)> {
    let (tag,p,_) = picture(part)?;
    let (w,h) = dimensions(tag,p)?;
    Ok((w,h,tag == b"VP8 "))
}

/// The fields in front of a picture of an animation.
struct Fragment {
    x: usize, y: usize, w: usize, h: usize,
    duration_ms: u32,
    flags: u8,
}

impl Fragment {
    fn read(b: &[u8], width: usize, height: usize) -> R<Self> {
        if b.len() < 16 { return Err(bad("WebP short ANMF")); }
        let f = Fragment { x:2*u24(b), y:2*u24(&b[3..]), w:1+u24(&b[6..]), h:1+u24(&b[9..]),
            duration_ms:u24(&b[12..]) as u32, flags:b[15] };
        if f.x+f.w > width || f.y+f.h > height { return Err(bad("WebP ANMF outside canvas")); }
        Ok(f)
    }

    fn is_whole(&self, width: usize, height: usize) -> bool { (self.w,self.h) == (width,height) && self.flags & 2 != 0 }
}

/// Decodes the pictures of an animation one after the other.
pub struct Decoder {
    width: usize,
    height: usize,
    background: [u8; 4],
    shown: Vec<u8>,
    /// What is to be filled with the background before the next picture.
    disposed: Option<[usize; 4]>,
}

impl Decoder {
    pub fn new(width: usize, height: usize, background: [u8; 4]) -> R<Self> {
        area(width,height,1)?;
        Ok(Decoder { width, height, background, shown:Vec::new(), disposed:None })
    }

    pub fn size(&self) -> (usize,usize) { (self.width,self.height) }

    /// The canvas with the picture of an ANMF chunk, as RGBA.
    pub fn decode(&mut self, b: &[u8]) -> R<&[u8]> {
        let f = Fragment::read(b,self.width,self.height)?;
        let (tag,p,mask) = picture(&b[16..])?;
        let (_,_,rgba) = pixels(tag,p,mask,Some((f.w,f.h)))?;
        let canvas = &mut self.shown;
        // A full replacement needs neither the background nor a row copy.
        if f.is_whole(self.width,self.height) {
            *canvas = rgba;
        } else {
            if canvas.is_empty() { *canvas = self.background.repeat(self.width*self.height); }
            if let Some([x,y,w,h]) = self.disposed {
                for j in y..y+h {
                    let start = (j*self.width+x)*4;
                    for p in canvas[start..start+w*4].chunks_exact_mut(4) { p.copy_from_slice(&self.background); }
                }
            }
            for (j,row) in rgba.chunks_exact(f.w*4).enumerate() {
                let start = 4*((f.y+j)*self.width+f.x);
                let dst = &mut canvas[start..start+4*f.w];
                if f.flags & 2 != 0 { dst.copy_from_slice(row); }
                else {
                    for (d,s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) { over(d,s); }
                }
            }
        }
        self.disposed = (f.flags & 1 != 0).then_some([f.x,f.y,f.w,f.h]);
        Ok(canvas)
    }
}

pub fn decode(data: &[u8]) -> R<Image> {
    let file = layout(data)?;
    if file.end != data.len() { return Err(bad("WebP invalid RIFF size")); }
    if file.has_profile { return Err(limit("WebP embedded ICC color conversion")); }
    area(file.width,file.height,file.parts.len())?;
    let mut frames = Vec::new();
    if file.loops.is_some() {
        let mut decoder = Decoder::new(file.width,file.height,file.background)?;
        for part in &file.parts {
            frames.push(Frame { rgba:decoder.decode(&data[part.data.clone()])?.to_vec(), duration_ms:part.duration_ms });
        }
    } else {
        let (tag,p,mask) = picture(&data[file.parts[0].data.clone()])?;
        frames.push(Frame { rgba:pixels(tag,p,mask,None)?.2, duration_ms:0 });
    }
    Ok(Image { width:file.width, height:file.height, frames, background:file.background, loops:file.loops })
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
        let background = sample().background;
        let mut decoder = Decoder::new(3,1,background).unwrap();
        decoder.shown = [0,0,0,255].repeat(3);
        let mut b = vec![0;16];
        b[0] = 1;
        b[15] = 1;
        append(&mut b,b"VP8L",&encode::lossless(1,1,&[255,255,255,128]).unwrap());
        let seen = decoder.decode(&b).unwrap();
        assert_eq!(seen[8..], [188,188,188,255]);
        assert_eq!(seen[..8], [0,0,0,255,0,0,0,255]);
        // It is taken away before the next one.
        b[0] = 0;
        let seen = decoder.decode(&b).unwrap();
        assert_eq!((&seen[8..],&seen[4..8]),(&background[..],&[0,0,0,255][..]));
        b[0] = 2;
        assert!(decoder.decode(&b).is_err());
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
