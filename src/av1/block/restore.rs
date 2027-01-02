//! Restoration-unit syntax (§5.11) and stripe filtering (§7.17).
use super::*;

const EPS: [[i32;2];16] = [
    [12,4],[15,6],[18,8],[21,9],[24,10],[29,11],[36,12],[45,13],
    [56,14],[68,15],[0,5],[0,8],[0,11],[0,14],[30,0],[75,0],
];

#[derive(Default,Clone,Copy)]
pub(super) enum Unit {
    #[default]
    None,
    Wiener([[i32;3];2]),
    Guided(usize,[i32;2]),
}

pub(super) struct Previous {
    taps: [[[i32;3];2];3],
    weights: [[i32;2];3],
}

impl Default for Previous {
    fn default() -> Self { Self { taps:[[[3,-7,15];2];3],weights:[[-32,31];3] } }
}

fn delta(r: &mut Symbols, low: i32, size: i32, k: u32, reference: i32) -> R<i32> {
    let mut base = 0;
    let mut i = 0u32;
    let code = loop {
        let bits = k+i.saturating_sub(1);
        let span = 1 << bits;
        if size-base <= 3*span {
            let n = size-base;
            let w = n.ilog2();
            let m = (2 << w)-n;
            let v = r.literal(w)? as i32;
            break base+if v < m { v } else { 2*v-m+r.bit()? as i32 };
        }
        if !r.bit()? { break base+r.literal(bits)? as i32; }
        base += span;
        i += 1;
    };
    let center = reference-low;
    Ok(low+if 2*center <= size { params::recenter(center,code) }
        else { size-1-params::recenter(size-1-center,code) })
}

fn units(n: usize, size: usize) -> usize { ((n+size/2)/size).max(1) }

impl<T: Sample> Tile<'_, T> {
    fn unit(&mut self, p: usize, kind: u32) -> R<Unit> {
        let r = &mut self.r;
        let typ = match kind {
            1 => r.read(&mut self.c.restoration_type)?,
            2 => r.read(&mut self.c.use_wiener)?,
            3 => r.read(&mut self.c.use_sgrproj)?*2,
            _ => 0,
        };
        if typ == 1 {
            let taps = &mut self.previous.taps[p];
            for t in taps.iter_mut() {
                t[0] = if p == 0 { delta(r,-5,16,1,t[0])? } else { 0 };
                t[1] = delta(r,-23,32,2,t[1])?;
                t[2] = delta(r,-17,64,3,t[2])?;
            }
            Ok(Unit::Wiener(*taps))
        } else if typ == 2 {
            let set = r.literal(4)? as usize;
            let w = &mut self.previous.weights[p];
            w[0] = if EPS[set][0] == 0 { 0 } else { delta(r,-96,128,4,w[0])? };
            w[1] = if EPS[set][1] == 0 { (128-w[0]).clamp(-32,95) } else { delta(r,-32,128,4,w[1])? };
            Ok(Unit::Guided(set,*w))
        } else { Ok(Unit::None) }
    }

    pub(super) fn restoration(&mut self, x: usize, y: usize) -> R<()> {
        let sb = self.s.sb as usize;
        for p in 0..self.frame.planes.len() {
            let kind = self.h.params.restoration[p];
            if kind == 0 { continue; }
            let size = self.h.params.unit[p] as usize;
            let plane = &self.frame.planes[p];
            let (sx,sy) = (plane.sx,plane.sy);
            let cols = units((self.h.up as usize).div_ceil(1 << sx),size);
            let rows = units((self.h.height as usize).div_ceil(1 << sy),size);
            let col = |v: usize| ((v >> sx)*self.h.denom as usize).div_ceil(8*size);
            for j in (y >> sy).div_ceil(size)..((y+sb) >> sy).div_ceil(size).min(rows) {
                for i in col(x)..col(x+sb).min(cols) {
                    let u = self.unit(p,kind)?;
                    let pos = j*cols+i;
                    grow(&mut self.frame.restoration[p],pos+1,Unit::None)?;
                    self.frame.restoration[p][pos] = u;
                }
            }
        }
        Ok(())
    }
}

struct Stripe<'a, T> {
    raw: &'a [T],
    enhanced: &'a [T],
    width: usize,
    height: usize,
    depth: u32,
    start: i32,
    end: i32,
}

impl<T: Sample> Stripe<'_, T> {
    fn sample(&self, x: i32, y: i32) -> i32 {
        let x = x.clamp(0,self.width as i32-1) as usize;
        let y = y.clamp(0,self.height as i32-1);
        let (src,j) = if y < self.start { (self.raw,y.max(self.start-2)) }
            else if y >= self.end { (self.raw,y.min(self.end+1)) }
            else { (self.enhanced,y) };
        src[j as usize*self.width+x].word() as i32
    }

    fn wiener(&self, out: &mut [T], x: usize, w: usize, taps: [[i32;3];2]) {
        let [vertical,horizontal] = taps.map(|[a,b,c]| [a,b,c,128-2*(a+b+c),c,b,a]);
        let bits = if self.depth == 12 { 5 } else { 3 };
        let offset = 1 << (self.depth+6-bits);
        let y = self.start.max(0) as usize;
        let h = (self.end as usize).min(self.height)-y;
        let mut tmp = vec![0;w*(h+6)];
        for i in 0..h+6 {
            for j in 0..w {
                let mut sum = 1 << (bits-1);
                for (k,t) in horizontal.iter().enumerate() {
                    sum += t*self.sample((x+j+k) as i32-3,(y+i) as i32-3);
                }
                tmp[i*w+j] = (sum >> bits).clamp(-offset,3*offset-1);
            }
        }
        for i in 0..h {
            for j in 0..w {
                let mut sum = 1 << (13-bits);
                for k in 0..7 { sum += vertical[k]*tmp[(i+k)*w+j]; }
                out[(y+i)*self.width+x+j] = T::clipped((sum >> (14-bits)).clamp(0,(1 << self.depth)-1) as u16);
            }
        }
    }

    fn guided(&self, out: &mut [T], x: usize, w: usize, set: usize, weights: [i32;2]) {
        let y = self.start.max(0) as usize;
        let h = (self.end as usize).min(self.height)-y;
        let mut pred = vec![0;w*h];
        for (pass,&eps) in EPS[set].iter().enumerate() {
            if eps == 0 { continue; }
            let radius = 2-pass as i32;
            let n = i64::from(2*radius+1).pow(2);
            let denom = n*n*eps as i64;
            let scale = ((1 << 20)+denom/2)/denom;
            let shift = self.depth-8;
            let weight = if pass == 0 { weights[0] } else { 128-weights[0]-weights[1] };
            let mut ab = vec![(0,0);(w+2)*(h+2)];
            for i in (0..h+2).step_by(2-pass) {
                // Sum each column once. Keep the previous columns until
                // they leave the 3x3 or 5x5 variance window.
                let diameter = (2*radius+1) as usize;
                let mut columns = [(0i64,0i64); 5];
                let (mut sum,mut sq) = (0i64,0i64);
                for col in 0..w+1+diameter {
                    let mut pair = (0i64,0i64);
                    for dy in -radius..=radius {
                        let v = self.sample((x+col) as i32-1-radius,(y+i) as i32-1+dy) as i64;
                        pair.0 += v;
                        pair.1 += v*v;
                    }
                    let old = std::mem::replace(&mut columns[col%diameter],pair);
                    sum += pair.0-old.0;
                    sq += pair.1-old.1;
                    if col+1 < diameter { continue; }
                    let j = col+1-diameter;
                    let round = |v: i64,b: u32| (v+((1i64 << b) >> 1)) >> b;
                    let var = (n*round(sq,shift*2)-round(sum,shift).pow(2)).max(0);
                    let z = round(var*scale,20);
                    let a = if z == 0 { 1 } else if z >= 255 { 256 } else { (z*256+z/2)/(z+1) };
                    let b = round((256-a)*sum*((4096+n/2)/n),12);
                    ab[i*(w+2)+j] = (a as i32,b as i32);
                }
            }
            for i in 0..h {
                let bits = if pass == 0 && i%2 == 1 { 8 } else { 9 };
                for j in 0..w {
                    let orig = self.enhanced[(y+i)*self.width+x+j].word() as i32;
                    let mut sum = 1 << (bits-1);
                    for dy in 0..3 {
                        if pass == 0 && (i+dy)%2 != 0 { continue; }
                        for dx in 0..3 {
                            let k = if pass == 0 { 5+(dx == 1) as i32 } else { 3+(dx == 1 || dy == 1) as i32 };
                            let (a,b) = ab[(i+dy)*(w+2)+j+dx];
                            sum += k*(a*orig+b);
                        }
                    }
                    pred[i*w+j] += weight*((sum >> bits)-16*orig);
                }
            }
        }
        for i in 0..h {
            for j in 0..w {
                let idx = (y+i)*self.width+x+j;
                let v = self.enhanced[idx].word() as i32+((pred[i*w+j]+1024) >> 11);
                out[idx] = T::clipped(v.clamp(0,(1 << self.depth)-1) as u16);
            }
        }
    }
}

impl<T: Sample> Data<T> {
    pub(super) fn finish(&mut self, h: &Header) -> R<Vec<Vec<T>>> {
        // The coefficient contexts and palettes are no longer needed. The block
        // grid is still needed for skip flags during directional enhancement.
        for p in &mut self.planes { p.cells = Vec::new(); }
        self.colors = Vec::new();
        let mut enhanced = (h.params.strengths != [[0;2];8]).then(|| self.enhance(h)).transpose()?;
        self.blocks = Vec::new();
        let mut result = Vec::new();
        for (i,p) in self.planes.iter_mut().enumerate() {
            let restore = h.params.restoration[i] != 0;
            let input = if h.denom == 8 && (!restore || enhanced.is_some()) {
                let mut v = std::mem::take(enhanced.as_mut().map_or(&mut p.data,|data| &mut data[i]));
                let width = h.width.div_ceil(1 << p.sx) as usize;
                let height = h.height.div_ceil(1 << p.sy) as usize;
                if width != p.stride {
                    for y in 1..height { v.copy_within(y*p.stride..y*p.stride+width,y*width); }
                }
                v.truncate(width*height);
                v
            } else { cdef::upscale(h,p,enhanced.as_ref().map_or(&p.data,|data| &data[i])) };
            if !restore {
                result.push(input);
                continue;
            }
            let width = (h.up as usize).div_ceil(1 << p.sx);
            let height = (h.height as usize).div_ceil(1 << p.sy);
            let size = h.params.unit[i] as usize;
            let (cols,rows) = (units(width,size),units(height,size));
            require(self.restoration[i].len() == rows*cols,"incomplete AV1 loop restoration map")?;
            let raw = cdef::upscale(h,p,&p.data);
            let mut out = input.clone();
            let step = 64 >> p.sy;
            for origin in (0..height+(8 >> p.sy)).step_by(step) {
                let start = origin as i32-(8 >> p.sy);
                let stripe = Stripe { raw:&raw,enhanced:&input,width,height,depth:h.format.depth,
                    start,end:start+step as i32 };
                for col in 0..cols {
                    let x = col*size;
                    let w = if col+1 < cols { size } else { width-x };
                    let row = (origin/size).min(rows-1);
                    match self.restoration[i][row*cols+col] {
                        Unit::None => {}
                        Unit::Wiener(taps) => stripe.wiener(&mut out,x,w,taps),
                        Unit::Guided(set,weights) => stripe.guided(&mut out,x,w,set,weights),
                    }
                }
            }
            result.push(out);
        }
        Ok(result)
    }
}

#[test]
fn stripe_sources() {
    let raw: Vec<u16> = (0..80).collect();
    let stripe = Stripe { raw:&raw,enhanced:&[101;80],width:1,height:80,depth:8,start:8,end:72 };
    assert_eq!(stripe.sample(0,5),6);
    assert_eq!(stripe.sample(0,7),7);
    assert_eq!(stripe.sample(0,8),101);
    assert_eq!(stripe.sample(-1,71),101);
    assert_eq!(stripe.sample(0,72),72);
    assert_eq!(stripe.sample(0,74),73);
}
