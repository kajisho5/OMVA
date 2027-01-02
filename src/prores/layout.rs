use super::{invalid, unsupported, Format, R};

pub(super) struct Layout<'a> {
    pub format: Format,
    pub weights: [[u8;64];2],
    pub slices: Vec<Slice<'a>>,
}

pub(super) struct Slice<'a> {
    pub x: usize,
    pub y: usize,
    pub mbs: usize,
    pub rows: usize,
    pub scale: i32,
    pub components: [&'a [u8];4],
}

fn u16_at(b: &[u8], i: usize) -> usize {
    u16::from_be_bytes([b[i],b[i+1]]) as usize
}

fn u32_at(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes([b[i],b[i+1],b[i+2],b[i+3]]) as usize
}

pub(super) fn widths(mut mb: usize, mut n: usize) -> Vec<usize> {
    let mut row = Vec::new();
    while mb != 0 {
        while n > mb { n /= 2; }
        row.push(n);
        mb -= n;
    }
    row
}

pub(super) fn scale(q: u8) -> R<i32> {
    match q {
        1..=128 => Ok(i32::from(q)),
        129..=224 => Ok(128 + 4*i32::from(q-128)),
        _ => Err(invalid(&format!("slice quantization index {q}"))),
    }
}

fn parts(b: &[u8], alpha: bool) -> R<(i32,[&[u8];4])> {
    let min = if alpha { 8 } else { 6 };
    if b.len() < min { return Err(invalid("short slice")); }
    let h = (b[0] >> 3) as usize;
    if h < min || h > b.len() { return Err(invalid("slice header size")); }
    let cb = h + u16_at(b,2);
    let cr = cb + u16_at(b,4);
    let a = if alpha { cr + u16_at(b,6) } else { b.len() };
    if cb == h || cr == cb || a <= cr || a > b.len() || (alpha && a == b.len()) {
        return Err(invalid("slice component sizes"));
    }
    Ok((scale(b[1])?, [&b[h..cb],&b[cb..cr],&b[cr..a],&b[a..]]))
}

pub(super) fn parse(frame: &[u8]) -> R<Layout<'_>> {
    if frame.len() < 28 || u32_at(frame,0) != frame.len() || &frame[4..8] != b"icpf" {
        return Err(invalid("frame size or icpf identifier at byte 0"));
    }
    let h = 8 + u16_at(frame,8);
    if h < 28 || h > frame.len() { return Err(invalid("header size at byte 8")); }
    let version = frame[11];
    if version > 1 {
        return Err(unsupported("unsupported_profile",&format!("ProRes version {version} at byte 11")));
    }
    let format = Format {
        width: u16_at(frame,16), height: u16_at(frame,18),
        chroma: frame[20] >> 6, interlace: frame[20] >> 2 & 3,
        alpha: (frame[25] & 15)*8,
    };
    format.check()?;
    // RDD 36:2015 Tables 3 and 4. Zero means unspecified in either field.
    if frame[21] >> 4 > 3 || frame[21] & 15 > 11 {
        return Err(invalid("reserved aspect ratio or frame rate at byte 21"));
    }
    let alpha = format.alpha != 0;
    if version == 0 && (format.chroma != 2 || alpha) {
        return Err(invalid("version 0 requires 4:2:2 without alpha"));
    }
    let mut weights = [[4;64];2];
    let mut pos = 28;
    for i in 0..2 {
        if frame[27] & (2 >> i) != 0 {
            if pos+64 > h { return Err(invalid("matrix extends beyond frame header")); }
            weights[i].copy_from_slice(&frame[pos..pos+64]);
            if weights[i].iter().any(|v| !(2..=63).contains(v)) {
                return Err(invalid(&format!("matrix {i} weight outside 2..63")));
            }
            pos += 64;
        } else if i == 1 { weights[1] = weights[0]; }
    }
    let mut slices = Vec::new();
    let fields = 1 + (format.interlace != 0) as usize;
    pos = h;
    for f in 0..fields {
        let b = &frame[pos..];
        if b.len() < 8 { return Err(invalid("missing picture header")); }
        let header = (b[0] >> 3) as usize;
        let len = u32_at(b,1);
        if header < 8 || len > b.len() || header > len { return Err(invalid("picture size")); }
        let b = &b[..len];
        let parity = f ^ (format.interlace == 2) as usize;
        let height = (format.height - parity).div_ceil(fields);
        let row = widths(format.width.div_ceil(16), 1 << (b[7] >> 4 & 3));
        // The slice count in the header is deprecated. Derive the table extent.
        let mut table = header;
        let mut start = header + 2*row.len()*height.div_ceil(16);
        if start > len { return Err(invalid("truncated slice table")); }
        for y in (0..height).step_by(16) {
            let mut x = 0;
            for &mbs in &row {
                let end = start + u16_at(b,table);
                let data = b.get(start..end).ok_or_else(|| invalid(&format!("slice at {} outside picture",pos+start)))?;
                let (scale,components) = parts(data,alpha).map_err(|mut e| {
                    e.message = format!("slice at byte {}: {}",pos+start,e.message);
                    e
                })?;
                slices.push(Slice { x, y: y*fields+parity, mbs, rows: (height-y).min(16), scale, components });
                x += 16*mbs;
                table += 2;
                start = end;
            }
        }
        if start != len { return Err(invalid("picture has unaccounted slice bytes")); }
        pos += len;
    }
    if frame[pos..].iter().any(|&v| v != 0) { return Err(invalid("nonzero frame stuffing")); }
    Ok(Layout { format, weights, slices })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_last_slices() {
        assert_eq!(widths(23,8),[8,8,4,2,1]);
        assert_eq!(widths(6,8),[4,2]);
    }

    #[test]
    fn quantizer_boundaries() {
        for (q,s) in [(1,1),(128,128),(129,132),(224,512)] {
            assert_eq!(scale(q).unwrap(),s);
        }
        assert!(scale(0).is_err());
        assert!(scale(225).is_err());
    }

    #[test]
    fn component_lengths() {
        let b = [64,1,0,1,0,2,0,1,1,2,3,4,5];
        let (_,c) = parts(&b,true).unwrap();
        assert_eq!(c[1],[2,3]);
        assert_eq!(c[3],[5]);
        for n in 0..b.len() { assert!(parts(&b[..n],true).is_err()); }
    }
}
