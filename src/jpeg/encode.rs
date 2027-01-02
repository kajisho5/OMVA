//! Eight-bit Huffman JPEG, T.81 Annexes B, C, F and G.
//! The progressive script uses spectral selection without successive approximation.

use super::{transform, Image, Plane, SCAN};
use crate::{PErr, R};

#[path = "encode_tables.rs"]
pub(super) mod tables;
use tables::{Huffman, AC, BASE, DC};

fn quantizers(quality: u8) -> [[u16; 64]; 2] {
    // Keep the examples from K.1 at quality 50, halve them at 75,
    // and stay within the baseline eight-bit quantizer range.
    let q = u32::from(quality);
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    BASE.map(|table| table.map(|v| ((u32::from(v) * scale + 50) / 100).clamp(1, 255) as u16))
}

/// How far the samples of a plane can be from those that were encoded: the largest mean of
/// the squares of the differences, for luma and for the colours. The transform keeps the sum
/// of the squares, and rounds each coefficient by half a step at most.
pub fn largest_error(quality: u8) -> [f64; 2] {
    quantizers(quality.clamp(1, 100)).map(|table| {
        let steps: f64 = table.iter().map(|&step| f64::from(step) * f64::from(step)).sum::<f64>() / 256.0;
        // One more for the rounding of the samples and of both transforms.
        let root = steps.sqrt() + 1.0;
        root * root
    })
}

struct Entropy<'a> {
    out: &'a mut Vec<u8>,
    bits: u64,
    pending: u8,
}

impl Entropy<'_> {
    fn put(&mut self, bits: u32, len: u8) {
        self.bits = (self.bits << len) | u64::from(bits);
        self.pending += len;
        while self.pending >= 8 {
            self.pending -= 8;
            let byte = (self.bits >> self.pending) as u8;
            self.out.push(byte);
            if byte == 0xff {
                self.out.push(0);
            }
        }
    }

    fn finish(mut self) {
        let pad = (8 - self.pending) & 7;
        self.put((1 << pad) - 1, pad);
    }

    fn symbol(&mut self, table: &Huffman, run: usize, value: i32) {
        let size = (32 - value.unsigned_abs().leading_zeros()) as u8;
        let (code, len) = table.codes[(run << 4) | usize::from(size)];
        // F.1.2: for negative values the appended bits are the low
        // bits of value - 1, i.e. the complement of the magnitude.
        let extra = (value - i32::from(value < 0)) as u32 & ((1 << size) - 1);
        self.put((u32::from(code) << size) | extra, len + size);
    }

    fn ac(&mut self, table: &Huffman, coeff: &[i32; 64]) {
        let mut zeros = 0;
        for &index in &SCAN[1..] {
            let v = coeff[index];
            if v == 0 {
                zeros += 1;
                continue;
            }
            while zeros >= 16 {
                self.symbol(table, 15, 0);
                zeros -= 16;
            }
            self.symbol(table, zeros, v);
            zeros = 0;
        }
        // EOB0 in Table G.1 codes a single block, so the same tables
        // and symbol sequence work for a full progressive AC band.
        if zeros != 0 {
            self.symbol(table, 0, 0);
        }
    }
}

struct Component<'a> {
    plane: &'a Plane,
    width: usize,
    height: usize,
    id: u8,
    table: usize,
    quant: &'a [u16; 64],
}

impl Component<'_> {
    // A.2.4 extends the last column and row, even for a whole extra
    // block needed to complete an interleaved MCU.
    fn samples(&self, x: usize, y: usize) -> [u8; 64] {
        let mut block = [0; 64];
        let start = x.min(self.width - 1);
        let count = (self.width - start).min(8);
        for (i, row) in block.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let at = (y + i).min(self.height - 1) * self.width + start;
            row[..count].copy_from_slice(&self.plane.data[at..at + count]);
            if count < 8 {
                let last = row[count - 1];
                row[count..].fill(last);
            }
        }
        block
    }
}

fn marker(out: &mut Vec<u8>, kind: u8, payload_len: usize) {
    out.extend_from_slice(&[0xff, kind]);
    out.extend_from_slice(&((payload_len + 2) as u16).to_be_bytes());
}

fn headers(out: &mut Vec<u8>, image: &Image, progressive: bool, components: &[Component<'_>]) {
    out.extend_from_slice(&[0xff, 0xd8]);
    // T.871, which says what the samples mean. Version 1.02, square pixels, no small picture.
    marker(out, 0xe0, 14);
    out.extend_from_slice(b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
    let tables = &components[..components.len().min(2)];
    marker(out, 0xdb, 65 * tables.len());
    for c in tables {
        out.push(c.table as u8);
        for k in SCAN {
            out.push(c.quant[k] as u8);
        }
    }
    marker(out, if progressive { 0xc2 } else { 0xc0 }, 6 + 3 * components.len());
    out.push(8);
    out.extend_from_slice(&(image.height as u16).to_be_bytes());
    out.extend_from_slice(&(image.width as u16).to_be_bytes());
    out.push(components.len() as u8);
    for c in components {
        let sampling = (c.plane.h << 4) | c.plane.v;
        out.extend_from_slice(&[c.id, sampling as u8, c.table as u8]);
    }
    for c in tables {
        for (class, table) in [(0, &DC[c.table]), (0x10, &AC[c.table])] {
            marker(out, 0xc4, 17 + table.symbols.len());
            out.push(class | c.table as u8);
            out.extend_from_slice(&table.counts);
            out.extend_from_slice(table.symbols);
        }
    }
}

fn scan(out: &mut Vec<u8>, components: &[Component<'_>], ss: u8, se: u8) {
    marker(out, 0xda, 4 + 2 * components.len());
    out.push(components.len() as u8);
    for c in components {
        let dc = if ss == 0 { c.table << 4 } else { 0 };
        let ac = if se == 63 { c.table } else { 0 };
        out.extend_from_slice(&[c.id, (dc | ac) as u8]);
    }
    out.extend_from_slice(&[ss, se, 0]);

    // A.2.2 and A.2.3: a single component is always scanned one block
    // per MCU, without the interleaved scan's extra edge blocks.
    let interleaved = components.len() > 1;
    let first = &components[0];
    let cols = first.width.div_ceil(if interleaved { 8 * first.plane.h } else { 8 });
    let rows = first.height.div_ceil(if interleaved { 8 * first.plane.v } else { 8 });
    let mut pred = [0; 4];
    let mut entropy = Entropy { out, bits: 0, pending: 0 };
    for my in 0..rows {
        for mx in 0..cols {
            for (i, c) in components.iter().enumerate() {
                let (h, v) = if interleaved { (c.plane.h, c.plane.v) } else { (1, 1) };
                for y in my * v..(my + 1) * v {
                    for x in mx * h..(mx + 1) * h {
                        let samples = c.samples(x * 8, y * 8);
                        // The DC preview only needs the block sum. Avoid
                        // storing an image of coefficients for later scans.
                        if se == 0 {
                            let dc = transform::forward_dc(&samples, c.quant[0]);
                            entropy.symbol(&DC[c.table], 0, dc - pred[i]);
                            pred[i] = dc;
                            continue;
                        }
                        let coeff = transform::forward(&samples, c.quant);
                        if ss == 0 {
                            entropy.symbol(&DC[c.table], 0, coeff[0] - pred[i]);
                            pred[i] = coeff[0];
                        }
                        entropy.ac(&AC[c.table], &coeff);
                    }
                }
            }
        }
    }
    entropy.finish();
}

/// Encode a complete JPEG image. Quality ranges from 1 to 100. At 100,
/// every quantizer equals one, but rounding the DCT still loses precision.
pub fn encode(image: &Image, quality: u8, progressive: bool) -> R<Vec<u8>> {
    if !(1..=100).contains(&quality) {
        return Err(PErr::new("invalid_argument", "invalid_request",
            format!("JPEG quality {quality} outside 1..=100")));
    }
    super::validate(image)?;
    let quant = quantizers(quality);
    let max_h = image.planes.iter().map(|p| p.h).max().unwrap_or(1);
    let max_v = image.planes.iter().map(|p| p.v).max().unwrap_or(1);
    let mut components = Vec::new();
    for (i, plane) in image.planes.iter().enumerate() {
        let table = i.min(1);
        components.push(Component {
            plane,
            width: (image.width * plane.h).div_ceil(max_h),
            height: (image.height * plane.v).div_ceil(max_v),
            id: (i + 1) as u8,
            table,
            quant: &quant[table],
        });
    }
    let mut out = Vec::new();
    headers(&mut out, image, progressive, &components);
    scan(&mut out, &components, 0, if progressive { 0 } else { 63 });
    if progressive {
        for c in &components {
            scan(&mut out, std::slice::from_ref(c), 1, 63);
        }
    }
    out.extend_from_slice(&[0xff, 0xd9]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neutral() -> Image {
        Image {
            width: 1,
            height: 1,
            planes: vec![Plane { h: 1, v: 1, data: vec![128] }],
        }
    }

    #[test]
    fn quality_and_zigzag() {
        assert!(encode(&neutral(), 0, false).is_err());
        assert!(encode(&neutral(), 101, true).is_err());
        assert_eq!(quantizers(1), [[255; 64]; 2]);
        assert_eq!(quantizers(50), BASE);
        assert_eq!(quantizers(100), [[1; 64]; 2]);
        let bytes = encode(&neutral(), 50, false).unwrap();
        assert_eq!(&bytes[..20], b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
        assert_eq!(&bytes[20..25], &[0xff, 0xdb, 0, 67, 0]);
        assert_eq!(&bytes[25..35], &[16, 11, 12, 14, 12, 10, 16, 14, 13, 14]);
    }

    #[test]
    fn codes_and_byte_stuffing() {
        assert_eq!(DC[0].codes[11], (0b111111110, 9));
        assert_eq!(DC[1].codes[11], (0b11111111110, 11));
        assert_eq!(AC[0].codes[0xf0], (0b11111111001, 11));
        assert_eq!(AC[1].codes[0xf0], (0b1111111010, 10));
        for table in &AC {
            for run in 0..16 {
                for size in 1..=10 {
                    assert_ne!(table.codes[run * 16 + size].1, 0);
                }
            }
        }
        let mut out = Vec::new();
        let mut entropy = Entropy { out: &mut out, bits: 0, pending: 0 };
        entropy.symbol(&DC[0], 0, -3); // 011 00
        entropy.put(0b111, 3);
        entropy.put(0x1ff, 9);
        entropy.finish();
        assert_eq!(out, [0x67, 0xff, 0, 0xff, 0]);
    }

    #[test]
    fn one_block_spectral_selection() {
        let sequential = encode(&neutral(), 50, false).unwrap();
        // DC category 0 (00) and EOB (1010), padded with ones.
        assert!(sequential.ends_with(&[0, 63, 0, 0x2b, 0xff, 0xd9]));
        let progressive = encode(&neutral(), 50, true).unwrap();
        assert!(progressive.ends_with(&[
            0, 0, 0, 0x3f, 0xff, 0xda, 0, 8, 1, 1, 0, 1, 63, 0, 0xaf, 0xff, 0xd9,
        ]));
    }

    #[test]
    fn partial_mcus_in_420() {
        let image = Image {
            width: 17, height: 9,
            planes: vec![
                Plane { h: 2, v: 2, data: vec![128; 17 * 9] },
                Plane { h: 1, v: 1, data: vec![128; 9 * 5] },
                Plane { h: 1, v: 1, data: vec![128; 9 * 5] },
            ],
        };
        let bytes = encode(&image, 50, true).unwrap();
        // Two interleaved MCUs contain 12 DC differences. The single
        // component scans have just 6, 2, 2 EOBs in their visible grids.
        assert!(bytes.ends_with(&[
            0xff, 0xda, 0, 12, 3, 1, 0, 2, 16, 3, 16, 0, 0, 0, 0, 0, 0,
            0xff, 0xda, 0, 8, 1, 1, 0, 1, 63, 0, 0xaa, 0xaa, 0xaa,
            0xff, 0xda, 0, 8, 1, 2, 1, 1, 63, 0, 0x0f,
            0xff, 0xda, 0, 8, 1, 3, 1, 1, 63, 0, 0x0f, 0xff, 0xd9,
        ]));
    }
}
