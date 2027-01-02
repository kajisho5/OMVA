//! Deblocking (§8.8). Both passes of one superblock precede the
//! vertical pass of the next one, including across tile boundaries.
use super::*;

#[derive(Clone,Copy)]
struct Limits {
    level: i32,
    adjacent: i32,
    across: i32,
    variance: i32,
    unit: i32,
}

impl Limits {
    fn new(h: &Header, seg: usize, reference: usize, mode: usize) -> Self {
        let mut level = h.level;
        if let Some(alt) = h.params.features[seg][1].filter(|_| h.segments) {
            level = (if h.params.absolute { alt } else { level+alt }).clamp(0,63);
        }
        if h.deltas {
            let d = h.params.deltas;
            let delta = d[reference]+if reference == 0 { 0 } else { d[4+mode] };
            level = (level+(delta << (h.level >> 5))).clamp(0,63);
        }
        let unit = 1 << (h.format.depth-8);
        let sharp = h.sharp as i32;
        let limit = if sharp == 0 { level.max(1) } else {
            (level >> (1+(sharp > 4) as u32)).clamp(1,9-sharp)
        };
        Self { level,adjacent:limit*unit,across:(2*(level+2)+limit)*unit,variance:(level >> 4)*unit,unit }
    }

}

// §8.8.5 permits parallel work along an edge. A vertical edge uses
// transposed squares so each lane still corresponds to one position
// along the edge. Masks hold all bits set for the selected pixels.
#[derive(Clone, Copy)]
struct Line([i16;8]);

// Narrow filter intermediates fit in signed 16 bits even before
// clamping (the largest sample difference is 4095). The wide filter
// uses all 16 bits and a logical right shift for the rounded mean.
impl Line {
    const ZERO: Self = Self([0;8]);

    #[inline(always)]
    fn splat(x: i32) -> Self { Self([x as i16;8]) }
    #[inline(always)]
    fn zip(self, b: Self, f: impl Fn(i16,i16)->i16) -> Self {
        let mut out = [0;8];
        for (i,x) in out.iter_mut().enumerate() { *x = f(self.0[i], b.0[i]); }
        Self(out)
    }
    #[inline(always)]
    fn max(self, b:Self)->Self { self.zip(b,i16::max) }
    #[inline(always)]
    fn min(self, b:Self)->Self { self.zip(b,i16::min) }
    #[inline(always)]
    fn diff(self, b:Self)->Self { self.zip(b,|x,y|x.wrapping_sub(y).wrapping_abs()) }
    #[inline(always)]
    fn above(self, b:Self)->Self { self.zip(b,|x,y|-i16::from(x>y)) }
    #[inline(always)]
    fn none(self)->bool { self.0 == [0;8] }
    #[inline(always)]
    fn select(self, yes: Self, no: Self)->Self { (yes & self) | (no & !self) }
}

impl std::ops::Add for Line {
    type Output = Self;
    #[inline(always)]
    fn add(self, b:Self)->Self { self.zip(b,i16::wrapping_add) }
}
impl std::ops::Sub for Line {
    type Output = Self;
    #[inline(always)]
    fn sub(self, b:Self)->Self { self.zip(b,i16::wrapping_sub) }
}
impl std::ops::BitAnd for Line {
    type Output = Self;
    #[inline(always)]
    fn bitand(self, b:Self)->Self { self.zip(b,|x,y|x & y) }
}
impl std::ops::BitOr for Line {
    type Output = Self;
    #[inline(always)]
    fn bitor(self, b:Self)->Self { self.zip(b,|x,y|x | y) }
}
impl std::ops::Not for Line {
    type Output = Self;
    #[inline(always)]
    fn not(self)->Self { Self(self.0.map(|x| !x)) }
}
impl std::ops::Shr<u32> for Line {
    type Output = Self;
    #[inline(always)]
    fn shr(self,b:u32)->Self { Self(self.0.map(|x| x >> b)) }
}

#[inline(always)]
fn load<T:Pixel>(samples: &[T]) -> Line {
    let row: &[T;8] = samples.first_chunk().unwrap();
    let mut line = Line::ZERO;
    for (x,&sample) in line.0.iter_mut().zip(row) { *x = sample.get() as i16; }
    line
}

#[inline(always)]
fn store<T:Pixel>(samples: &mut [T], row: Line) {
    let dst = samples.first_chunk_mut::<8>().unwrap();
    for (sample,x) in dst.iter_mut().zip(row.0) { *sample = T::put(i32::from(x)); }
}

#[inline(never)]
fn pairs<const N:usize>(a:&[Line;8]) -> [Line;8] {
    let mut b = [Line::ZERO;8];
    for i in 0..4 {
        for j in 0..8 {
            b[i].0[j] = a[i*2+j/N%2].0[j/(2*N)*N+j%N];
            b[i+4].0[j] = a[i*2+j/N%2].0[j/(2*N)*N+j%N+4];
        }
    }
    b
}

// Interleave adjacent rows, then groups of two and four rows.
fn transpose(a: [Line;8]) -> [Line;8] {
    let mut out = pairs::<4>(&pairs::<2>(&pairs::<1>(&a)));
    out.swap(1,4);
    out.swap(3,6);
    out
}

#[inline(never)]
fn read<T:Pixel>(data: &[T], stride: usize, vertical: bool) -> [Line;8] {
    let mut rows = [Line::ZERO;8];
    for i in 0..8 { rows[i] = load(&data[stride*i..]); }
    if vertical { transpose(rows) } else { rows }
}

#[inline(never)]
fn write<T:Pixel>(data: &mut [T], stride: usize, vertical: bool, rows: [Line;8]) {
    let rows = if vertical { transpose(rows) } else { rows };
    for (i,row) in rows.into_iter().enumerate() { store(&mut data[stride*i..],row); }
}

impl Limits {
    #[inline(never)]
    fn masks(self, src:&[Line;8],wide:usize) -> [Line;3] {
        let mut active = Line::ZERO;
        let mut high = Line::ZERO;
        let mut flat = Line::ZERO;
        for i in 0..8 {
            let [p3,p2,p1,p0,q0,q1,q2,q3] = [src[0].0[i],src[1].0[i],src[2].0[i],src[3].0[i],
                src[4].0[i],src[5].0[i],src[6].0[i],src[7].0[i]];
            let diff = |x:i16,y| x.wrapping_sub(y).wrapping_abs();
            let delta = diff(p1,p0).max(diff(q1,q0));
            let adjacent = delta.max(diff(p2,p1)).max(diff(q2,q1)).max(diff(p3,p2)).max(diff(q3,q2));
            let across = (diff(p0,q0) << 1).wrapping_add(diff(p1,q1) >> 1);
            let pass = (adjacent <= self.adjacent as i16) & (across <= self.across as i16);
            let span = delta.max(diff(p2,p0)).max(diff(p3,p0)).max(diff(q2,q0)).max(diff(q3,q0));
            high.0[i] = -i16::from(delta > self.variance as i16);
            active.0[i] = -i16::from(pass);
            flat.0[i] = -i16::from(pass & (wide != 0) & (span <= self.unit as i16));
        }
        [active,high,flat]
    }

    #[inline(never)]
    fn narrow(self, dst:&mut [Line;8],mask:Line,high:Line) {
        let [_,_,p1,p0,q0,q1,_,_] = *dst;
        let mid = self.unit*128;
        let signed = |x:Line| x.max(Line::splat(-mid)).min(Line::splat(mid-1));
        let sample = |x:Line| x.max(Line::ZERO).min(Line::splat(2*mid-1));
        let outer = high & signed(p1-q1);
        let f = signed(outer+(q0-p0)+(q0-p0)+(q0-p0)) & mask;
        let a = signed(f+Line::splat(4)) >> 3;
        let b = signed(f+Line::splat(3)) >> 3;
        let half = !high & ((a+Line::splat(1)) >> 1);
        dst[2] = sample(p1+half);
        dst[3] = sample(p0+b);
        dst[4] = sample(q0-a);
        dst[5] = sample(q1-half);
    }

    fn apply<T:Pixel>(self, data: &mut [T], q: usize, stride: usize, vertical: bool, wide: usize) {
        let step = if vertical { 1 } else { stride };
        let at = q-4*step;
        let src = read(&data[at..],stride,vertical);
        if wide != 2 && uniform(&src) { return; }
        let [mask,high,flat] = self.masks(&src,wide);
        if mask.none() { return; }
        let mut dst = src;
        if !(mask & !flat).none() {
            self.narrow(&mut dst,mask,high);
        }
        if !flat.none() {
            if wide == 2 {
                let start = q-8*step;
                let mut left = read(&data[start..],stride,vertical);
                let mut right = read(&data[q..],stride,vertical);
                let mut span = Line::ZERO;
                for j in 0..4 {
                    span = span.max(left[j].diff(src[3])).max(right[7-j].diff(src[4]));
                }
                if span.none() && uniform(&src) { return; }
                let full = flat & !span.above(Line::splat(self.unit));
                if !full.none() {
                    if !(flat & !full).none() { smooth(&src,&mut dst,flat); }
                    let mut src = [Line::ZERO;16];
                    src[..8].copy_from_slice(&left);
                    src[8..].copy_from_slice(&right);
                    let mut out = src;
                    out[4..12].copy_from_slice(&dst);
                    smooth(&src,&mut out,full);
                    left.copy_from_slice(&out[..8]);
                    right.copy_from_slice(&out[8..]);
                    write(&mut data[start..],stride,vertical,left);
                    write(&mut data[q..],stride,vertical,right);
                    return;
                }
            }
            smooth(&src,&mut dst,flat);
        }
        write(&mut data[at..],stride,vertical,dst);
    }
}

#[inline(always)]
fn uniform(src: &[Line;8])->bool {
    let mut same = true;
    for i in 1..8 { same &= src[i].0 == src[0].0; }
    same
}

#[inline(never)]
fn smooth<const N:usize>(src: &[Line;N], dst: &mut [Line;N], flat: Line) {
    // §8.8.5.3. Slide the sum over original samples, replicating the
    // endpoints. Even 16 taps plus rounding fit u16 (16*4095+8).
    let r = N/2;
    let mut sum = Line::splat(r as i32);
    for _ in 0..r-2 { sum = sum + src[0]; }
    for &line in &src[..=r] { sum = sum + line; }
    for k in 1..N-1 {
        let value = Line((sum+src[k]).0.map(|x| (x as u16 >> N.ilog2()) as i16));
        dst[k] = flat.select(value,dst[k]);
        sum = sum + src[(k+r).min(N-1)] - src[(k+1).saturating_sub(r)];
    }
}

/// At the bottom or right edge of a subsampled plane only four
/// lanes may be visible. Keep the padding out of both passes.
fn partial<T:Pixel>(l: Limits, data: &mut [T], q: usize, stride: usize, vertical: bool, wide: usize) {
    let (step,inc) = if vertical { (1,stride) } else { (stride,1) };
    let radius = if wide == 2 { 8 } else { 4 };
    let start = q-radius*step;
    let mut strip = [T::default();128];
    for k in 0..2*radius {
        for i in 0..4 { strip[8*k+i] = data[start+k*step+i*inc]; }
    }
    l.apply(&mut strip,8*radius,8,false,wide);
    for k in 1..2*radius-1 {
        for i in 0..4 { data[start+k*step+i*inc] = strip[8*k+i]; }
    }
}

#[derive(Clone,Copy,Default)]
struct Edge {
    at: usize,
    strength: u8,
    wide: u8,
    half: bool,
}

impl Edge {
    #[inline]
    fn run<T:Pixel>(self, plane: &mut Plane<T>, levels: &[Limits;64], vertical: bool) {
        let l = levels[self.strength as usize];
        if self.half {
            partial(l,&mut plane.data,self.at,plane.stride,vertical,self.wide as usize);
        } else {
            l.apply(&mut plane.data,self.at,plane.stride,vertical,self.wide as usize);
        }
    }
}

impl<T:Pixel> Picture<T> {
    pub(super) fn filter(&mut self, h: &Header) {
        for (p,plane) in self.planes.iter_mut().enumerate() {
            filter_plane(plane,h,p,&self.info,self.stride,self.cols,self.rows);
        }
    }
}

pub(super) fn filter_plane<T:Pixel>(plane:&mut Plane<T>, h:&Header, p:usize, info:&[Stored],
    stride:usize, cols:usize, rows:usize) {
    let levels: [Limits;64] = std::array::from_fn(|i| Limits::new(h,i/8,(i/2)%4,i%2));
    for row in (0..rows).step_by(8) {
        for col in (0..cols).step_by(8) {
            let (sx,sy) = shifts(h,p);
            let mut horizontal = [Edge::default();128];
            let mut n = 0;
            // Both passes use the metadata of the same 8x8
            // square. Rows of vertical edges are independent.
            // Queue horizontal edges in top-to-bottom order.
            for r in (row..(row+8).min(rows)).step_by(1 << sy) {
                let y = (r*8) >> sy;
                let bottom = y+4 == plane.height;
                for c in (col..(col+8).min(cols)).step_by(1 << sx) {
                    let x = (c*8) >> sx;
                    let right = x+4 == plane.width;
                    let b = &info[r*stride+c];
                    let mode = matches!(b.sub[3],10|11|13) as usize;
                    let strength = b.segment as usize*8+2*b.refs[0] as usize+mode;
                    if levels[strength].level == 0 { continue; }
                    let tx = (b.tx as usize).min(MAX_TXSIZE_LOOKUP[SS_SIZE_LOOKUP[(b.size as usize).max(3)][sx][sy]]);
                    let w = NUM_8X8_BLOCKS_WIDE_LOOKUP[if sx == 0 { b.size as usize } else { (b.size as usize).max(6) }];
                    let h = NUM_8X8_BLOCKS_HIGH_LOOKUP[if sy == 0 { b.size as usize } else { (b.size as usize).max(6) }];
                    let transform = !b.skip || b.refs[0] == 0;
                    let enabled = |pos:usize, block:usize, dimension:usize| pos != 0 &&
                        (block & (dimension-1) == 0 || transform && pos & ((4 << tx)-1) == 0);
                    let at = y*plane.stride+x;
                    let edge = |at,wide,half| Edge { at,strength:strength as u8,wide,half };
                    let width = |pos:usize, end:bool| tx.min(if end { 1 } else { 2 }).max((pos%32 == 0) as usize) as u8;
                    if enabled(x,c,w) {
                        edge(at,width(x,right),bottom).run(plane,&levels,true);
                    }
                    if enabled(y,r,h) {
                        horizontal[n] = edge(at,width(y,bottom),right);
                        n += 1;
                    }
                    if transform && tx == 0 {
                        if !right { edge(at+4,0,bottom).run(plane,&levels,true); }
                        // §8.8.2 step 11 also excludes odd horizontal
                        // edges in a final half-width chroma square.
                        if !right && !bottom {
                            horizontal[n] = edge(at+4*plane.stride,0,false);
                            n += 1;
                        }
                    }
                }
            }
            for e in &horizontal[..n] { e.run(plane,&levels,false); }
        }
    }
}
#[test]
fn step_response() {
    let l = Limits { level:16,adjacent:16,across:52,variance:1,unit:1 };
    let apply = |values:&mut [u16;16],wide| {
        let mut block = [[0;8];16];
        for i in 0..16 { block[i].fill(values[i]); }
        l.apply(block.as_flattened_mut(),64,8,false,wide);
        for i in 0..16 { values[i] = block[i][0]; }
    };
    let mut line = [100u16;16];
    line[8..].fill(108);
    let mut values = line;
    apply(&mut values,0);
    assert_eq!(&values[6..10],&[102,103,105,106]);
    values = line;
    apply(&mut values,1);
    assert_eq!(&values[4..12],&[100,101,102,103,105,106,107,108]);
    values = line;
    apply(&mut values,2);
    assert_eq!(&values[1..8],&[101,101,102,102,103,103,104]);
    values = line;
    values[8..].fill(124);
    let old = values;
    apply(&mut values,2);
    assert_eq!(values,old);
}

#[test]
fn levels_of_segments_stay_in_range_before_the_deltas() {
    let level = |absolute, level, alt, delta| {
        let mut h = Header { segments:true,deltas:true,level,..Header::default() };
        h.format.depth = 8;
        h.params.absolute = absolute;
        h.params.features[2][1] = Some(alt);
        h.params.deltas[1] = delta;
        Limits::new(&h,2,1,0).level
    };
    assert_eq!(level(false,40,50,-10),63-20);
    assert_eq!(level(false,20,-30,5),5);
    assert_eq!(level(false,20,10,0),30);
    assert_eq!(level(true,20,10,0),10);
}

#[test]
fn mixed_edges_match_the_scalar_equations() {
    // §8.8.5, with a direct sum for each wide output sample.
    fn reference(l:Limits, x:[i32;16], wide:usize) -> [i32;16] {
        let mut out = x;
        let diff = |j:usize| (x[j]-x[j+1]).abs();
        if 2*diff(7)+(x[6]-x[9]).abs()/2 > l.across ||
            (4..=6).chain(8..=10).any(|j| diff(j) > l.adjacent) { return out; }
        let flat = |n| (1..n).all(|j:usize| (x[7-j]-x[7]).abs() <= l.unit && (x[8+j]-x[8]).abs() <= l.unit);
        if wide > 0 && flat(4) {
            let r = if wide == 2 && flat(8) { 8 } else { 4 };
            for k in 9-r..7+r {
                let mut sum = x[k];
                for j in k+1..k+2*r { sum += x[j.clamp(8,7+2*r)-r]; }
                out[k] = (sum+r as i32)/(2*r as i32);
            }
        } else {
            let mid = 128*l.unit;
            let signed = |v:i32| v.clamp(-mid,mid-1);
            let hev = diff(6).max(diff(8)) > l.variance;
            let outer = if hev { signed(x[6]-x[9]) } else { 0 };
            let f = signed(outer+3*(x[8]-x[7]));
            let a = signed(f+4) >> 3;
            let b = signed(f+3) >> 3;
            let half = if hev { 0 } else { (a+1) >> 1 };
            for (j,change) in [half,b,-a,-half].into_iter().enumerate() {
                out[6+j] = signed(x[6+j]-mid+change)+mid;
            }
        }
        out
    }

    fn check<T:Pixel>(unit:i32) {
        let mut seed = 85u32;
        for case in 0..256 {
            let level = case%63+1;
            let l = Limits { level,adjacent:level*unit,across:(3*level+4)*unit,variance:(level>>4)*unit,unit };
            let mut src = [[0i32;16];8];
            let peak = unit*256-1;
            for (i,row) in src.iter_mut().enumerate() {
                for (k,x) in row.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let range = match i {
                        0 => 1,
                        1 | 2 => unit+1,
                        3 if (4..12).contains(&k) => 1,
                        4 | 5 => 4*unit,
                        6 => 25*unit,
                        _ => peak+1,
                    };
                    let base = match case%4 { 0 => 0, 1 => peak, _ => 128*unit };
                    let offset = if k < 8 { 0 } else { (case%63-31)*unit };
                    *x = (base+offset+((seed>>8) as i32%range-range/2)).clamp(0,peak);
                }
            }
            for wide in 0..3 {
                for vertical in [false,true] {
                    let mut actual = [T::default();128];
                    let index = |i,k| if vertical { i*16+k } else { k*8+i };
                    for (i,row) in src.iter().enumerate() {
                        for (k,&v) in row.iter().enumerate() { actual[index(i,k)] = T::put(v); }
                    }
                    if vertical { l.apply(&mut actual,8,16,true,wide); }
                    else { l.apply(&mut actual,64,8,false,wide); }
                    for (i,row) in src.into_iter().enumerate() {
                        let expected = reference(l,row,wide);
                        for (k,v) in expected.into_iter().enumerate() {
                            assert_eq!(actual[index(i,k)].get(),v,"case {case} lane {i} position {k}");
                        }
                    }
                }
            }
        }
    }
    check::<u8>(1);
    check::<u16>(4);
    check::<u16>(16);
}
