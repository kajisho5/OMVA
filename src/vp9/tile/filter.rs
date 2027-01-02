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

    fn apply(self, data: &mut [u16], q: usize, step: usize, wide: usize) {
        let p0 = data[q-step] as i32;
        let q0 = data[q] as i32;
        let p1 = data[q-step*2] as i32;
        let q1 = data[q+step] as i32;
        if 2*(p0-q0).abs()+(p1-q1).abs()/2 > self.across { return; }
        let diff = (p1-p0).abs().max((q1-q0).abs());
        if diff > self.adjacent { return; }
        let mut flat = wide != 0 && diff <= self.unit;
        for i in 2..4 {
            let a = data[q-(i+1)*step] as i32;
            let b = data[q+i*step] as i32;
            if (a-data[q-i*step] as i32).abs() > self.adjacent ||
                (b-data[q+(i-1)*step] as i32).abs() > self.adjacent { return; }
            flat &= (a-p0).abs() <= self.unit && (b-q0).abs() <= self.unit;
        }
        if flat {
            let full = wide == 2 && (4..8).all(|i| {
                (data[q-(i+1)*step] as i32-p0).abs() <= self.unit &&
                    (data[q+i*step] as i32-q0).abs() <= self.unit
            });
            smooth(data,q,step,if full { 8 } else { 4 });
            return;
        }
        let hev = diff > self.variance;
        let mid = self.unit*128;
        let signed = |x:i32| x.clamp(-mid,mid-1);
        let sample = |x:i32| x.clamp(0,2*mid-1) as u16;
        let outer = if hev { signed(p1-q1) } else { 0 };
        let f = signed(outer+3*(q0-p0));
        let a = signed(f+4) >> 3;
        let b = signed(f+3) >> 3;
        data[q] = sample(q0-a);
        data[q-step] = sample(p0+b);
        if !hev {
            let half = (a+1) >> 1;
            data[q+step] = sample(q1-half);
            data[q-step*2] = sample(p1+half);
        }
    }
}

fn smooth(data: &mut [u16], q: usize, step: usize, radius: usize) {
    let mut original = [0i32;16];
    let n = 2*radius;
    let first = q-radius*step;
    for i in 0..n { original[i] = data[first+i*step] as i32; }
    // The center has double weight. Slide the uniform part of
    // the sum over the original samples with endpoint replication.
    let mut sum = original[0]*(radius as i32-2)+original[..=radius].iter().sum::<i32>();
    for i in 1..n-1 {
        data[first+i*step] = ((sum+original[i]+radius as i32)/n as i32) as u16;
        sum += original[(i+radius).min(n-1)]-original[(i+1).saturating_sub(radius)];
    }
}

impl Picture {
    pub(super) fn filter(&mut self, h: &Header) {
        let levels: [Limits;64] = std::array::from_fn(|i| Limits::new(h,i/8,(i/2)%4,i%2));
        for row in (0..self.rows).step_by(8) {
            for col in (0..self.cols).step_by(8) {
                for (p,plane) in self.planes.iter_mut().enumerate() {
                    let (sx,sy) = shifts(h,p);
                    for vertical in [true,false] {
                        let (sub,along,step) = if vertical { (sx,sy,1) } else { (sy,sx,plane.stride) };
                        for edge in 0..16 >> sub {
                            // All eight samples use the same block metadata,
                            // including the odd-column chroma exception.
                            for i in (0..64 >> along).step_by(8) {
                                let (dx,dy) = if vertical { (edge*4,i) } else { (i,edge*4) };
                                let x = col*8+(dx << sx);
                                let y = row*8+(dy << sy);
                                if x >= self.cols*8 || y >= self.rows*8 || (if vertical { x } else { y }) == 0 {
                                    continue;
                                }
                                let r = (y >> (3+sy)) << sy;
                                let c = (x >> (3+sx)) << sx;
                                let b = &self.info[r*self.stride+c];
                                let mode = matches!(b.sub[3],10|11|13) as usize;
                                let limits = levels[b.segment*8+2*b.refs[0] as usize+mode];
                                if limits.level == 0 { continue; }
                                let tx = b.tx.min(MAX_TXSIZE_LOOKUP[SS_SIZE_LOOKUP[b.size.max(3)][sx][sy]]);
                                let size = if sub == 0 { b.size } else { b.size.max(6) };
                                let block = if vertical { x%(8*NUM_8X8_BLOCKS_WIDE_LOOKUP[size]) == 0 }
                                    else { y%(8*NUM_8X8_BLOCKS_HIGH_LOOKUP[size]) == 0 };
                                let partial = !vertical && sx == 1 && self.cols%2 == 1 && edge%2 == 1 && x+8 >= self.cols*8;
                                if !block && (b.skip && b.refs[0] != 0 || edge%(1 << tx) != 0 || partial) { continue; }
                                let mut wide = tx.min(2).max((edge%8 == 0) as usize);
                                if sub == 1 && (if vertical { x/8+1 == self.cols } else { y/8+1 == self.rows }) {
                                    wide = wide.min(1);
                                }
                                let q = (y >> sy)*plane.stride+(x >> sx);
                                let (inc,len) = if vertical { (plane.stride,plane.height-(y >> sy)) }
                                    else { (1,plane.width-(x >> sx)) };
                                for j in 0..len.min(8) {
                                    limits.apply(&mut plane.data,q+j*inc,step,wide);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn step_response() {
    let l = Limits { level:16,adjacent:16,across:52,variance:1,unit:1 };
    let mut line = [100;16];
    line[8..].fill(108);
    let mut values = line;
    l.apply(&mut values,8,1,0);
    assert_eq!(&values[6..10],&[102,103,105,106]);
    values = line;
    l.apply(&mut values,8,1,1);
    assert_eq!(&values[4..12],&[100,101,102,103,105,106,107,108]);
    values = line;
    l.apply(&mut values,8,1,2);
    assert_eq!(&values[1..8],&[101,101,102,102,103,103,104]);
    values = line;
    values[8..].fill(124);
    let old = values;
    l.apply(&mut values,8,1,2);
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
