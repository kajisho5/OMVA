//! Partition recursion and reconstruction in tile order (§6.4).
use super::*;
use std::sync::Arc;

mod refs;
mod motion;
mod inter;
mod filter;

type Mv = [i32;2];
type Field = Vec<([u8;2],[Mv;2])>;

#[derive(Default,Clone)]
pub(super) struct Saved {
    frames: [Option<Arc<Frame>>;8],
    field: Option<Arc<Field>>,
    segments: Option<Arc<Vec<u8>>>,
    dimensions: (u32,u32),
}

impl Saved {
    fn get(&self, i: usize) -> R<&Frame> {
        self.frames[i].as_deref().ok_or_else(|| invalid(&format!("missing VP9 picture in slot {i}")))
    }

    pub fn redisplay(&self, index: u32, i: usize) -> R<Frame> {
        let mut frame = self.get(i)?.clone();
        frame.source_index = index;
        frame.random_access = false;
        Ok(frame)
    }

    fn update(&mut self, h: &Header, pic: &Picture, frame: &Frame) {
        if h.segments && h.update_map {
            self.segments = Some(Arc::new(pic.info.iter().map(|b| b.segment as u8).collect()));
        }
        self.dimensions = (h.width,h.height);
        self.field = if h.show && !h.intra {
            Some(Arc::new(pic.info.iter().map(|b| (b.refs,[b.mv[0][3],b.mv[1][3]])).collect()))
        } else { None };
        if h.refresh != 0 {
            let stored = Arc::new(frame.clone());
            for (i,slot) in self.frames.iter_mut().enumerate() {
                if h.refresh >> i & 1 != 0 { *slot = Some(stored.clone()); }
            }
        }
    }
}
use coef::Coefficients;
use defaults::*;
use symbol::{Bool,Model};
use tables::*;

pub(super) struct Plane {
    pub data: Vec<u16>,
    pub stride: usize,
    pub width: usize,
    pub height: usize,
    pub depth: u32,
    above: Vec<bool>,
    left: [bool;16],
}

impl Plane {
    pub fn new(width: usize, height: usize, depth: u32) -> Self {
        let stride = width.next_multiple_of(64);
        Self { data:Vec::new(),stride,width,height,depth,above:vec![false;stride/4],left:[false;16] }
    }

    fn residual(&mut self, r: &mut Bool, m: &mut Model, co: &Coefficients, x: usize, y: usize) -> R<bool> {
        let n = 4 << co.tx;
        let a = &self.above[x/4..(x+n).min(self.width)/4];
        let k = y/4%16;
        let l = &self.left[k..k+n.min(self.height-y)/4];
        let ctx = a.contains(&true) as usize+l.contains(&true) as usize;
        let mut values = [0;1024];
        let block = &mut values[..n*n];
        if !co.decode(r,m,ctx,block)? { return Ok(false); }
        transform::inverse(block,co.tx,co.kind,co.depth,co.lossless)?;
        for i in 0..n {
            let start = (y+i)*self.stride+x;
            for (s,v) in self.data[start..start+n].iter_mut().zip(&block[i*n..]) {
                *s = (*s as i32+v).clamp(0,(1 << self.depth)-1) as u16;
            }
        }
        Ok(true)
    }
}

#[derive(Clone,Copy,Default)]
struct Info {
    size: usize,
    segment: usize,
    skip: bool,
    tx: usize,
    sub: [usize;4],
    uv: usize,
    refs: [u8;2],
    mv: [[Mv;4];2],
    filter: usize,
    predicted: bool,
}

struct Picture {
    planes: [Plane;3],
    origin: usize,
    cols: usize,
    rows: usize,
    stride: usize,
    info: Vec<Info>,
}

fn shifts(h: &Header, p: usize) -> (usize,usize) {
    if p == 0 { (0,0) } else { (h.format.sub.0 as usize,h.format.sub.1 as usize) }
}

impl Picture {
    fn new(h: &Header) -> Self {
        Self::strip(h,0,h.width.div_ceil(8) as usize)
    }

    fn strip(h: &Header, origin: usize, cols: usize) -> Self {
        let rows = h.height.div_ceil(8) as usize;
        let planes = std::array::from_fn(|p| {
            let (sx,sy) = shifts(h,p);
            Plane::new(cols*8 >> sx,rows*8 >> sy,h.format.depth)
        });
        Self { planes,origin,cols,rows,stride:cols.next_multiple_of(8),info:Vec::new() }
    }

    fn frame(&self, h: &Header, source_index: u32) -> Frame {
        let mut planes = Vec::new();
        for (p,src) in self.planes.iter().enumerate() {
            let (sx,sy) = shifts(h,p);
            let w = (h.width as usize).div_ceil(1 << sx);
            let rows = (h.height as usize).div_ceil(1 << sy);
            let mut samples = Vec::with_capacity(w*rows);
            for row in src.data.chunks_exact(src.stride).take(rows) { samples.extend_from_slice(&row[..w]); }
            planes.push(samples);
        }
        Frame { source_index,random_access:h.key,width:h.width,height:h.height,render_size:h.render,
            depth:h.format.depth,subsampling:h.format.sub,color_space:h.format.space,full_range:h.format.full,planes }
    }

    fn start_row(&mut self, h: &Header, y: usize) {
        let len = (y+8)*self.stride;
        if self.info.len() < len { self.info.resize(len,Info::default()); }
        for (i,p) in self.planes.iter_mut().enumerate() {
            let len = (((y+8)*8) >> shifts(h,i).1)*p.stride;
            if p.data.len() < len { p.data.resize(len,0); }
            p.left.fill(false);
        }
    }
}

struct Tile<'a,'b> {
    h: &'a Header,
    m: &'a mut Model,
    pic: &'a mut Picture,
    r: Bool<'b>,
    start: usize,
    end: usize,
    saved: &'a Saved,
}

impl Tile<'_,'_> {
    fn partition(&mut self, x: usize, y: usize, size: usize) -> R<()> {
        let pic = &self.pic;
        if x >= pic.cols || y >= pic.rows { return Ok(()); }
        let log = MI_WIDTH_LOG2_LOOKUP[size];
        let w = 1 << log;
        let half = w/2;
        let rows = y+half < pic.rows;
        let cols = x+half < pic.cols;
        let i = y*pic.stride+x;
        let above = y > 0 && (0..w).any(|j| B_WIDTH_LOG2_LOOKUP[pic.info[i+j-pic.stride].size] <= log);
        let left = x > self.start && (0..w).any(|j| B_HEIGHT_LOG2_LOOKUP[pic.info[i+j*pic.stride-1].size] <= log);
        let ctx = 4*log+2*left as usize+above as usize;
        let base = PARTITION+3*ctx;
        // The two conditions on FrameIsIntra in §9.3.2 are transposed.
        // Key frames use the fixed table; inter headers update the other.
        let probs = if self.h.intra { &KF_PARTITION_PROBS[ctx] } else { &self.m.p[base..base+3] };
        let part = if rows && cols { self.r.fixed(&PARTITION_TREE,probs)? }
            else if !rows && !cols { 3 }
            else {
                let k = if cols { 1 } else { 2 };
                if self.r.read(probs[k])? { 3 } else { k }
            };
        // The reduced edge trees still count the full symbol (§9.3.4).
        for k in 0..=part.min(2) { self.m.counts[base+k][(part != k) as usize] += 1; }
        let sub = SUBSIZE_LOOKUP[part][size];
        if sub < 3 || part == 0 { return self.block(x,y,sub); }
        if part == 3 {
            for dy in [0,half] {
                for dx in [0,half] { self.partition(x+dx,y+dy,sub)?; }
            }
        } else {
            self.block(x,y,sub)?;
            if part == 1 && rows { self.block(x,y+half,sub)?; }
            if part == 2 && cols { self.block(x+half,y,sub)?; }
        }
        Ok(())
    }

    fn transform_size(&mut self, size: usize, select: bool, a: Option<Info>, l: Option<Info>) -> R<usize> {
        let max = MAX_TXSIZE_LOOKUP[size];
        if !select || max == 0 || self.m.tx != 4 { return Ok(max.min(TX_MODE_TO_BIGGEST_TX_SIZE[self.m.tx])); }
        let side = |v:Option<Info>| v.filter(|s| !s.skip).map_or(max,|s| s.tx);
        let ctx = (side(a.or(l))+side(l.or(a)) > max) as usize;
        let tree: &[i8] = match max { 1 => &TX_SIZE_8_TREE, 2 => &TX_SIZE_16_TREE, _ => &TX_SIZE_32_TREE };
        self.m.tree(&mut self.r,tree,TX+6*max+3*ctx)
    }

    fn intra_modes(&mut self, b: &mut Info, a: Info, l: Info) -> R<()> {
        let w = NUM_4X4_BLOCKS_WIDE_LOOKUP[b.size].min(2);
        let h = NUM_4X4_BLOCKS_HIGH_LOOKUP[b.size].min(2);
        for y in (0..2).step_by(h) {
            for x in (0..2).step_by(w) {
                let up = if y != 0 { b.sub[x] } else { a.sub[2+x] };
                let left = if x != 0 { b.sub[y*2] } else { l.sub[y*2+1] };
                let mode = if self.h.intra { self.r.fixed(&INTRA_MODE_TREE,&KF_Y_MODE_PROBS[up][left])? }
                    else { self.m.tree(&mut self.r,&INTRA_MODE_TREE,Y_MODE+9*SIZE_GROUP_LOOKUP[b.size])? };
                for k in y..y+h { b.sub[2*k+x..2*k+x+w].fill(mode); }
            }
        }
        b.uv = if self.h.intra { self.r.fixed(&INTRA_MODE_TREE,&KF_UV_MODE_PROBS[b.sub[3]])? }
            else { self.m.tree(&mut self.r,&INTRA_MODE_TREE,UV_MODE+9*b.sub[3])? };
        Ok(())
    }

    fn block(&mut self, x: usize, y: usize, size: usize) -> R<()> {
        let stride = self.pic.stride;
        let i = y*stride+x;
        let a = (y > 0).then(|| self.pic.info[i-stride]);
        let l = (x > self.start).then(|| self.pic.info[i-1]);
        let mut b = Info { size,..Info::default() };
        let h = self.h;
        if h.segments {
            if !h.intra && h.update_map && h.temporal {
                let c = a.is_some_and(|s| s.predicted) as usize+l.is_some_and(|s| s.predicted) as usize;
                b.predicted = self.r.read(h.prediction[c])?;
            }
            if h.update_map && !b.predicted { b.segment = self.r.fixed(&SEGMENT_TREE,&h.tree)?; }
            else if let Some(map) = &self.saved.segments {
                let w = NUM_8X8_BLOCKS_WIDE_LOOKUP[size].min(self.pic.cols-x);
                let rows = (1usize << MI_HEIGHT_LOG2_LOOKUP[size]).min(self.pic.rows-y);
                b.segment = 7;
                for dy in 0..rows {
                    let j = (y+dy)*self.h.width.div_ceil(64) as usize*8+x+self.pic.origin;
                    for &id in &map[j..j+w] { b.segment = b.segment.min(id as usize); }
                }
            }
        }
        let ctx = a.is_some_and(|s| s.skip) as usize+l.is_some_and(|s| s.skip) as usize;
        b.skip = h.segments && h.params.features[b.segment][3].is_some() || self.m.bit(&mut self.r,SKIP+ctx)?;
        let inter = if h.intra { false }
            else if let Some(f) = h.params.features[b.segment][2].filter(|_| h.segments) { f != 0 }
            else { self.m.bit(&mut self.r,IS_INTER+refs::Neighbors::new(a,l).intra())? };
        b.tx = self.transform_size(size,!inter || !b.skip,a,l)?;
        if inter { self.inter_modes((x,y),&mut b,a,l)?; }
        else { self.intra_modes(&mut b,a.unwrap_or_default(),l.unwrap_or_default())?; }
        self.reconstruct(x,y,&mut b)?;
        for dy in 0..NUM_8X8_BLOCKS_HIGH_LOOKUP[size] {
            let j = i+dy*stride;
            self.pic.info[j..j+NUM_8X8_BLOCKS_WIDE_LOOKUP[size]].fill(b);
        }
        Ok(())
    }

    fn reconstruct(&mut self, x: usize, y: usize, b: &mut Info) -> R<()> {
        let inter = b.refs[0] != 0;
        let mut any = false;
        for (p,plane) in self.pic.planes.iter_mut().enumerate() {
            let (sx,sy) = shifts(self.h,p);
            let size = SS_SIZE_LOOKUP[b.size.max(3)][sx][sy];
            require(size < 13,"invalid VP9 chroma block aspect ratio")?;
            let (w,h) = (4*NUM_4X4_BLOCKS_WIDE_LOOKUP[size],4*NUM_4X4_BLOCKS_HIGH_LOOKUP[size]);
            let (x0,y0) = ((x*8) >> sx,(y*8) >> sy);
            let tx = b.tx.min(MAX_TXSIZE_LOOKUP[size]);
            let n = 4 << tx;
            if inter {
                self.saved.predict(self.h,b,p,plane,(x0,y0),self.pic.origin)?;
                if b.skip {
                    plane.above[x0/4..(x0+w)/4].fill(false);
                    let k = y0/4%16;
                    plane.left[k..k+h/4].fill(false);
                    continue;
                }
            }
            let mut co = Coefficients::new(self.h,b.segment,p != 0,inter,tx);
            for dy in (0..h).step_by(n) {
                for dx in (0..w).step_by(n) {
                    let (px,py) = (x0+dx,y0+dy);
                    let mut nz = false;
                    if px < plane.width && py < plane.height {
                        let mode = if p != 0 { b.uv } else if b.size < 3 { b.sub[(dy/4)*2+dx/4] } else { b.sub[3] };
                        if !inter { plane.predict((px,py),n,mode,x > self.start || dx != 0,dx+n < w); }
                        if !b.skip {
                            if !inter && p == 0 && tx < 3 && !co.lossless { co.kind = MODE2TXFM_MAP[mode]; }
                            nz = plane.residual(&mut self.r,self.m,&co,px,py)?;
                            any |= nz;
                        }
                    }
                    plane.above[px/4..(px+n)/4].fill(nz);
                    let k = py/4%16;
                    plane.left[k..k+n/4].fill(nz);
                }
            }
        }
        if inter && b.size >= 3 && !any { b.skip = true; }
        Ok(())
    }
}

fn boundary(i: usize, n: usize, log: u32) -> usize {
    (((i*n.div_ceil(8)) >> log)*8).min(n)
}

impl Picture {
    // Above contexts survive a tile row boundary. Give a worker
    // complete columns and add its counts only after the last row.
    fn columns(&mut self, h: &Header, m: &mut Model, tiles: &[&[u8]], saved: &Saved) -> R<()> {
        for (i,bytes) in tiles.iter().enumerate() {
            let (row,col) = (i >> h.cols,i%(1 << h.cols));
            let width = h.width.div_ceil(8) as usize;
            let offset = boundary(col,width,h.cols);
            if offset < self.origin || offset >= self.origin+self.cols { continue; }
            let start = offset-self.origin;
            let end = boundary(col+1,width,h.cols)-self.origin;
            let top = boundary(row,self.rows,h.rows);
            let bottom = boundary(row+1,self.rows,h.rows);
            let mut t = Tile { h,m,pic:self,r:Bool::new(bytes)?,start,end,saved };
            for y in (top..bottom).step_by(8) {
                t.pic.start_row(h,y);
                for x in (start..end).step_by(8) {
                    t.partition(x,y,12).map_err(|mut e| {
                        e.message = format!("tile {i}, superblock ({},{}), bit {}: {}",
                            (x+t.pic.origin)/8,y/8,t.r.position(),e.message);
                        e
                    })?;
                }
            }
            t.r.finish()?;
        }
        Ok(())
    }

    fn parallel(&mut self, h: &Header, m: &mut Model, tiles: &[&[u8]], saved: &Saved, workers: usize) -> R<()> {
        let cols = self.cols;
        let pos = |i| boundary((i << h.cols)/workers,cols,h.cols);
        let work = |i,mut model:Model| -> R<_> {
            let mut part = Picture::strip(h,pos(i),pos(i+1)-pos(i));
            part.columns(h,&mut model,tiles,saved)?;
            Ok((part,model.counts))
        };
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for i in 1..workers {
                let model = m.clone();
                jobs.push(std::thread::Builder::new().spawn_scoped(scope,move || work(i,model)));
            }
            let mut results = vec![work(0,m.clone())];
            for (k,job) in jobs.into_iter().enumerate() {
                results.push(match job {
                    Ok(handle) => handle.join().unwrap_or_else(|_| Err(invalid("VP9 tile worker failed"))),
                    Err(_) => work(k+1,m.clone()),
                });
            }
            for result in results {
                let (part,counts) = result?;
                self.start_row(h,(self.rows-1)/8*8);
                for (dst,src) in self.info.chunks_exact_mut(self.stride).zip(part.info.chunks_exact(part.stride)) {
                    dst[part.origin..part.origin+part.stride].copy_from_slice(src);
                }
                for (p,plane) in self.planes.iter_mut().enumerate() {
                    let strip = &part.planes[p];
                    let start = part.origin*8 >> shifts(h,p).0;
                    for (dst,src) in plane.data.chunks_exact_mut(plane.stride).zip(strip.data.chunks_exact(strip.stride)) {
                        dst[start..start+strip.width].copy_from_slice(&src[..strip.width]);
                    }
                }
                for (a,b) in m.counts.iter_mut().zip(counts) { a[0] += b[0]; a[1] += b[1]; }
            }
            Ok(())
        })
    }
}

pub(super) fn decode(index: u32, h: &Header, m: &mut Model, tiles: &[&[u8]], saved: &mut Saved) -> R<Frame> {
    if h.intra || h.resilient || saved.dimensions != (h.width,h.height) { saved.segments = None; }
    let mut pic = Picture::new(h);
    let columns = 1usize << h.cols;
    let workers = if columns > 1 && h.width*h.height >= 128*1024 {
        std::thread::available_parallelism().map_or(1,|n| n.get().min(4).min(columns))
    } else { 1 };
    if workers == 1 {
        pic.columns(h,m,tiles,saved)?;
    } else {
        pic.parallel(h,m,tiles,saved,workers)?;
    }
    if h.level != 0 { pic.filter(h); }
    let frame = pic.frame(h,index);
    saved.update(h,&pic,&frame);
    Ok(frame)
}

#[test]
fn uneven_tile_boundaries() {
    assert_eq!([0,1,2,3,4].map(|i| boundary(i,1,2)),[0,0,0,0,1]);
    assert_eq!([0,1,2,3,4].map(|i| boundary(i,69,2)),[0,16,32,48,69]);
    assert_eq!([0,1,2].map(|i| boundary(i,73,1)),[0,40,73]);
}

#[test]
fn display_slot_keeps_original_dimensions() {
    let mut saved = Saved::default();
    let mut h = Header { width:13,height:21,refresh:255,key:true,show:true,..Header::default() };
    h.format.sub = (1,1);
    h.format.depth = 8;
    for i in 0..2 {
        let mut pic = Picture::new(&h);
        pic.start_row(&h,0);
        pic.planes[0].data.fill(i as u16);
        saved.update(&h,&pic,&pic.frame(&h,i));
        h.width = 45;
        h.key = false;
        h.refresh = 1;
    }
    let first = saved.redisplay(2,7).unwrap();
    let last = saved.redisplay(3,0).unwrap();
    assert_eq!((first.source_index,first.width,first.planes[1].len()),(2,13,77));
    assert_eq!((last.source_index,last.width,last.planes[1].len()),(3,45,253));
    assert!(!first.random_access && !last.random_access);
    assert_eq!((first.planes[0][0],last.planes[0][0]),(0,1));
}

#[test]
fn column_workers_preserve_counts_and_contexts() {
    let mut h = Header { width:1041,height:141,cols:2,rows:1,intra:true,..Header::default() };
    h.format.sub = (1,1);
    h.format.depth = 8;
    let mut serial = Picture::new(&h);
    let mut parallel = Picture::new(&h);
    let saved = Saved::default();
    let mut first = symbol::Contexts::default().load(&h,&[0;32]).unwrap();
    let mut second = first.clone();
    let data = [0;4096];
    let tiles = [&data[..];8];
    serial.columns(&h,&mut first,&tiles,&saved).unwrap();
    parallel.parallel(&h,&mut second,&tiles,&saved,3).unwrap();
    assert_eq!(first.counts,second.counts);
    assert_eq!(serial.frame(&h,0).planes,parallel.frame(&h,0).planes);
}
