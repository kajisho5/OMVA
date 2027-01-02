//! T.81 Annex B marker syntax, Annex E control procedures.
use super::encode::tables::{Huffman, AC, DC};
use super::{entropy::{Reader, Table}, transform, Image, Plane, SCAN};
use crate::{corrupt, unsupported, PErr, R};

fn bad(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("JPEG {message}"))
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> R<&'a [u8]> {
    let (part, rest) = data.split_at_checked(n).ok_or_else(|| bad("truncated marker segment"))?;
    *data = rest;
    Ok(part)
}

fn word(bytes: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Decode one complete JPEG interchange image.
pub fn decode(data: &[u8]) -> R<Image> {
    let (image, used) = Decoder::default().next_frame(data)?;
    if used != data.len() {
        return Err(bad("bytes after EOI"));
    }
    Ok(image)
}

/// For Motion JPEG, B.2.4 permits a later image to reuse earlier tables.
/// Only successful frames install tables for the next frame.
#[derive(Clone, Default)]
pub struct Decoder {
    quant: [Option<[u16; 64]>; 4],
    dc: [Option<Table>; 4],
    ac: [Option<Table>; 4],
}

impl Decoder {
    /// With the Huffman tables of T.81 K.3. Cameras that send Motion JPEG leave them out.
    pub fn with_usual_tables() -> Decoder {
        let tables = |class: &[Huffman; 2]| {
            let [luma, color] = [0, 1].map(|i| Table::new(&class[i].counts, class[i].symbols).ok());
            [luma, color, None, None]
        };
        Decoder { dc: tables(&DC), ac: tables(&AC), ..Decoder::default() }
    }

    /// Read up to and including EOI. Return the image and byte count.
    pub fn next_frame(&mut self, data: &[u8]) -> R<(Image, usize)> {
        let mut tables = self.clone();
        let result = tables.read(data)?;
        *self = tables;
        Ok(result)
    }

    fn read(&mut self, data: &[u8]) -> R<(Image, usize)> {
        let mut rest = data.strip_prefix(&[255,216]).ok_or_else(|| bad("missing SOI"))?;
        let mut frame = None;
        let mut interval = 0;
        loop {
            let offset = data.len() - rest.len();
            if take(&mut rest, 1)?[0] != 255 {
                return Err(bad(&format!("expected marker at byte {offset}")));
            }
            while rest.first() == Some(&255) {
                rest = &rest[1..];
            }
            let marker = take(&mut rest, 1)?[0];
            if marker == 0xd9 {
                let frame: Frame = frame.ok_or_else(|| bad("EOI before SOF"))?;
                return Ok((frame.output()?, data.len() - rest.len()));
            }
            if matches!(marker, 0 | 0xd0..=0xd8) {
                return Err(bad(&format!("unexpected FF{marker:02X} at byte {offset}")));
            }
            let len = word(take(&mut rest, 2)?);
            let part = take(&mut rest, len.checked_sub(2).ok_or_else(|| bad("short marker length"))?)?;
            match marker {
                0xc0..=0xc2 => {
                    if frame.is_some() {
                        return Err(bad("duplicate SOF"));
                    }
                    frame = Some(Frame::new(marker, part)?);
                }
                0xc4 => self.huffman(part)?,
                0xdb => self.quantizers(part, frame.as_mut())?,
                0xdd if part.len() == 2 => interval = word(part),
                0xdd => return Err(bad("incorrect DRI length")),
                0xda => {
                    let f = frame.as_mut().ok_or_else(|| bad("SOS before SOF"))?;
                    let bits = Reader::new(data, data.len() - rest.len());
                    let end = f.scan(self, part, interval, bits)?;
                    rest = &data[end..];
                }
                0xe0..=0xef | 0xfe => {}
                _ => return Err(unsupported("unsupported_element",
                    &format!("JPEG marker FF{marker:02X} at byte {offset}"))),
            }
        }
    }

    fn huffman(&mut self, mut part: &[u8]) -> R<()> {
        loop {
            let spec = take(&mut part, 17)?;
            let dest = match spec[0] {
                0..=3 => &mut self.dc,
                16..=19 => &mut self.ac,
                _ => return Err(bad("DHT class or destination")),
            };
            let n = spec[1..].iter().map(|&v| v as usize).sum();
            dest[(spec[0] & 3) as usize] = Some(Table::new(&spec[1..], take(&mut part, n)?)?);
            if part.is_empty() { return Ok(()); }
        }
    }

    fn quantizers(&mut self, mut part: &[u8], mut frame: Option<&mut Frame>) -> R<()> {
        loop {
            let id = take(&mut part, 1)?[0] as usize;
            if id >> 4 == 1 {
                return Err(unsupported("unsupported_bit_depth", "JPEG 16-bit DQT"));
            }
            if id > 3 { return Err(bad("DQT precision or destination")); }
            let mut q = [0; 64];
            for (&i, &value) in SCAN.iter().zip(take(&mut part, 64)?) {
                if value == 0 { return Err(bad("zero quantizer in DQT")); }
                q[i] = u16::from(value);
            }
            if let Some(f) = &mut frame {
                for c in &mut f.components {
                    if c.idq == id && c.q.is_some() { c.closed = true; }
                }
            }
            self.quant[id] = Some(q);
            if part.is_empty() { return Ok(()); }
        }
    }
}

struct Frame {
    kind: u8,
    width: usize,
    height: usize,
    cols: usize,
    rows: usize,
    components: Vec<Component>,
}

struct Component {
    id: u8,
    h: usize,
    v: usize,
    w: usize,
    rows: usize,
    idq: usize,
    q: Option<[u16; 64]>,
    closed: bool,
    low: [u8; 64],
    /// The coefficients of a progressive picture, which several scans add to.
    blocks: Vec<[i32; 64]>,
    /// The samples of the others, each block of which is complete at once.
    done: Vec<[u8; 64]>,
}

impl Frame {
    fn new(kind: u8, part: &[u8]) -> R<Self> {
        if part.len() < 6 || part.len() != 6 + usize::from(part[5]) * 3 || part[5] == 0 {
            return Err(bad("SOF length or component count"));
        }
        if part[0] != 8 {
            return Err(unsupported("unsupported_bit_depth", &format!("JPEG SOF precision {}", part[0])));
        }
        let width = word(&part[3..]);
        let height = word(&part[1..]);
        if width == 0 { return Err(bad("SOF width zero")); }
        if height == 0 { return Err(unsupported("unsupported_element", "JPEG height defined by DNL")); }
        if part[5] > 4 { return Err(unsupported("unsupported_chroma_format", "JPEG over four components")); }
        let mut components = Vec::new();
        let (mut mh, mut mv) = (1, 1);
        for spec in part[6..].chunks_exact(3) {
            let (h, v) = ((spec[1] >> 4) as usize, (spec[1] & 15) as usize);
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) || spec[2] > 3
                || components.iter().any(|c: &Component| c.id == spec[0])
            {
                return Err(bad("SOF component id, sampling factors or quantizer"));
            }
            mh = mh.max(h);
            mv = mv.max(v);
            components.push(Component {
                id: spec[0], h, v, w: 0, rows: 0, idq: spec[2] as usize,
                q: None, closed: false, low: [255; 64], blocks: Vec::new(), done: Vec::new(),
            });
        }
        let cols = width.div_ceil(8 * mh);
        let rows = height.div_ceil(8 * mv);
        let mut blocks = 0;
        for c in &mut components {
            c.w = (width * c.h).div_ceil(mh);
            c.rows = (height * c.v).div_ceil(mv);
            blocks += cols * rows * c.h * c.v;
        }
        // The coefficients of a progressive picture are needed until its end, and take four
        // times as much as its samples.
        let most = if kind == 0xc2 { 1 << 21 } else { 1 << 22 };
        if blocks > most {
            return Err(unsupported("unsupported_format", &format!("the JPEG picture has more than {most} blocks")));
        }
        Ok(Self { kind, width, height, cols, rows, components })
    }

    fn scan(&mut self, tables: &Decoder, part: &[u8], interval: usize, mut bits: Reader<'_>) -> R<usize> {
        if part.is_empty() || !(1..=4).contains(&part[0]) || part.len() != 4 + part[0] as usize * 2 {
            return Err(bad("SOS component count or length"));
        }
        let n = part.len() - 3;
        let (ss, se, ah, al) = (part[n], part[n+1], part[n+2] >> 4, part[n+2] & 15);
        let params = [ss, se, ah, al];
        let multi = part[0] > 1;
        if self.kind != 0xc2 && params != [0,63,0,0]
            || self.kind == 0xc2 && (ss > se || se > 63 || ss == 0 && se != 0
                || ss > 0 && multi || al > 13 || ah > 13 || ah != 0 && ah != al + 1)
        {
            return Err(bad("SOS spectral selection or successive approximation"));
        }
        let mut scan = Vec::new();
        let mut units = 0;
        let (mut cols, mut rows) = (self.cols, self.rows);
        for spec in part[1..n].chunks_exact(2) {
            let i = self.components.iter().position(|c| c.id == spec[0])
                .ok_or_else(|| bad("unknown SOS component"))?;
            let c = &mut self.components[i];
            let (td, ta) = ((spec[1] >> 4) as usize, (spec[1] & 15) as usize);
            let max = if self.kind == 0xc0 { 1 } else { 3 };
            if td > max || ta > max { return Err(bad("SOS Huffman table selector")); }
            if c.closed || ss > 0 && c.low[0] == 255 {
                return Err(bad("scan after DQT replacement or AC before DC"));
            }
            let band = &mut c.low[ss as usize..=se as usize];
            if band.iter().any(|&prev| prev != if ah == 0 { 255 } else { ah }) {
                return Err(bad("duplicate scan component or discontinuous refinement"));
            }
            band.fill(al);
            let q = tables.quant[c.idq].ok_or_else(|| bad("missing DQT at scan"))?;
            c.q = Some(q);
            let (h, v) = if multi { (c.h, c.v) } else {
                cols = c.w.div_ceil(8);
                rows = c.rows.div_ceil(8);
                (1, 1)
            };
            units += h * v;
            scan.push((i, h, v, tables.dc[td].as_ref(), tables.ac[ta].as_ref(), q));
        }
        if units > 10 { return Err(bad("more than ten blocks per MCU")); }
        let mut pred = [0; 4];
        let mut rst = 0;
        for y in 0..rows {
            for x in 0..cols {
                let mcu = y * cols + x;
                if interval > 0 && mcu > 0 && mcu.is_multiple_of(interval) {
                    bits.restart(rst)?;
                    rst = (rst + 1) & 7;
                    pred.fill(0);
                }
                for &(i, h, v, dc, ac, ref q) in &scan {
                    let c = &mut self.components[i];
                    for by in y*v..(y+1)*v {
                        let start = by * self.cols * c.h + x*h;
                        for j in start..start+h {
                            // Allocate as coded blocks arrive, never from SOF alone.
                            let mut block = c.blocks.get(j).copied().unwrap_or([0; 64]);
                            bits.block(&mut block, dc, ac, &mut pred[i], params)?;
                            if self.kind == 0xc2 {
                                if j >= c.blocks.len() { c.blocks.resize(j + 1, [0; 64]); }
                                c.blocks[j] = block;
                            } else {
                                if j >= c.done.len() { c.done.resize(j + 1, [0; 64]); }
                                c.done[j] = transform::inverse(&block, q);
                            }
                        }
                    }
                }
            }
        }
        bits.finish()
    }

    fn output(self) -> R<Image> {
        let mut planes = Vec::new();
        for c in self.components {
            let q = c.q.ok_or_else(|| bad("component without scan at EOI"))?;
            let mut data = vec![0; c.w * c.rows];
            for y in (0..c.rows).step_by(8) {
                for x in (0..c.w).step_by(8) {
                    let index = y/8 * self.cols * c.h + x/8;
                    let pixels = if self.kind == 0xc2 { transform::inverse(&c.blocks[index], &q) } else { c.done[index] };
                    let n = 8.min(c.w - x);
                    for row in 0..8.min(c.rows - y) {
                        let dst = (y + row) * c.w + x;
                        data[dst..dst+n].copy_from_slice(&pixels[row*8..row*8+n]);
                    }
                }
            }
            planes.push(Plane { h: c.h, v: c.v, data });
        }
        Ok(Image { width: self.width, height: self.height, planes })
    }
}
