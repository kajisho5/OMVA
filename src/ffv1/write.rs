use super::{invalid, params, range::Writer, slice, states, transform, Format, Params, Plane, Rect};
use crate::{unsupported, R};

/// Independent keyframes, version 3.4, with a CRC for each slice.
pub struct Encoder {
    format: Format,
    params: Params,
    record: Vec<u8>,
}

fn aligned(n: usize, count: usize, step: usize) -> bool {
    (1..count).all(|i| (i*n/count).is_multiple_of(step))
}

fn layout(f: Format) -> R<(usize,usize)> {
    let (w,h) = (f.width,f.height);
    let (dx,dy) = f.step(1);
    let needed = if w*h > 101376 { 4 } else { 1 };
    // Minimize seams and keep each footer length representable. Every
    // internal boundary starts on a chroma sample.
    let mut best = None;
    for cols in 1..=w.min(64) {
        if !aligned(w,cols,dx) { continue; }
        for rows in 1..=h.min(64) {
            if rows*cols < needed || !aligned(h,rows,dy) { continue; }
            let (cw,ch) = (w.div_ceil(cols),h.div_ceil(rows));
            if cw*ch > 524288 { continue; }
            let score = (cols*rows,cw.abs_diff(ch),cols,rows);
            if best.is_none_or(|old| score < old) { best = Some(score); }
        }
    }
    best.map(|(_,_,x,y)| (x,y)).ok_or_else(|| unsupported("unsupported_format",
        "FFV1 frame has no aligned slice grid within the encoder limits"))
}

impl Encoder {
    pub fn new(format: Format, rice: bool) -> R<Self> {
        format.check()?;
        if rice && format.depth != 8 { return Err(invalid("Rice encoding requires 8-bit input")); }
        let (cols,rows) = layout(format)?;
        let (params,record) = params::create(&format,cols,rows,u8::from(!rice))?;
        Ok(Self { format, params, record })
    }

    /// Store this once as the track configuration, outside the packets.
    pub fn configuration(&self) -> &[u8] { &self.record }

    pub fn encode(&self, planes: &[Vec<u16>]) -> R<Vec<u8>> {
        let f = self.format;
        if planes.len() != f.plane_count() { return Err(invalid("plane count differs from format")); }
        for (i,plane) in planes.iter().enumerate() {
            let (w,h) = f.plane_size(i)?;
            if plane.len() != w*h || plane.iter().any(|&v| u32::from(v) >= 1 << f.depth) {
                return Err(invalid("plane length or sample exceeds format"));
            }
        }
        let mut result = Vec::new();
        let p = &self.params;
        let count = p.cols*p.rows;
        crate::parallel::in_order(
            &super::helpers(f,count),
            |i| self.part(planes,i),
            |part| { result.extend(part?); Ok(()) },
            |push,_| (0..count).try_for_each(|i| push(i, std::mem::size_of::<usize>())),
        )?;
        Ok(result)
    }

    fn part(&self, input: &[Vec<u16>], i: usize) -> R<Vec<u8>> {
        let (p,f) = (&self.params,self.format);
        let r = Rect { x:i%p.cols,y:i/p.cols,w:1,h:1 };
        let area = r.pixels(p,f)?;
        let mut planes = Vec::new();
        for (j,source) in input.iter().enumerate() {
            let s = area.component(f,j);
            let stride = f.plane_size(j)?.0;
            let mut data = Vec::with_capacity(s.w*s.h);
            for y in s.y..s.y+s.h {
                let pos = y*stride+s.x;
                data.extend(source[pos..pos+s.w].iter().copied().map(i32::from));
            }
            planes.push(Plane { w:s.w,h:s.h,data });
        }
        transform(f,&mut planes,false)?;
        let ids = vec![0;2+usize::from(f.alpha)];
        let mut bits = Writer::new();
        if i == 0 { bits.bit(&mut 128,true); }
        let mut model = [128;32];
        for n in [r.x,r.y,0,0].into_iter().chain(ids.iter().copied()).chain([3,0,0]) {
            bits.symbol(&mut model,false,n as i32);
        }
        let mut state = states(p,&ids);
        let mut tables = Vec::new();
        let mut content = slice(f,p,&ids,&mut state,&mut tables);
        let mut bytes = if p.coder == 0 {
            let mut data = bits.finish(true);
            data.extend(content.encode_rice(&planes)?);
            data
        } else {
            content.encode_range(&mut bits,&planes)?;
            bits.finish(true)
        };
        if bytes.len() >= 1 << 24 { return Err(invalid("compressed slice exceeds 24-bit length")); }
        bytes.extend_from_slice(&(bytes.len() as u32).to_be_bytes()[1..]);
        bytes.push(0);
        bytes.extend_from_slice(&params::crc(&bytes).to_be_bytes());
        Ok(bytes)
    }
}
