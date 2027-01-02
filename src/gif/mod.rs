//! GIF87a/89a logical screens, palettes, LZW image data and animation.
mod encode;
mod lzw;

use crate::{corrupt, unsupported, PErr, R};

#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Netscape extension value, with zero indicating infinite repetition.
    pub loops: Option<u16>,
    pub frames: Vec<Frame>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    /// Displayed canvas, row-major RGBA. Transparent pixels have zero RGB.
    pub rgba: Vec<u8>,
    pub delay_cs: u16,
}

fn bad(msg: &str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg: &str) -> PErr { unsupported("unsupported_format",msg) }

fn size(w: usize, h: usize, count: usize) -> R<usize> {
    if w == 0 || h == 0 || count == 0 { return Err(bad("GIF empty screen or animation")); }
    if w > 65535 || h > 65535 || count > 65536 || w > (1<<26)/h/count {
        return Err(limit("GIF exceeds 16-bit dimensions, 64 Mi pixels or 65536 frames"));
    }
    Ok(w*h)
}

pub fn encode(img: &Image) -> R<Vec<u8>> {
    let n = size(img.width,img.height,img.frames.len())?;
    for f in &img.frames {
        if f.rgba.len() != 4*n { return Err(bad("GIF wrong RGBA buffer length")); }
        if f.rgba.chunks_exact(4).any(|p| !matches!(p[3],0|255)) {
            return Err(limit("GIF requires binary alpha"));
        }
    }
    encode::write(img)
}

struct Reader<'a>(&'a [u8]);

fn word(b: &[u8]) -> usize { usize::from(u16::from_le_bytes([b[0],b[1]])) }

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> R<&'a [u8]> {
        let (data,rest) = self.0.split_at_checked(n).ok_or_else(|| corrupt("truncated","the GIF file ends before its trailer"))?;
        self.0 = rest;
        Ok(data)
    }

    fn byte(&mut self) -> R<u8> { Ok(self.take(1)?[0]) }

    fn blocks(&mut self, collect: bool) -> R<Vec<u8>> {
        let mut data = Vec::new();
        loop {
            let n = usize::from(self.byte()?);
            if n == 0 { return Ok(data); }
            let b = self.take(n)?;
            if collect { data.extend_from_slice(b); }
        }
    }

    fn palette(&mut self, packed: u8) -> R<Vec<[u8;4]>> {
        if packed & 128 == 0 { return Ok(Vec::new()); }
        Ok(self.take(6 << (packed & 7))?.chunks_exact(3).map(|c| [c[0],c[1],c[2],255]).collect())
    }

    fn control(&mut self) -> R<Control> {
        let b = self.take(6)?;
        if b[0] != 4 || b[5] != 0 { return Err(bad("GIF invalid graphic control size or terminator")); }
        let disposal = (b[1]>>2)&7;
        if disposal > 3 { return Err(limit("GIF reserved disposal method")); }
        if b[1]&2 != 0 { return Err(limit("GIF frame requires user input")); }
        Ok(Control { disposal, delay: word(&b[2..]) as u16, transparent:(b[1]&1 != 0).then_some(b[4]) })
    }

    /// How often the pictures are shown again, if the extension says so.
    fn application(&mut self) -> R<Option<u16>> {
        if self.byte()? != 11 { return Err(bad("GIF invalid application header length")); }
        match self.take(11)? {
            b"NETSCAPE2.0" | b"ANIMEXTS1.0" => {
                let b = self.take(5)?;
                if b[..2] != [3,1] || b[4] != 0 {
                    return Err(bad("GIF malformed loop extension"));
                }
                Ok(Some(word(&b[2..]) as u16))
            }
            _ => { self.blocks(false)?; Ok(None) }
        }
    }

    /// Reads to the next picture, whose introducer is the last byte read. `None` at the
    /// trailer.
    fn next(&mut self, loops: &mut Option<u16>, mut note: impl FnMut(&'static str)) -> R<Option<Control>> {
        let mut control = None;
        loop {
            match self.byte()? {
                0x3b if control.is_some() => return Err(bad("GIF unused control")),
                0x3b => return Ok(None),
                0x2c => return Ok(Some(control.unwrap_or_default())),
                0x21 => match self.byte()? {
                    0xf9 if control.is_none() => control = Some(self.control()?),
                    0xf9 => return Err(bad("GIF duplicate graphic control")),
                    0xff => match self.application()? {
                        Some(_) if loops.is_some() => return Err(bad("GIF duplicate loop extension")),
                        Some(times) => *loops = Some(times),
                        None => note("application data"),
                    },
                    0x01 => return Err(limit("GIF plain text rendering")),
                    0xfe => { self.blocks(false)?; note("comment"); }
                    _ => return Err(limit("GIF unknown extension label")),
                },
                _ => return Err(bad("GIF invalid block introducer")),
            }
        }
    }
}

/// The header of a file, without the table of colours behind it.
struct Head {
    width: usize,
    height: usize,
    packed: u8,
    background: u8,
    aspect: u8,
}

fn head(r: &mut Reader) -> R<Head> {
    if !matches!(r.take(6)?, b"GIF87a" | b"GIF89a") { return Err(bad("GIF wrong header or version")); }
    let b = r.take(7)?;
    let head = Head { width:word(b), height:word(&b[2..]), packed:b[4], background:b[5], aspect:b[6] };
    size(head.width,head.height,1)?;
    Ok(head)
}

/// Where the pictures of a file lie.
pub struct Layout {
    pub width: usize,
    pub height: usize,
    /// The shape of a pixel: this number and 15, divided by 64. 0 says nothing.
    pub aspect: u8,
    /// The length of the header, which a [`Decoder`] begins with.
    pub header: usize,
    pub loops: Option<u16>,
    pub parts: Vec<Part>,
    /// Behind the trailer.
    pub end: usize,
    /// What else the file contains.
    pub notes: Vec<&'static str>,
}

/// A picture with the blocks in front of it that belong to it.
pub struct Part {
    pub start: usize,
    pub end: usize,
    pub delay_cs: u16,
    /// Whether nothing of the pictures before it remains visible, now or later.
    pub is_whole: bool,
}

/// Reads the structure of a file without decoding its pictures.
pub fn layout(data: &[u8]) -> R<Layout> {
    let mut r = Reader(data);
    let head = head(&mut r)?;
    r.palette(head.packed)?;
    let at = |r: &Reader| data.len() - r.0.len();
    let mut layout = Layout { width:head.width, height:head.height, aspect:head.aspect, header:at(&r), loops:None,
        parts:Vec::new(), end:0, notes:Vec::new() };
    let mut notes = Vec::new();
    loop {
        let start = at(&r);
        let Some(control) = r.next(&mut layout.loops,|what| if !notes.contains(&what) { notes.push(what) })? else { break };
        let b = r.take(9)?;
        let is_whole = word(&b[4..]) == head.width && word(&b[6..]) == head.height && control.transparent.is_none() && control.disposal != 3;
        r.palette(b[8])?;
        r.byte()?;
        r.blocks(false)?;
        layout.parts.push(Part { start, end:at(&r), delay_cs:control.delay, is_whole });
    }
    if layout.parts.is_empty() { return Err(limit("GIF color table stream without pictures")); }
    layout.end = at(&r);
    layout.notes = notes;
    Ok(layout)
}

#[derive(Default)]
struct Control {
    delay: u16,
    disposal: u8,
    transparent: Option<u8>,
}

/// Decodes pictures one after the other.
pub struct Decoder {
    width: usize,
    height: usize,
    global: Vec<[u8;4]>,
    background: [u8;4],
    /// What the last picture showed.
    shown: Option<Vec<u8>>,
    /// What the next one is drawn over, if that is something else.
    canvas: Option<Vec<u8>>,
}

impl Decoder {
    /// `header` is the start of the file, up to the first picture.
    pub fn new(header: &[u8]) -> R<Self> {
        let mut r = Reader(header);
        let head = head(&mut r)?;
        let global = r.palette(head.packed)?;
        let background = if global.is_empty() { [0;4] }
            else { *global.get(head.background as usize).ok_or_else(|| bad("GIF background index outside color table"))? };
        Ok(Decoder { width:head.width, height:head.height, global, background, shown:None, canvas:None })
    }

    pub fn size(&self) -> (usize,usize) { (self.width,self.height) }

    /// The screen after the picture of `part`, as RGBA. Pixels without a colour are 0.
    pub fn decode(&mut self, part: &[u8]) -> R<&[u8]> {
        let mut r = Reader(part);
        let control = r.next(&mut None,|_| ())?.ok_or_else(|| bad("GIF part without a picture"))?;
        let display = self.render(&mut r,control)?;
        if !r.0.is_empty() { return Err(bad("GIF data behind the picture of a part")); }
        Ok(self.shown.insert(display))
    }

    fn render(&mut self, r: &mut Reader, control: Control) -> R<Vec<u8>> {
        let n = size(self.width,self.height,1)?;
        let b = r.take(9)?;
        let (left,top,w,h) = (word(b),word(&b[2..]),word(&b[4..]),word(&b[6..]));
        if w == 0 || h == 0 || left+w > self.width || top+h > self.height {
            return Err(bad("GIF empty image or rectangle outside logical screen"));
        }
        let local = r.palette(b[8])?;
        let colors = if local.is_empty() { &self.global } else { &local };
        if colors.is_empty() { return Err(limit("GIF requires external color table")); }
        let bits = r.byte()?;
        if !(2..=8).contains(&bits) { return Err(bad("GIF LZW minimum code size outside 2..8")); }
        let data = r.blocks(true)?;
        let indices = lzw::decode(&data,bits,w*h)?;
        // GIF89a §22 requires every raster index to be in the active
        // table, even when §23 suppresses painting the pixel. Validate
        // before allocating a potentially much larger logical screen.
        if colors.len() < 256 && indices.iter().any(|&i| usize::from(i) >= colors.len()) {
            return Err(bad("GIF pixel outside palette"));
        }
        // An image with transparency is displayed over a transparent
        // surface so callers can place the result over their own background.
        let bg = if control.transparent.is_some() { [0;4] } else { self.background };
        // Only disposal to the background needs a canvas besides what is shown.
        let retained = self.canvas.as_ref().or(self.shown.as_ref());
        let mut display = if w*h == n && control.transparent.is_none() {
            vec![0;4*n]
        } else {
            retained.cloned().unwrap_or_else(|| bg.repeat(n))
        };
        if control.disposal == 3 && self.canvas.is_none() {
            self.canvas = Some(retained.cloned().unwrap_or_else(|| bg.repeat(n)));
        }
        let passes: &[(usize,usize)] = if b[8]&64 == 0 { &[(0,1)] } else { &[(0,8),(4,8),(2,4),(1,2)] };
        let rows = passes.iter().flat_map(|&(start,step)| (start..h).step_by(step));
        for (y,row) in rows.zip(indices.chunks_exact(w)) {
            let start = 4*((top+y)*self.width+left);
            for (p,&idx) in display[start..start+4*w].chunks_exact_mut(4).zip(row) {
                if Some(idx) != control.transparent {
                    p.copy_from_slice(&colors[idx as usize]);
                }
            }
        }
        if control.disposal == 2 {
            let mut restored = display.clone();
            for y in top..top+h {
                let start = 4*(y*self.width+left);
                restored[start..start+4*w].as_chunks_mut::<4>().0.fill(bg);
            }
            self.canvas = Some(restored);
        } else if control.disposal < 2 {
            self.canvas = None;
        }
        Ok(display)
    }
}

pub fn decode(data: &[u8]) -> R<Image> {
    let layout = layout(data)?;
    if layout.end != data.len() { return Err(bad("GIF data after trailer")); }
    size(layout.width,layout.height,layout.parts.len())?;
    let mut decoder = Decoder::new(&data[..layout.header])?;
    let mut frames = Vec::new();
    for part in &layout.parts {
        frames.push(Frame { rgba:decoder.decode(&data[part.start..part.end])?.to_vec(), delay_cs:part.delay_cs });
    }
    Ok(Image { width:layout.width, height:layout.height, loops:layout.loops, frames })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(w: u8, h: u8) -> Vec<u8> {
        let mut b = b"GIF87a".to_vec();
        b.extend([w,0,h,0,128,0,0,1,2,3,10,11,12]);
        b
    }

    fn pixel(b: &mut Vec<u8>, x: u8, disposal: u8, idx: u8) {
        // Clear, one literal, EOI, packed least significant bit first.
        b.extend([33,249,4,disposal<<2,19,1,0,0,44,x,0,0,0,1,0,1,0,0,2,2,68+8*idx,1,0]);
    }

    #[test]
    fn a_picture_that_is_taken_away_again_does_not_begin_anything() {
        let mut b = start(1,1);
        b[4] = b'9';
        for disposal in [1,3,2,0] { pixel(&mut b,0,disposal,1); }
        for at in (0..b.len()-3).filter(|&at| b[at..at+3] == [33,249,4]).collect::<Vec<_>>() { b[at+3] &= !1; }
        b.push(59);
        assert_eq!(layout(&b).unwrap().parts.iter().map(|part| part.is_whole).collect::<Vec<_>>(),[true,false,true,true]);
    }

    #[test]
    fn previous_and_background_only_change_the_rectangle() {
        let mut b = start(3,1);
        b[4] = b'9';
        for (x,d) in [(0,1),(1,3),(2,2),(1,1)] { pixel(&mut b,x,d,1); }
        b.push(59);
        let img = decode(&b).unwrap();
        assert_eq!(img.frames.len(),4);
        for (f,reds) in img.frames.iter().zip([[10,1,1],[10,10,1],[10,1,10],[10,10,1]]) {
            assert_eq!(f.delay_cs,275);
            assert_eq!(f.rgba.iter().step_by(4).copied().collect::<Vec<_>>(),reds);
        }
        for i in 0..b.len() { assert!(decode(&b[..i]).is_err()); }
    }

    #[test]
    fn interlaced_local_palette_and_comment() {
        let mut b = start(1,10);
        b.extend([33,254,1,45,2,1,2,0,44,0,0,0,0,1,0,10,0,192,11,12,13,14,15,16,2]);
        let data = lzw::encode(&[0,0,0,0,0,1,1,1,1,1],2);
        for c in data { b.extend([1,c]); }
        b.extend([0,59]);
        let img = decode(&b).unwrap();
        assert_eq!(img.frames[0].rgba,[11,12,13,255,14,15,16,255].repeat(5));
    }

    #[test]
    fn transparent_pixels_still_need_a_palette_entry() {
        for idx in [1,2] {
            let mut b = start(1,1);
            b[..6].copy_from_slice(b"GIF89a");
            let gce = b.len();
            pixel(&mut b,0,1,idx);
            b[gce+3] |= 1;
            b[gce+6] = idx;
            b.push(0x3b);
            if idx == 1 {
                assert_eq!(decode(&b).unwrap().frames[0].rgba,[0;4]);
            } else {
                assert_eq!(decode(&b).unwrap_err().code,"invalid_bitstream");
            }
        }
    }

    #[test]
    fn malformed_screen_and_control() {
        for (x,d,idx) in [(0,4,1),(1,0,1),(0,0,2)] {
            let mut b = start(1,1);
            pixel(&mut b,x,d,idx);
            b.push(59);
            assert!(decode(&b).is_err());
        }
        let mut b = start(1,1);
        b.extend([33,1]);
        let err = decode(&b).unwrap_err();
        assert_eq!(err.category,"unsupported_format");
        assert!(err.message.contains("plain text"));
        assert!(size(usize::MAX,1,1).is_err());
    }

    #[test]
    fn alpha_and_loop_round_trip() {
        let mut img = Image { width:2,height:1,loops:Some(13),frames:Vec::new() };
        for rgba in [[1,2,3,255,0,0,0,0],[0,0,0,0,4,5,6,255]] {
            img.frames.push(Frame { rgba:rgba.to_vec(),delay_cs:7 });
        }
        assert_eq!(decode(&encode(&img).unwrap()).unwrap(),img);
        img.frames[1].rgba[3] = 127;
        assert!(encode(&img).is_err());
    }
}
