//! VP8L inverse transforms, RFC 9649 §3.5.
use super::entropy::{image, Bits};
use crate::{corrupt, R};

enum Transform {
    Predictor(Blocks),
    Color(Blocks),
    Green,
    Index { width: usize, colors: Vec<u32> },
}

struct Blocks {
    shift: usize,
    stride: usize,
    values: Vec<u32>,
}

impl Blocks {
    fn read(bits: &mut Bits<'_>, width: usize, height: usize) -> R<Self> {
        let shift = bits.read(3)? as usize + 2;
        let stride = width.div_ceil(1 << shift);
        let rows = height.div_ceil(1 << shift);
        let values = image(bits, stride, rows, false)?;
        Ok(Self { shift, stride, values })
    }

    fn at(&self, x: usize, y: usize) -> u32 {
        self.values[(y >> self.shift)*self.stride + (x >> self.shift)]
    }
}

pub(super) fn decode(data: &[u8], w: usize, h: usize) -> R<Vec<u32>> {
    if w == 0 || h == 0 || w.checked_mul(h).is_none() {
        return Err(corrupt("invalid_bitstream", "invalid VP8L transform dimensions"));
    }
    let mut bits = Bits::new(data);
    let mut width = w;
    let mut seen = 0;
    let mut transforms = Vec::new();
    while bits.read(1)? != 0 {
        let kind = bits.read(2)?;
        if seen & (1 << kind) != 0 {
            return Err(corrupt("invalid_bitstream", "duplicate VP8L transform"));
        }
        seen |= 1 << kind;
        transforms.push(match kind {
            0 => {
                let blocks = Blocks::read(&mut bits, width, h)?;
                if blocks.values.iter().any(|v| (v >> 8) & 255 > 13) {
                    return Err(corrupt("invalid_bitstream", "VP8L prediction mode exceeds 13"));
                }
                Transform::Predictor(blocks)
            }
            1 => Transform::Color(Blocks::read(&mut bits, width, h)?),
            2 => Transform::Green,
            _ => {
                let count = bits.read(8)? as usize + 1;
                let mut colors = image(&mut bits, count, 1, false)?;
                for i in 1..count { colors[i] = add(colors[i-1], colors[i]); }
                let index = Transform::Index { width, colors };
                width = width.div_ceil(bundle(count));
                index
            }
        });
    }
    let mut pixels = image(&mut bits, width, h, true)?;
    bits.finish()?;
    for transform in transforms.into_iter().rev() {
        match transform {
            Transform::Predictor(blocks) => predict(&mut pixels, width, &blocks),
            Transform::Color(blocks) => {
                for (y,row) in pixels.chunks_exact_mut(width).enumerate() {
                    for (x,p) in row.iter_mut().enumerate() {
                        *p = color(*p, blocks.at(x,y));
                    }
                }
            }
            Transform::Green => {
                for p in &mut pixels { *p = green(*p); }
            }
            Transform::Index { width: original, colors } => {
                expand(&mut pixels, original, h, &colors);
                width = original;
            }
        }
    }
    Ok(pixels)
}

// Carry into the next byte is discarded independently for each channel.
fn add(a: u32, b: u32) -> u32 {
    const RB: u32 = 0x00ff00ff;
    let rb = (a & RB) + (b & RB);
    let ag = ((a >> 8) & RB) + ((b >> 8) & RB);
    (rb & RB) | ((ag & RB) << 8)
}

fn average(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xfefefefe) >> 1)
}

fn distance(a: u32, b: u32) -> u32 {
    a.to_le_bytes().into_iter().zip(b.to_le_bytes())
        .map(|(x,y)| u32::from(x.abs_diff(y))).sum()
}

fn clamp(l: u32, t: u32, tl: u32, half: bool) -> u32 {
    let mut result = 0;
    for shift in [0,8,16,24] {
        let channel = |v: u32| ((v >> shift) & 255) as i32;
        let sum = channel(l) + channel(t);
        let corner = channel(tl);
        let v = if half {
            let a = sum / 2;
            a + (a-corner)/2
        } else {
            sum - corner
        };
        result |= (v.clamp(0,255) as u32) << shift;
    }
    result
}

const BLACK: u32 = 0xff000000;

fn prediction(mode: u8, l: u32, t: u32, tl: u32, tr: u32) -> u32 {
    match mode {
        0 => BLACK,
        1 => l,
        2 => t,
        3 => tr,
        4 => tl,
        5 => average(average(l,tr),t),
        6 => average(l,tl),
        7 => average(l,t),
        8 => average(tl,t),
        9 => average(t,tr),
        10 => average(average(l,tl),average(t,tr)),
        // Distance from L+T-TL to L is the distance from T to TL.
        11 => if distance(t,tl) < distance(l,tl) { l } else { t },
        12 => clamp(l,t,tl,false),
        _ => clamp(l,t,tl,true), // mode 13, checked when reading the map
    }
}

fn predict(pixels: &mut [u32], width: usize, blocks: &Blocks) {
    pixels[0] = add(pixels[0], BLACK);
    for i in 1..width { pixels[i] = add(pixels[i], pixels[i-1]); }
    for y in 1..pixels.len()/width {
        let row = y*width;
        pixels[row] = add(pixels[row], pixels[row-width]);
        for x in 1..width {
            let i = row+x;
            let mode = (blocks.at(x,y) >> 8) as u8;
            // At the right edge i-width+1 names the first pixel of
            // this row, as required by the special TR border rule.
            let p = prediction(mode, pixels[i-1], pixels[i-width],
                               pixels[i-width-1], pixels[i-width+1]);
            pixels[i] = add(pixels[i], p);
        }
    }
}

fn color(pixel: u32, coefficients: u32) -> u32 {
    let delta = |t: u8, c: u8| ((i16::from(t as i8) * i16::from(c as i8)) >> 5) as u8;
    let [b,g,r,a] = pixel.to_le_bytes();
    let [gr,gb,rb,_] = coefficients.to_le_bytes();
    let red = r.wrapping_add(delta(gr,g));
    let blue = b.wrapping_add(delta(gb,g)).wrapping_add(delta(rb,red));
    u32::from_le_bytes([blue,g,red,a])
}

fn green(pixel: u32) -> u32 {
    let g = (pixel >> 8) & 255;
    add(pixel, g | (g << 16))
}

fn bundle(count: usize) -> usize {
    match count { 1..=2 => 8, 3..=4 => 4, 5..=16 => 2, _ => 1 }
}

fn expand(pixels: &mut Vec<u32>, width: usize, height: usize, colors: &[u32]) {
    let group = bundle(colors.len());
    let stride = width.div_ceil(group);
    let bits = 8/group;
    let mask = (1 << bits)-1;
    // Walk backwards so a partial group at the end of one row never
    // overwrites packed indices still needed in an earlier row.
    pixels.resize(width*height, 0);
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            let packed = pixels[y*stride+x/group] >> 8;
            let index = (packed >> ((x%group)*bits)) & mask;
            pixels[y*width+x] = colors.get(index as usize).copied().unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictor_modes_and_rounding() {
        let gray = |v| v*0x01010101u32;
        let expected = [17,24,5,30,17,23,20,27,14,18,17,11,15];
        assert_eq!(prediction(0,1,2,3,4), BLACK);
        for (i,value) in expected.into_iter().enumerate() {
            assert_eq!(prediction(i as u8+1, gray(17), gray(24), gray(30), gray(5)),
                       gray(value), "mode {}", i+1);
        }
        // Select chooses a whole pixel, with ties going to the top.
        assert_eq!(prediction(11,0x03000000,0x00010200,0,0), 0x00010200);
        assert_eq!(prediction(12,0x00ff7f00,0x00ff8000,0xff000100,0), 0x00fffe00);
        assert_eq!(prediction(13,gray(10),gray(10),gray(13),0), gray(9));
        assert_eq!(prediction(13,gray(200),gray(220),gray(0),0), gray(255));
        assert_eq!(average(0xff00ff00,0x00ff00ff), 0x7f7f7f7f);
    }

    #[test]
    fn predictor_borders_and_blocks() {
        let blocks = Blocks { shift: 2, stride: 2, values: vec![1 << 8,3 << 8] };
        let mut data = [1,2,3,4,5, 6,1,1,1,2];
        predict(&mut data,5,&blocks);
        assert_eq!(data, [1,3,6,10,15, 7,8,9,10,9].map(|v| v|BLACK));
        let mut column = [0,1,2,3];
        predict(&mut column,1,&blocks);
        assert_eq!(column, [0,1,3,6].map(|v| v|BLACK));
    }

    #[test]
    fn signed_color_and_independent_carries() {
        assert_eq!(add(0x01ffffff,0xff010102), 1);
        assert_eq!(green(0x86fa10ff), 0x860a100f);
        // G = -6, R = -3. Red wraps to 3 before multiplying by -16.
        assert_eq!(color(0x14fdfa07,0xfff010e0), 0x1403fa02);
        // The red value 254 is signed -2 in the blue correction.
        assert_eq!(color(0xabfc0201,0xff200020), 0xabfe02ff);
    }

    #[test]
    fn index_packing_and_transparent_fallback() {
        for (size,group) in [(1,8),(2,8),(3,4),(4,4),(5,2),(16,2),(17,1),(256,1)] {
            assert_eq!(bundle(size),group);
        }
        let mut data = vec![0xe400,0x0100,0x9200,0x0300];
        expand(&mut data,5,2,&[10,11,12]);
        assert_eq!(data,[10,11,12,0,11, 12,10,11,12,0]);
        let mut data = vec![0x8100,0xfe00];
        expand(&mut data,9,1,&[1,2]);
        assert_eq!(data,[2,1,1,1,1,1,1,2,1]);
        let mut data = vec![0xfe1200,0x1000];
        expand(&mut data,2,1,&[4;17]);
        assert_eq!(data,[0,4]);
    }

    #[test]
    fn duplicate_transform_is_rejected_before_image() {
        let err = decode(&[0b00101101],1,1).unwrap_err();
        assert!(err.message.contains("duplicate"));
        assert!(decode(&[0],0,1).is_err());
        assert!(decode(&[0],usize::MAX,2).is_err());
    }
}
