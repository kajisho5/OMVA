//! Tile decoding, partitions and block syntax (§5.11).

use super::*;
use cdf::Cdfs;
use symbol::Symbols;
use tables::*;
mod coeff;
mod intra;
mod mode;
mod motion;
mod field;
mod inter;
mod predict;
mod filters;
mod warp;
mod deblock;
mod cdef;
mod restore;
use field::Field;
use motion::Mv;
mod palette;
use coeff::Context;

struct Plane<T> {
    top: usize,
    w: usize,
    h: usize,
    sx: usize,
    sy: usize,
    stride: usize,
    data: Vec<T>,
    cells: Vec<Context>,
}

impl<T> Plane<T> {
    fn index(&self, x: usize, y: usize) -> usize { (y-self.top)*self.stride+x }

    fn cell(&self, x: usize, y: usize) -> Context {
        self.cells[((y-self.top)/4)*(self.stride/4)+x/4]
    }

    fn set(&mut self, x: usize, y: usize, tx: usize, cell: Context) {
        for j in y/4..(y+TX_HEIGHT[tx])/4 {
            let start = (j-self.top/4)*(self.stride/4)+x/4;
            self.cells[start..start+TX_WIDTH[tx]/4].fill(cell);
        }
    }
}

#[derive(Clone,Copy,Default)]
struct Info {
    size: u8,
    mode: [u8;2],
    segment: u8,
    skip: bool,
    inter: bool,
    mv: [Mv;2],
    refs: [u8;2],
    filters: [u8;2],
    predicted: bool,
    skip_mode: bool,
    mix: u8,
    inter_intra: bool,
    delta: [i8;4],
    palette: u32,
}

#[derive(Default)]
struct Block {
    x: usize,
    y: usize,
    size: usize,
    chroma: bool,
    segment: usize,
    lossless: bool,
    skip: bool,
    inter: bool,
    mv: [Mv;2],
    refs: [u8;2],
    filters: [u8;2],
    predicted: bool,
    skip_mode: bool,
    mix: u8,
    ii: Option<usize>,
    mode: [usize;2],
    angle: [i32;2],
    alpha: [i32;2],
    filter: Option<usize>,
    colors: [Vec<u16>;3],
    maps: [Vec<usize>;2],
    tx: usize,
    wedge: Option<usize>,
    invert: bool,
    motion: usize,
    samples: Vec<[i32;4]>,
    splits: Vec<(usize,usize,usize)>,
}

impl Block {
    fn w(&self) -> usize { NUM_4X4_BLOCKS_WIDE[self.size]*4 }
    fn h(&self) -> usize { NUM_4X4_BLOCKS_HIGH[self.size]*4 }

    fn dimensions<T>(&self, plane: &Plane<T>) -> (usize,usize) {
        ((self.w() >> plane.sx).max(4),(self.h() >> plane.sy).max(4))
    }
}

struct Data<T> {
    top: usize,
    planes: Vec<Plane<T>>,
    stride: usize,
    // The syntax provides one set of motion vectors, modes and filters
    // per coded block. The 4x4 grid only needs to identify its owner.
    blocks: Vec<u32>,
    records: Vec<Info>,
    cdef: Vec<Option<u8>>,
    restoration: [Vec<restore::Unit>;3],
    colors: Vec<[Vec<u16>;2]>,
}

fn grow<T: Copy>(v: &mut Vec<T>, n: usize, value: T) -> R<()> {
    if n > v.len() {
        v.try_reserve(n-v.len()).map_err(|_| invalid("AV1 frame storage exhausted"))?;
        v.resize(n,value);
    }
    Ok(())
}

impl<T: Sample> Data<T> {
    fn new(h: &Header, top: usize) -> Self {
        let w = (h.width as usize).next_multiple_of(8);
        let height = (h.height as usize).next_multiple_of(8);
        let stride = w.next_multiple_of(128);
        let planes = (0..if h.format.mono { 1 } else { 3 }).map(|i| {
            let (sx,sy) = if i == 0 { (0,0) } else { h.format.sub };
            Plane { top:top >> sy,w:w >> sx,h:height >> sy,sx:sx as usize,sy:sy as usize,stride:stride >> sx,
                data:Vec::new(),cells:Vec::new() }
        }).collect();
        Self { top,planes,stride,blocks:Vec::new(),records:vec![Info::default()],cdef:Vec::new(),restoration:Default::default(),colors:Vec::new() }
    }

    // Bands are whole rows of tiles. Coordinates in the syntax and
    // motion fields are global, but each worker owns only its rows.
    fn append(&mut self, other: &Self, deblock: bool) -> R<()> {
        for (p,q) in self.planes.iter_mut().zip(&other.planes) {
            p.data.extend_from_slice(&q.data);
            if deblock { p.cells.extend_from_slice(&q.cells); }
        }
        let base = self.records.len() as u32;
        self.records.extend_from_slice(&other.records);
        self.blocks.extend(other.blocks.iter().map(|&id| id.wrapping_add(base)));
        self.cdef.extend_from_slice(&other.cdef);
        for (a,b) in self.restoration.iter_mut().zip(&other.restoration) {
            // A restoration unit belongs to the band containing its origin.
            grow(a,b.len(),restore::Unit::None)?;
            for (dst,&src) in a.iter_mut().zip(b) {
                if !matches!(src,restore::Unit::None) { *dst = src; }
            }
        }
        Ok(())
    }

    fn reuse(&mut self, previous: Option<Self>) {
        if let Some(old) = previous {
            // Reset lengths so that row() initializes every newly visible
            // cell, including padding. No reference pixels live here.
            for (p,q) in self.planes.iter_mut().zip(old.planes) {
                p.data = q.data;
                p.data.clear();
                p.cells = q.cells;
                p.cells.clear();
            }
            self.records = old.records;
            self.records.truncate(1);
            self.blocks = old.blocks;
            self.blocks.clear();
            self.cdef = old.cdef;
            self.cdef.clear();
        }
    }

    fn row(&mut self, end: usize) -> R<()> {
        let end = end-self.top;
        for p in &mut self.planes {
            let n = (end >> p.sy)*p.stride;
            grow(&mut p.data,n,T::default())?;
            grow(&mut p.cells,n/16,Context::default())?;
        }
        grow(&mut self.blocks,end*self.stride/16,0)?;
        grow(&mut self.cdef,end*self.stride/4096,None)
    }

    fn info(&self, x: usize, y: usize) -> Info { self.records[self.blocks[(y-self.top)/4*(self.stride/4)+x/4] as usize] }
}

struct Tile<'a, T> {
    h: &'a Header,
    s: &'a Sequence,
    r: Symbols<'a>,
    c: Cdfs,
    frame: &'a mut Data<T>,
    slots: &'a Slots,
    field: &'a Field,
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
    q: i32,
    lf: [i32;4],
    deltas: bool,
    previous: restore::Previous,
    max_luma: (usize,usize),
    residuals: Box<[i32;4096]>,
    coeffs: Box<[i32;1024]>,
}

impl<T: Sample> Tile<'_, T> {
    fn partition(&mut self, x: usize, y: usize, size: usize) -> R<()> {
        if x >= self.right || y >= self.bottom { return Ok(()); }
        let n = NUM_4X4_BLOCKS_WIDE[size]*4;
        if n == 4 { return self.block(x,y,size); }
        let half = n/2;
        let rows = y+half < self.bottom;
        let cols = x+half < self.right;
        let above = y > self.top && NUM_4X4_BLOCKS_WIDE[self.frame.info(x,y-1).size as usize]*4 < n;
        let left = x > self.left && NUM_4X4_BLOCKS_HIGH[self.frame.info(x-1,y).size as usize]*4 < n;
        let ctx = above as usize+2*left as usize;
        let cdf: &mut [u16] = match n {
            8 => &mut self.c.partition_w8[ctx],
            16 => &mut self.c.partition_w16[ctx],
            32 => &mut self.c.partition_w32[ctx],
            64 => &mut self.c.partition_w64[ctx],
            _ => &mut self.c.partition_w128[ctx],
        };
        let kind = if rows && cols { self.r.read(cdf)? }
            else if !rows && !cols { 3 }
            else {
                // At the last partial row or column only two outcomes
                // remain. Combine probabilities without adapting the CDF.
                let choices = if cols { [2,3,4,6,7,9] } else { [1,3,4,5,6,8] };
                let mut prob = 32768;
                for &i in &choices[..if n == 128 { 5 } else { 6 }] { prob -= cdf[i]-cdf[i-1]; }
                if self.r.fixed(&[prob,32768,0])? != 0 { 3 } else if cols { 1 } else { 2 }
            };
        let sub = PARTITION_SUBSIZE[kind][size];
        let small = PARTITION_SUBSIZE[3][size];
        let (a,b) = (x+half,y+half);
        match kind {
            0 => self.block(x,y,size)?,
            1 => { self.block(x,y,sub)?; if rows { self.block(x,b,sub)?; } }
            2 => { self.block(x,y,sub)?; if cols { self.block(a,y,sub)?; } }
            3 => for (u,v) in [(x,y),(a,y),(x,b),(a,b)] { self.partition(u,v,small)?; },
            4 => { self.block(x,y,small)?; self.block(a,y,small)?; self.block(x,b,sub)?; }
            5 => { self.block(x,y,sub)?; self.block(x,b,small)?; self.block(a,b,small)?; }
            6 => { self.block(x,y,small)?; self.block(x,b,small)?; self.block(a,y,sub)?; }
            7 => { self.block(x,y,sub)?; self.block(a,y,small)?; self.block(a,b,small)?; }
            _ => for i in 0..4 {
                let (u,v) = if kind == 8 { (x,y+n/4*i) } else { (x+n/4*i,y) };
                if u < self.right && v < self.bottom { self.block(u,v,sub)?; }
            },
        }
        Ok(())
    }

    fn block(&mut self, x: usize, y: usize, size: usize) -> R<()> {
        let mut b = Block { x,y,size,..Block::default() };
        let (w,h) = (b.w(),b.h());
        let (sx,sy) = self.s.format.sub;
        b.chroma = !self.s.format.mono && (w != 4 || sx == 0 || x & 4 != 0) && (h != 4 || sy == 0 || y & 4 != 0);
        require(sx == sy || w >= h, "invalid AV1 4:2:2 block shape")?;
        self.mode(&mut b)?;
        self.residual(&b)?;
        let palette = if b.colors.iter().all(Vec::is_empty) { 0 } else {
            self.frame.colors.push([b.colors[0].clone(),b.colors[1].clone()]);
            self.frame.colors.len() as u32
        };
        let info = Info { size:size as u8, segment:b.segment as u8, mode:b.mode.map(|x| x as u8),
            inter:b.inter, mv:b.mv, refs:b.refs, filters:b.filters, predicted:b.predicted,
            skip_mode:b.skip_mode, mix:b.mix, inter_intra:b.ii.is_some(), skip:b.skip, delta:self.lf.map(|x| x as i8), palette };
        let id = self.frame.records.len() as u32;
        self.frame.records.push(info);
        for j in y/4..(y+h)/4 {
            let start = (j-self.frame.top/4)*(self.frame.stride/4)+x/4;
            self.frame.blocks[start..start+w/4].fill(id);
        }
        Ok(())
    }

    fn residual(&mut self, b: &Block) -> R<()> {
        for v in (0..b.h()).step_by(64) {
            for u in (0..b.w()).step_by(64) {
                for p in 0..if b.chroma { 3 } else { 1 } {
                    let plane = &self.frame.planes[p];
                    let (w,h) = b.dimensions(plane);
                    let (sx,sy) = (plane.sx,plane.sy);
                    let tx = if p == 0 { b.tx } else if b.lossless { 0 } else {
                        (0..19).find(|&i| (TX_WIDTH[i],TX_HEIGHT[i]) == (w.min(32),h.min(32)))
                            .ok_or_else(|| invalid("invalid AV1 chroma transform size"))?
                    };
                    let x0 = ((b.x+u) >> (2+sx))*4;
                    let y0 = ((b.y+v) >> (2+sy))*4;
                    let x1 = (x0+w.min(64 >> sx)).min(plane.w);
                    let y1 = (y0+h.min(64 >> sy)).min(plane.h);
                    if p == 0 && !b.splits.is_empty() {
                        for &(x,y,t) in &b.splits {
                            if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                                let cell = self.coefficients(b,p,x,y,t)?;
                                self.frame.planes[p].set(x,y,t,cell);
                            }
                        }
                        continue;
                    }
                    for y in (y0..y1).step_by(TX_HEIGHT[tx]) {
                        for x in (x0..x1).step_by(TX_WIDTH[tx]) {
                            if !b.inter { self.predict(b,p,x,y,tx)?; }
                            let cell = self.coefficients(b,p,x,y,tx)?;
                            self.frame.planes[p].set(x,y,tx,cell);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

struct Saved {
    h: Arc<Header>,
    picture: NativeFrame,
    cdf: Cdfs,
    field: Field,
    segments: Vec<u8>,
    stride: usize,
}

#[derive(Clone,Default)]
pub(super) struct Slots([Option<Arc<Saved>>;8]);

impl Slots {
    fn get(&self, i: usize) -> R<&Saved> {
        self.0[i].as_deref().ok_or_else(|| invalid("missing decoded AV1 reference"))
    }

    fn save(&mut self, refresh: u32, pic: Arc<Saved>) {
        for (i,slot) in self.0.iter_mut().enumerate() {
            if refresh >> i & 1 != 0 { *slot = Some(pic.clone()); }
        }
    }
}

// Reuse allocations between frames without copying them into the
// transactional reference slots. On an error, local storage is dropped.
#[derive(Default)]
pub(super) struct Scratch {
    bytes: [Option<Data<u8>>;2],
    words: [Option<Data<u16>>;2],
}

pub(super) fn decode(index: u32, s: &Sequence, pic: Picture, grain: bool, slots: &mut Slots, scratch: &mut Scratch) -> R<NativeFrame> {
    pic.validate(s)?;
    if s.format.depth == 8 { reconstruct(index,s,pic,grain,slots,&mut scratch.bytes) }
    else { reconstruct(index,s,pic,grain,slots,&mut scratch.words) }
}

fn reconstruct<T: Sample>(index: u32, s: &Sequence, pic: Picture, grain: bool, slots: &mut Slots,
    scratch: &mut [Option<Data<T>>;2]) -> R<NativeFrame> {
    let h = &pic.h;
    if let Some(i) = h.existing {
        let mut output = T::get(&slots.get(i)?.picture)
            .ok_or_else(|| invalid("incompatible AV1 display depth"))?.clone();
        output.source_index = index;
        output.random_access = false;
        if h.key() {
            let saved = slots.0[i].clone().ok_or_else(|| invalid("missing AV1 key picture"))?;
            slots.save(255,saved);
        }
        if let Some(g) = h.params.grain.as_ref().filter(|_| grain) { g.apply(&mut output); }
        return Ok(T::native(Arc::new(output)));
    }
    let size = s.sb as usize;
    let cols = h.layout.x.len()-1;
    let defaults = match h.primary {
        Some(i) => slots.get(i)?.cdf.load(),
        None => Cdfs::new(h.params.q),
    };
    let field = Field::estimate(s,h,slots)?;
    let band = |first: usize, end: usize, old: Option<Data<T>>| -> R<(Data<T>,Option<Cdfs>)> {
        let mut frame = Data::new(h,h.layout.y[first/cols] as usize*size);
        frame.reuse(old);
        let mut saved = None;
        for i in first..end {
            let bytes = pic.tiles[i];
            let (cx,cy) = (i%cols,i/cols);
            let left = h.layout.x[cx] as usize*size;
            let top = h.layout.y[cy] as usize*size;
            let right = (h.layout.x[cx+1] as usize*size).min(frame.planes[0].w);
            let bottom = (h.layout.y[cy+1] as usize*size).min(frame.planes[0].h);
            let mut tile = Tile { h,s,r:Symbols::new(bytes,h.adapt)?,c:defaults.clone(),slots,field:&field,frame:&mut frame,
                left,top,right,bottom,q:h.params.q,lf:[0;4],deltas:false,previous:Default::default(),max_luma:(0,0),
                residuals:Box::new([0;4096]),coeffs:Box::new([0;1024]) };
            for y in (top..bottom).step_by(size) {
                tile.frame.row(y+size)?;
                for x in (left..right).step_by(size) {
                    tile.deltas = h.params.delta_q.is_some();
                    tile.restoration(x,y).and_then(|_| tile.partition(x,y,if size == 128 { 15 } else { 12 })).map_err(|mut e| {
                        e.message = format!("tile {i} superblock ({x},{y}) bit {}: {}",tile.r.position(),e.message);
                        e
                    })?;
                }
            }
            tile.r.finish()?;
            if h.save && h.layout.update == i { saved = Some(tile.c); }
        }
        Ok((frame,saved))
    };
    let n = pic.tiles.len();
    let split = (n/cols/2)*cols;
    let [a_store,b_store] = scratch;
    let (mut frame,saved) = if split != 0 && h.width*h.height >= 512*512 &&
        std::thread::available_parallelism().is_ok_and(|v| v.get() > 1) {
        std::thread::scope(|scope| -> R<_> {
            let previous = b_store.take();
            let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope,|| band(split,n,previous)) else {
                return band(0,n,a_store.take());
            };
            let upper = band(0,split,a_store.take());
            let lower = worker.join().map_err(|_| invalid("AV1 tile worker failed"))?;
            let (mut frame,a) = upper?;
            let (bottom,b) = lower?;
            frame.append(&bottom,h.params.level[..2] != [0,0])?;
            *b_store = Some(bottom);
            Ok((frame,a.or(b)))
        })?
    } else { band(0,n,a_store.take())? };
    let saved = saved.unwrap_or(defaults);
    frame.deblock(h);
    let field = Field::store(s,h,&frame);
    let segments = if h.params.enabled && h.refresh != 0 && h.params.update_map {
        frame.blocks.iter().map(|&id| frame.records[id as usize].segment).collect()
    } else if h.params.enabled && h.refresh != 0 {
        // A block uses the minimum segment ID under its footprint,
        // but the unmodified map survives for subsequent pictures.
        h.primary.and_then(|i| slots.0[i].as_ref()).filter(|r|
            r.h.width.div_ceil(8) == h.width.div_ceil(8) &&
            r.h.height.div_ceil(8) == h.height.div_ceil(8))
            .map_or_else(Vec::new,|r| r.segments.clone())
    } else { Vec::new() };
    let planes = frame.finish(h)?;
    let mut output = Arc::new(Frame { source_index:index,random_access:h.key() && h.show,width:h.up,height:h.height,
        render_size:h.render,depth:s.format.depth,subsampling:s.format.sub,planes,color:s.format.color });
    if h.refresh != 0 {
        slots.save(h.refresh,Arc::new(Saved { h:h.clone(),picture:T::native(output.clone()),cdf:saved,
            field,segments,stride:frame.stride/4 }));
    }
    *a_store = Some(frame);
    if let Some(g) = h.params.grain.as_ref().filter(|_| grain && h.show) { g.apply(Arc::make_mut(&mut output)); }
    Ok(T::native(output))
}
