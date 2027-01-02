use super::{bad, crc, rows::Format, size, Frame, Image, SIGNATURE};
use crate::{unsupported, R};

/// What is shown before the next picture is drawn. Empty before the first one.
pub(super) type Canvas = Vec<u8>;

pub(super) fn word(d: &[u8]) -> u32 {
    u32::from_be_bytes([d[0], d[1], d[2], d[3]])
}

pub(super) fn chunk<'a>(data: &mut &'a [u8]) -> R<(&'a [u8], &'a [u8])> {
    if data.len() < 12 { return Err(bad("truncated chunk or missing IEND")); }
    let n = word(data) as usize;
    if n > 0x7fff_ffff || n > data.len() - 12 { return Err(bad("invalid chunk length")); }
    let kind = &data[4..8];
    if !kind.iter().all(u8::is_ascii_alphabetic) || kind[2].is_ascii_lowercase() {
        return Err(bad("invalid chunk type"));
    }
    if crc(&data[4..8+n]) != word(&data[8+n..]) {
        return Err(bad(&format!("CRC mismatch in {}", String::from_utf8_lossy(kind))));
    }
    let part = &data[8..8+n];
    *data = &data[12+n..];
    Ok((kind, part))
}

pub(super) struct Control {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    pub(super) delay: [u16; 2],
    dispose: u8,
    blend: u8,
}

impl Control {
    /// Whether nothing that was there before can be seen during or after this picture.
    pub(super) fn replaces_all(&self, image: &Image) -> bool {
        (self.w, self.h) == (image.width, image.height) && self.blend == 0 && self.dispose != 2
    }

    pub(super) fn parse(d: &[u8], image: &Image, default: bool) -> R<Self> {
        let w = word(&d[4..]) as usize;
        let h = word(&d[8..]) as usize;
        let x = word(&d[12..]) as usize;
        let y = word(&d[16..]) as usize;
        if w == 0 || h == 0 || w > image.width || h > image.height
            || x > image.width - w || y > image.height - h
            || default && (w != image.width || h != image.height)
        {
            return Err(bad("fcTL rectangle outside canvas or mismatched default image"));
        }
        if d[24] > 2 || d[25] > 1 { return Err(bad("invalid fcTL disposal or blend")); }
        Ok(Self { x, y, w, h, delay: [u16::from_be_bytes([d[20],d[21]]),
            u16::from_be_bytes([d[22],d[23]])], dispose: d[24], blend: d[25] })
    }
}

// PNG Third Edition 11.3.6.2. The two opacities weight unassociated
// colours. Keep the denominator unrounded until the final divisions.
fn over(dst: &mut [u8], src: &[u8]) {
    let step = src.len()/4;
    let max = if step == 1 { 255 } else { 65535 };
    let channel = |p: &[u8], i: usize| -> u64 {
        if step == 1 { u64::from(p[i]) }
        else { u64::from(u16::from_be_bytes([p[2*i],p[2*i+1]])) }
    };
    let a = channel(src, 3);
    let b = channel(dst, 3);
    if a == max || b == 0 { dst.copy_from_slice(src); return; }
    if a == 0 { return; }
    let fg = a * max;
    let bg = b * (max-a);
    let sum = fg+bg;
    for i in 0..4 {
        let val = if i == 3 { (sum + max/2) / max } else {
            (channel(src,i)*fg + channel(dst,i)*bg + sum/2) / sum
        };
        if step == 1 { dst[i] = val as u8; }
        else { dst[2*i..2*i+2].copy_from_slice(&(val as u16).to_be_bytes()); }
    }
}

pub(super) fn render(image: &mut Image, canvas: &mut Canvas, control: Option<Control>,
          format: &Format<'_>, compressed: &[u8]) -> R<()> {
    if compressed.is_empty() { return Err(bad("missing IDAT or fdAT data")); }
    let Some(c) = control else {
        let pixels = format.decode(image.width, image.height, compressed)?;
        if image.plays.is_none() {
            image.frames.push(Frame { pixels, delay: [0,0] });
        } else {
            image.poster = Some(pixels);
        }
        return Ok(());
    };
    let rect = format.decode(c.w, c.h, compressed)?;
    let bpp = if image.depth == 16 { 8 } else { 4 };
    if canvas.is_empty() { canvas.resize(image.width * image.height * bpp, 0); }
    let mut pixels = canvas.clone();
    for (row, src) in rect.chunks_exact(c.w*bpp).enumerate() {
        let start = ((c.y+row)*image.width + c.x)*bpp;
        let dst = &mut pixels[start..start+src.len()];
        if c.blend == 0 {
            dst.copy_from_slice(src);
        } else {
            for (d,s) in dst.chunks_exact_mut(bpp).zip(src.chunks_exact(bpp)) {
                over(d,s);
            }
        }
        match c.dispose {
            0 => canvas[start..start+src.len()].copy_from_slice(dst),
            1 => canvas[start..start+src.len()].fill(0),
            _ => {} // The canvas still contains the previous rectangle.
        }
    }
    image.frames.push(Frame { pixels, delay: c.delay });
    Ok(())
}

pub(super) fn sequence(d: &[u8], next: &mut u32) -> R<()> {
    if d.len() < 4 || word(d) != *next || *next > 0x7fff_ffff {
        return Err(bad("APNG sequence number missing or out of order"));
    }
    *next += 1;
    Ok(())
}

/// Read the chunk IHDR.
pub(super) fn start<'a>(data: &mut &'a [u8]) -> R<(Image, Format<'a>)> {
    let (kind, header) = chunk(data)?;
    if kind != b"IHDR" || header.len() != 13 { return Err(bad("missing or malformed IHDR")); }
    let width = word(header) as usize;
    let height = word(&header[4..]) as usize;
    let (depth, color) = (header[8],header[9]);
    if !(1..=0x7fff_ffff).contains(&width) || !(1..=0x7fff_ffff).contains(&height)
        || !matches!((color,depth), (0,1|2|4|8|16) | (2|4|6,8|16) | (3,1|2|4|8))
        || header[10] != 0 || header[11] != 0 || header[12] > 1
    {
        return Err(bad("invalid IHDR size, colour type, depth or coding method"));
    }
    size(width, height, depth, 1)?;
    let format = Format { depth, color, adam: header[12] == 1, palette: &[], trns: &[] };
    Ok((Image { width, height, depth: depth.max(8), plays: None, poster: None, frames: Vec::new() }, format))
}

/// Read the chunk PLTE. `seen` says whether samples were before it.
pub(super) fn palette<'a>(format: &mut Format<'a>, d: &'a [u8], seen: bool) -> R<()> {
    if seen || !format.palette.is_empty() || !format.trns.is_empty() || matches!(format.color,0|4)
        || d.is_empty() || !d.len().is_multiple_of(3) || d.len() > 768
        || format.color == 3 && d.len()/3 > 1 << format.depth
    {
        return Err(bad("invalid PLTE length, colour type or order"));
    }
    format.palette = d;
    Ok(())
}

/// The same for the chunk tRNS.
pub(super) fn transparency<'a>(format: &mut Format<'a>, d: &'a [u8], seen: bool) -> R<()> {
    if seen || !format.trns.is_empty() || !match format.color {
        0 => d.len() == 2,
        2 => d.len() == 6,
        3 => !d.is_empty() && d.len() <= format.palette.len()/3,
        _ => false,
    } { return Err(bad("invalid tRNS length, colour type or order")); }
    format.trns = d;
    Ok(())
}

/// Read a complete PNG datastream, including any separate static image.
pub fn decode(input: &[u8]) -> R<Image> {
    let mut data = input.strip_prefix(SIGNATURE).ok_or_else(|| bad("invalid signature"))?;
    let (mut image, mut format) = start(&mut data)?;
    let (width, height, depth, color) = (image.width, image.height, format.depth, format.color);
    let mut canvas = Vec::new();
    let mut count = 0;
    let mut seq = 0;
    let mut control = None;
    let mut compressed = Vec::new();
    let (mut seen, mut ended, mut secondary) = (false, false, false);
    loop {
        let (kind, d) = chunk(&mut data)?;
        if seen && kind != b"IDAT" { ended = true; }
        match kind {
            b"IHDR" => return Err(bad("multiple IHDR chunks")),
            b"PLTE" => palette(&mut format, d, seen)?,
            b"tRNS" => transparency(&mut format, d, seen)?,
            b"acTL" => {
                if seen || image.plays.is_some() || d.len() != 8 || word(d) == 0
                    || word(d) > 0x7fff_ffff || word(&d[4..]) > 0x7fff_ffff
                { return Err(bad("invalid acTL or animation order")); }
                count = word(d) as usize;
                image.plays = Some(word(&d[4..]));
                size(width, height, depth, count)?;
            }
            b"fcTL" => {
                if image.plays.is_none() || d.len() != 26 || !seen && control.is_some() {
                    return Err(bad("invalid or misplaced fcTL"));
                }
                sequence(d, &mut seq)?;
                if seen {
                    if control.is_none() { size(width, height, depth, count+1)?; }
                    render(&mut image, &mut canvas, control.take(), &format, &compressed)?;
                    compressed.clear();
                    secondary = true;
                }
                if image.frames.len() >= count { return Err(bad("too many fcTL chunks")); }
                control = Some(Control::parse(d, &image, !seen)?);
            }
            b"IDAT" => {
                if ended || color == 3 && format.palette.is_empty() {
                    return Err(bad("nonconsecutive IDAT or missing PLTE"));
                }
                seen = true;
                compressed.extend_from_slice(d);
            }
            b"fdAT" => {
                if !secondary { return Err(bad("fdAT without a new frame control")); }
                sequence(d, &mut seq)?;
                compressed.extend_from_slice(&d[4..]);
            }
            b"IEND" => {
                if !seen || !d.is_empty() || !data.is_empty() { return Err(bad("misplaced or invalid IEND")); }
                render(&mut image, &mut canvas, control, &format, &compressed)?;
                if image.frames.len() != count.max(1) { return Err(bad("acTL frame count mismatch")); }
                return Ok(image);
            }
            _ if kind[0].is_ascii_lowercase() => {} // Ancillary metadata does not change the samples.
            _ => return Err(unsupported("unsupported_element",
                &format!("PNG critical chunk {}", String::from_utf8_lossy(kind)))),
        }
    }
}
