use super::{crc, deflate, rows, size, Image, SIGNATURE};
use crate::{PErr, R};

pub(super) fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc(&out[start..]).to_be_bytes());
}

fn sequence(data: &mut Vec<u8>, seq: &mut u32) {
    data.extend_from_slice(&seq.to_be_bytes());
    *seq += 1;
}

fn compress(pixels: &[u8], w: usize, h: usize, bpp: usize) -> Vec<u8> {
    deflate::compress(&rows::encode(w, h, bpp, pixels))
}

/// A PNG picture of 8 bits. `pixels` are its rows without gaps, with 3 values for each pixel,
/// or 4 if it is transparent in parts.
pub fn encode_pixels(width: usize, height: usize, channels: usize, pixels: &[u8]) -> Vec<u8> {
    still(width, height, channels, 8, pixels)
}

/// The same with 16 bits, whose high byte comes first.
pub fn encode_wide(width: usize, height: usize, channels: usize, pixels: &[u8]) -> Vec<u8> {
    still(width, height, channels, 16, pixels)
}

fn still(width: usize, height: usize, channels: usize, bits: u8, pixels: &[u8]) -> Vec<u8> {
    let bytes = channels * bits as usize / 8;
    assert!(matches!(channels, 3 | 4) && width > 0 && pixels.len() == width * height * bytes);
    let mut out = SIGNATURE.to_vec();
    let size = [width, height].map(|side| (side as u32).to_be_bytes()).concat();
    chunk(&mut out, b"IHDR", &[&size[..], &[bits, if channels == 4 { 6 } else { 2 }, 0, 0, 0]].concat());
    chunk(&mut out, b"IDAT", &compress(pixels, width, height, bytes));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Write a lossless PNG or APNG. Each frame replaces its rectangle,
/// including the RGB values of fully transparent pixels.
pub fn encode(image: &Image) -> R<Vec<u8>> {
    let invalid = |msg: &str| PErr::new("invalid_argument", "invalid_request", msg);
    let (w, h, depth) = (image.width, image.height, image.depth);
    let n = image.frames.len();
    if w == 0 || h == 0 || !matches!(depth, 8|16) || n == 0
        || image.plays.is_none() && (n != 1 || image.poster.is_some() || image.frames[0].delay != [0,0])
        || image.plays.is_some_and(|v| v > 0x7fff_ffff)
    {
        return Err(invalid("PNG invalid image dimensions, depth or animation parameters"));
    }
    let len = size(w,h,depth,n + usize::from(image.poster.is_some()))?;
    if image.frames.iter().any(|f| f.pixels.len() != len)
        || image.poster.as_ref().is_some_and(|p| p.len() != len)
    {
        return Err(invalid("PNG frame does not contain exactly one RGBA canvas"));
    }
    let bpp = depth as usize / 2;
    let mut out = SIGNATURE.to_vec();
    let mut dims = (w as u32).to_be_bytes().to_vec();
    dims.extend_from_slice(&(h as u32).to_be_bytes());
    let mut header = dims.clone();
    header.extend_from_slice(&[depth,6,0,0,0]);
    chunk(&mut out, b"IHDR", &header);
    if let Some(plays) = image.plays {
        let mut info = (n as u32).to_be_bytes().to_vec();
        info.extend_from_slice(&plays.to_be_bytes());
        chunk(&mut out, b"acTL", &info);
        if let Some(p) = &image.poster { chunk(&mut out, b"IDAT", &compress(p,w,h,bpp)); }
    }
    let mut seq = 0;
    for (i, frame) in image.frames.iter().enumerate() {
        if image.plays.is_some() {
            let mut control = Vec::with_capacity(26);
            sequence(&mut control, &mut seq);
            control.extend_from_slice(&dims);
            control.extend_from_slice(&[0; 8]);
            for t in frame.delay { control.extend_from_slice(&t.to_be_bytes()); }
            control.extend_from_slice(&[0,0]);
            chunk(&mut out, b"fcTL", &control);
        }
        let data = compress(&frame.pixels,w,h,bpp);
        if i == 0 && image.poster.is_none() {
            chunk(&mut out, b"IDAT", &data);
        } else {
            let mut part = Vec::with_capacity(data.len()+4);
            sequence(&mut part, &mut seq);
            part.extend_from_slice(&data);
            chunk(&mut out, b"fdAT", &part);
        }
    }
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}
