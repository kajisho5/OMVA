//! FFV1 slice samples, RFC 9043 §§3, 4.7–4.8.

use super::range::{Reader, Writer};
use crate::{corrupt, R};

type Tables = [[i32; 256]; 5];

pub(super) struct Plane {
    pub w: usize,
    pub h: usize,
    pub data: Vec<i32>,
}

#[derive(Clone)]
pub(super) enum State {
    Range(Vec<[u8; 32]>),
    Rice(Vec<Vlc>),
}

impl State {
    pub(super) fn rice(contexts: usize) -> Self {
        Self::Rice(vec![Vlc { count: 1, error: 4, bias: 0, drift: 0 }; contexts])
    }
}

pub(super) struct Slice<'a> {
    pub depth: usize,
    pub rgb: bool,
    pub tables: &'a [&'a Tables],
    pub states: &'a mut [State],
}

fn bad(what: &str) -> crate::PErr {
    corrupt("invalid_bitstream", &format!("FFV1 line: {what}"))
}

fn signed(value: i32, bits: usize) -> i32 {
    let half = 1 << (bits - 1);
    (value & (half - 1)) - (value & half)
}

impl Plane {
    fn predict(&self, x: usize, y: usize, q: &Tables, signed16: bool) -> (i32, i32) {
        // The one-column left border is the first column delayed by one
        // row. Outside that border and above the slice samples are zero.
        let i = y * self.w + x;
        let t = if y == 0 { 0 } else { self.data[i-self.w] };
        let tt = if y < 2 { 0 } else { self.data[i-2*self.w] };
        let tr = if y == 0 || x+1 == self.w { t } else { self.data[i-self.w+1] };
        let tl = if x == 0 { tt } else if y == 0 { 0 } else { self.data[i-self.w-1] };
        let l = if x == 0 { t } else { self.data[i-1] };
        let ll = if x >= 2 { self.data[i-2] } else if x == 1 && y > 0 { self.data[i-self.w-1] } else { 0 };
        // Table sets have already been scaled and bounded by the header parser.
        let ctx = q[0][(l-tl) as u8 as usize] + q[1][(tl-t) as u8 as usize]
            + q[2][(t-tr) as u8 as usize] + q[3][(ll-l) as u8 as usize]
            + q[4][(tt-t) as u8 as usize];
        // Only the median calculation has the signed 16-bit exception (§3.3.1).
        let [l,t,tl] = [l,t,tl].map(|v| if signed16 { i32::from(v as i16) } else { v });
        let median = (l+t-tl).clamp(l.min(t),l.max(t));
        (median,ctx)
    }
}

// Chroma planes share adaptive states. The alpha index is two even
// for a gray+alpha image, which has no chroma planes.
fn lines(rgb: bool, planes: &[Plane]) -> R<impl Iterator<Item = (usize,usize,usize)>> {
    if planes.is_empty() || planes.len() > 4 || rgb && planes.len() < 3 {
        return Err(bad("invalid plane count"));
    }
    let mut heights = [0; 4];
    let n = planes.len();
    for (i, p) in planes.iter().enumerate() {
        if p.w == 0 || p.h == 0 || p.w.checked_mul(p.h) != Some(p.data.len())
            || rgb && (p.w != planes[0].w || p.h != planes[0].h) {
            return Err(bad("plane dimensions do not match slice samples"));
        }
        heights[i] = p.h;
    }
    let count = if rgb { heights[0] } else { n };
    Ok((0..count).flat_map(move |i| {
        let inner = if rgb { n } else { heights[i] };
        (0..inner).map(move |j| {
            let (p,y) = if rgb { (j,i) } else { (i,j) };
            let model = if p == 0 { 0 } else if n == 2 || p == 3 { 2 } else { 1 };
            (p,y,model)
        })
    }))
}

impl Slice<'_> {
    fn model(&mut self, index: usize) -> R<(&Tables, &mut State)> {
        let q = self.tables.get(index).ok_or_else(|| bad("missing quantization table set"))?;
        let state = self.states.get_mut(index).ok_or_else(|| bad("missing adaptive state"))?;
        Ok((*q,state))
    }

    pub(super) fn decode_range(&mut self, reader: &mut Reader<'_>, planes: &mut [Plane]) -> R<()> {
        let bits = self.depth + usize::from(self.rgb);
        let signed16 = self.depth == 16 && !self.rgb;
        let mask = (1 << bits) - 1;
        for (p,y,model) in lines(self.rgb, planes)? {
            let (q,State::Range(states)) = self.model(model)? else { return Err(bad("expected range state")); };
            let plane = &mut planes[p];
            for x in 0..plane.w {
                let (pred,ctx) = plane.predict(x,y,q,signed16);
                let state = states.get_mut(ctx.unsigned_abs() as usize).ok_or_else(|| bad("range context index"))?;
                let diff = reader.symbol(state,true)?;
                if signed(diff,bits) != diff { return Err(bad("range difference exceeds sample depth")); }
                let sample = if ctx < 0 { pred-diff } else { pred+diff };
                plane.data[y*plane.w+x] = sample & mask;
            }
        }
        Ok(())
    }

    pub(super) fn encode_range(&mut self, writer: &mut Writer, planes: &[Plane]) -> R<()> {
        let bits = self.depth + usize::from(self.rgb);
        let signed16 = self.depth == 16 && !self.rgb;
        for (p,y,model) in lines(self.rgb, planes)? {
            let (q,State::Range(states)) = self.model(model)? else { return Err(bad("expected range state")); };
            let plane = &planes[p];
            for x in 0..plane.w {
                let (pred,ctx) = plane.predict(x,y,q,signed16);
                let state = states.get_mut(ctx.unsigned_abs() as usize).ok_or_else(|| bad("range context index"))?;
                let diff = plane.data[y*plane.w+x] - pred;
                writer.symbol(state,true,signed(if ctx < 0 { -diff } else { diff },bits));
            }
        }
        Ok(())
    }

    pub(super) fn decode_rice(&mut self, data: &[u8], planes: &mut [Plane]) -> R<usize> {
        let bits = self.depth + usize::from(self.rgb);
        let mask = (1 << bits) - 1;
        let mut stream = Bits { data, pos: 0 };
        // Interpret the §3.8.2.2.1 reset at the start of each traversal
        // in §4.7. YCbCr visits one complete plane at a time. In RGB,
        // FFmpeg 9.1 uses one run index across all interleaved lines.
        let mut index = 0;
        for (p,y,model) in lines(self.rgb, planes)? {
            if !self.rgb && y == 0 { index = 0; }
            let (q,State::Rice(states)) = self.model(model)? else { return Err(bad("expected Rice state")); };
            let plane = &mut planes[p];
            let mut end = None;
            for x in 0..plane.w {
                let (pred,ctx) = plane.predict(x,y,q,false);
                if ctx == 0 && end.is_none() {
                    end = Some(x + stream.run(&mut index,plane.w-x)?);
                }
                let diff = if end.is_some_and(|limit| x < limit) {
                    0
                } else {
                    let state = states.get_mut(ctx.unsigned_abs() as usize).ok_or_else(|| bad("Rice context index"))?;
                    let value = state.read(&mut stream,bits)?;
                    // The first difference after a run cannot be zero.
                    if end.take().is_some() && value >= 0 { value+1 } else { value }
                };
                let sample = if ctx < 0 { pred-diff } else { pred+diff };
                plane.data[y*plane.w+x] = sample & mask;
            }
        }
        let padding = (8-stream.pos%8)%8;
        if stream.read(padding)? != 0 { return Err(bad("nonzero Golomb Rice padding")); }
        Ok(stream.pos / 8)
    }
}

// Run lengths in §3.8.2.2.1, expressed as exponents.
const RUN: [usize; 41] = [
    0,0,0,0, 1,1,1,1, 2,2,2,2, 3,3,3,3, 4,4,5,5,6,6,7,7,
    8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,
];

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn read(&mut self, n: usize) -> R<i32> {
        let mut value = 0;
        for _ in 0..n {
            let byte = self.data.get(self.pos/8).ok_or_else(|| bad("truncated Golomb Rice data"))?;
            value = (value << 1) | i32::from(byte >> (7-self.pos%8) & 1);
            self.pos += 1;
        }
        Ok(value)
    }

    fn run(&mut self, index: &mut usize, width: usize) -> R<usize> {
        let mut remaining = width;
        while remaining != 0 {
            let log = *RUN.get(*index).ok_or_else(|| bad("run index exceeds table"))?;
            if self.read(1)? == 0 {
                let tail = self.read(log)? as usize;
                if tail > remaining { return Err(bad("run suffix exceeds line")); }
                *index = index.saturating_sub(1);
                return Ok(width-remaining+tail);
            }
            let group = 1 << log;
            if group > remaining { break; }
            remaining -= group;
            *index += 1;
        }
        Ok(width)
    }

    fn symbol(&mut self, k: usize, bits: usize) -> R<i32> {
        let mut prefix = 0;
        while prefix < 12 && self.read(1)? == 0 { prefix += 1; }
        let value = if prefix == 12 {
            let v = self.read(bits)? + 11;
            if v >> k < 12 { return Err(bad("unnecessary Rice escape")); }
            v
        } else {
            (prefix << k) + self.read(k)?
        };
        Ok((value >> 1) ^ -(value & 1))
    }
}

#[derive(Clone)]
pub(super) struct Vlc {
    count: i32,
    error: i64,
    drift: i32,
    bias: i32,
}

impl Vlc {
    fn k(&self) -> R<usize> {
        let mut scaled = i64::from(self.count);
        let mut k = 0;
        while scaled < self.error {
            // A 12-way prefix and 26 suffix bits fit a signed 32-bit
            // temporary, well beyond the largest 17-bit coded sample.
            if k == 26 { return Err(bad("Rice parameter exceeds arithmetic range")); }
            scaled *= 2;
            k += 1;
        }
        Ok(k)
    }

    fn update(&mut self, value: i32) {
        self.error += i64::from(value.abs());
        self.drift += value;
        if self.count == 128 {
            self.count >>= 1;
            self.drift >>= 1;
            self.error >>= 1;
        }
        self.count += 1;
        if self.drift <= -self.count {
            self.bias = (self.bias-1).max(-128);
            self.drift = (self.drift+self.count).max(1-self.count);
        } else if self.drift > 0 {
            self.bias = (self.bias+1).min(127);
            self.drift = (self.drift-self.count).min(0);
        }
    }

    fn read(&mut self, stream: &mut Bits<'_>, bits: usize) -> R<i32> {
        let mut v = stream.symbol(self.k()?,bits)?;
        if 2*self.drift < -self.count { v = -1-v; }
        let diff = signed(v+self.bias,bits);
        self.update(v);
        Ok(diff)
    }
}

#[derive(Default)]
struct Output {
    data: Vec<u8>,
    used: usize,
}

impl Output {
    fn put(&mut self, value: usize, bits: usize) {
        for shift in (0..bits).rev() {
            if self.used == 0 { self.data.push(0); }
            let last = self.data.len()-1;
            self.data[last] |= ((value >> shift & 1) as u8) << (7-self.used);
            self.used = (self.used+1) % 8;
        }
    }

    fn run(&mut self, index: &mut usize, mut length: usize, at_end: bool) -> R<()> {
        loop {
            if at_end && length == 0 { return Ok(()); }
            let log = *RUN.get(*index).ok_or_else(|| bad("run index exceeds table"))?;
            let group = 1 << log;
            if length < group {
                // A partial group cut short by the end of a line is
                // signalled with a single one and keeps its current index.
                if at_end {
                    self.put(1,1);
                } else {
                    self.put(length,log+1);
                    *index = index.saturating_sub(1);
                }
                return Ok(());
            }
            self.put(1,1);
            *index += 1;
            length -= group;
        }
    }
}

impl Vlc {
    fn write(&mut self, stream: &mut Output, diff: i32, bits: usize) -> R<()> {
        let k = self.k()?;
        let v = signed(diff-self.bias,bits);
        let code = if 2*self.drift < -self.count { -1-v } else { v };
        let value = ((code << 1) ^ (code >> 31)) as usize;
        let prefix = value >> k;
        if prefix < 12 {
            stream.put(1,prefix+1);
            stream.put(value,k);
        } else {
            stream.put(value-11,12+bits);
        }
        self.update(v);
        Ok(())
    }
}

impl Slice<'_> {
    pub(super) fn encode_rice(&mut self, planes: &[Plane]) -> R<Vec<u8>> {
        let bits = self.depth + usize::from(self.rgb);
        let mut stream = Output::default();
        let mut index = 0;
        for (p,y,model) in lines(self.rgb, planes)? {
            if !self.rgb && y == 0 { index = 0; }
            let (q,State::Rice(states)) = self.model(model)? else { return Err(bad("expected Rice state")); };
            let plane = &planes[p];
            let mut run = None;
            for x in 0..plane.w {
                let (pred,ctx) = plane.predict(x,y,q,false);
                let value = plane.data[y*plane.w+x] - pred;
                let mut diff = signed(if ctx < 0 { -value } else { value },bits);
                if ctx == 0 && run.is_none() { run = Some(x); }
                if let Some(start) = run {
                    if diff == 0 { continue; }
                    stream.run(&mut index,x-start,false)?;
                    run = None;
                    if diff > 0 { diff -= 1; }
                }
                let state = states.get_mut(ctx.unsigned_abs() as usize).ok_or_else(|| bad("Rice context index"))?;
                state.write(&mut stream,diff,bits)?;
            }
            if let Some(start) = run {
                stream.run(&mut index,plane.w-start,true)?;
            }
        }
        Ok(stream.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borders_and_context_order() {
        let p = Plane { w: 3, h: 3, data: vec![1,5,9, 2,3,4, 6,7,8] };
        let q = std::array::from_fn(|j| std::array::from_fn(|k| i32::from(k as i8)*10i32.pow(j as u32)));
        // At (0,2), the differences in Figure 5 are 1,-1,-1,-2,-1.
        assert_eq!(p.predict(0,2,&q,false), (2,-12109));
        assert_eq!(p.predict(1,2,&q,false), (6,15894));
        assert_eq!(p.predict(2,1,&q,false), (7,-91042));
        let p = Plane { w: 2, h: 2, data: vec![32767,0,32768,0] };
        assert_eq!(p.predict(1,1,&q,false).0, 1);
        assert_eq!(p.predict(1,1,&q,true).0, -32768);
    }

    #[test]
    fn plane_order_and_alpha_model() {
        let planes: [_;4] = std::array::from_fn(|_| Plane { w: 1, h: 2, data: vec![0;2] });
        assert_eq!(lines(false,&planes[..2]).unwrap().collect::<Vec<_>>(),
            [(0,0,0),(0,1,0),(1,0,2),(1,1,2)]);
        assert_eq!(lines(true,&planes).unwrap().collect::<Vec<_>>(),
            [(0,0,0),(1,0,1),(2,0,1),(3,0,2),(0,1,0),(1,1,1),(2,1,1),(3,1,2)]);
    }

    #[test]
    fn rice_prefix_run_and_padding() {
        // Twelve zeroes followed by 128 encodes unsigned 139, signed -70.
        let mut bits = Bits { data: &[0,8,0], pos: 0 };
        assert_eq!(bits.symbol(0,8).unwrap(), -70);
        assert!(Bits { data: &[0;3], pos: 0 }.symbol(0,8).is_err());
        // With one suffix bit the run can consume the last sample.
        let mut index = 4;
        let mut bits = Bits { data: &[0x40], pos: 0 };
        assert_eq!(bits.run(&mut index,1).unwrap(), 1);
        assert_eq!(index,3);
        let tables = [&[[0;256];5]];
        let mut states = [State::rice(1)];
        let mut slice = Slice { depth: 8, rgb: false, tables: &tables, states: &mut states };
        let zero = Plane { w: 5, h: 1, data: vec![0;5] };
        // Four one-sample groups and a final partial two-sample group.
        assert_eq!(slice.encode_rice(&[zero]).unwrap(), [0xf8]);
        let mut one = [Plane { w: 1, h: 1, data: vec![1] }];
        // Zero-length run, interruption +1 coded as zero with k=2.
        assert_eq!(slice.encode_rice(&one).unwrap(), [0x40]);
        assert!(slice.decode_rice(&[],&mut one).is_err());
        assert!(slice.decode_rice(&[0x81],&mut one).is_err());
    }

    #[test]
    fn rice_run_index_follows_traversal() {
        let q = [[0;256];5];
        let tables = [&q;2];
        let mut states = [State::rice(1),State::rice(1)];
        let mut planes: [_;3] = std::array::from_fn(|_| Plane { w: 4, h: 1, data: vec![0;4] });
        let mut slice = Slice { depth: 8, rgb: true, tables: &tables, states: &mut states };
        // Four single-sample groups in Y, then two pairs in each
        // interleaved chroma line. Separate traversals need twelve bits.
        assert_eq!(slice.encode_rice(&planes).unwrap(), [0xff]);
        assert_eq!(slice.decode_rice(&[0xff],&mut planes).unwrap(), 1);
        slice.rgb = false;
        assert_eq!(slice.encode_rice(&planes).unwrap(), [0xff,0xf0]);
        assert!(slice.decode_rice(&[0xff],&mut planes).is_err());
    }

    #[test]
    fn adaptive_rice_round_trip() {
        let q = std::array::from_fn(|j| std::array::from_fn(|k| i32::from(k as i8).signum()*3i32.pow(j as u32)));
        let tables = [&q;3];
        for (depth,rgb) in [(8,false),(10,false),(16,false),(8,true),(16,true)] {
            let mut enc = [();3].map(|_| State::rice(122));
            let mut dec = enc.clone();
            let mask = (1 << (depth+usize::from(rgb))) - 1;
            for frame in 0..2 {
                let input: [_;4] = std::array::from_fn(|p| Plane {
                    w: 41, h: 27, data: (0..41*27).map(|i| {
                        if i % 41 < 10 { 0 } else { (i*937 + p as i32*5 + frame*17) & mask }
                    }).collect(),
                });
                let data = Slice { depth, rgb, tables: &tables, states: &mut enc }.encode_rice(&input).unwrap();
                let mut out: [_;4] = std::array::from_fn(|_| Plane { w: 41, h: 27, data: vec![0;41*27] });
                let used = Slice { depth, rgb, tables: &tables, states: &mut dec }.decode_rice(&data,&mut out).unwrap();
                assert_eq!(used,data.len());
                for (got,expected) in out.iter().zip(input) {
                    assert_eq!(got.data,expected.data);
                }
            }
        }
    }

    #[test]
    fn range_context_sign_and_rgb_precision() {
        let q = std::array::from_fn(|j| std::array::from_fn(|k| i32::from(k as i8).signum()*3i32.pow(j as u32)));
        let tables = [&q;3];
        let mut enc = [();3].map(|_| State::Range(vec![[128;32];122]));
        let mut dec = enc.clone();
        let input: [_;3] = std::array::from_fn(|p| Plane {
            w: 9, h: 20, data: (0..180).map(|i| (i*53991 + p as i32*333) & 131071).collect(),
        });
        let mut writer = Writer::new();
        Slice { depth: 16, rgb: true, tables: &tables, states: &mut enc }.encode_range(&mut writer,&input).unwrap();
        let coded = writer.finish(true);
        let mut reader = Reader::new(&coded).unwrap();
        let mut out: [_;3] = std::array::from_fn(|_| Plane { w: 9, h: 20, data: vec![0;180] });
        Slice { depth: 16, rgb: true, tables: &tables, states: &mut dec }.decode_range(&mut reader,&mut out).unwrap();
        for (got,expected) in out.iter().zip(input) {
            assert_eq!(got.data,expected.data);
        }
    }
}
