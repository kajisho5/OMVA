//! Frame and tile syntax, RFC 9924 sections 5.3.4–8 and 5.3.12–17.
use super::{Reader,Writer,R,bad,no,read_blocks,write_blocks,transform::Scale};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Format {
    pub profile:u8,pub chroma:u8,pub depth:u8,
}

impl Format {
    pub fn components(self) -> R<usize> {
        let (max_chroma,max_depth) = match self.profile {
            33 => (2,10),44 => (2,12),55 => (3,10),66 => (3,12),
            77 => (4,10),88 => (4,12),99 => (0,10),
            _ => return Err(bad("unknown RFC 9924 profile")),
        };
        let valid = if max_chroma==0 { self.chroma==0 } else { (2..=max_chroma).contains(&self.chroma) };
        if !valid || !(10..=max_depth).contains(&self.depth) {
            return Err(bad("APV profile, bit depth and chroma format disagree"));
        }
        Ok(match self.chroma { 0 => 1,2|3 => 3,_ => 4 })
    }

    pub fn divisor(self,c:usize) -> usize {
        if c!=0 && self.chroma==2 { 2 } else { 1 }
    }

    pub fn for_profile(profile:u8) -> R<Self> {
        let chroma = match profile { 33|44 => 2,55|66 => 3,77|88 => 4,99 => 0,
            _ => return Err(bad("unknown RFC 9924 profile")) };
        let depth = if matches!(profile,44|66|88) { 12 } else { 10 };
        Ok(Self { profile,chroma,depth })
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Color {
    pub primaries:u8,pub transfer:u8,pub matrix:u8,pub full_range:bool,
}

/// Sample values are unshifted. Planes and per-tile QPs are in component
/// order. Matrices are in raster order. Tile sizes are in 16x16 macroblocks.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Picture {
    pub width:usize,pub height:usize,pub format:Format,pub distance_ms:u8,
    pub level:u8,pub band:u8,pub color:Option<Color>,
    pub matrices:Option<Vec<[u8;64]>>,
    pub tile_width:usize,pub tile_height:usize,pub repeat_sizes:bool,
    pub tile_qps:Vec<Vec<u8>>,pub planes:Vec<Vec<u16>>,
}

#[derive(Clone,Copy)]
struct Area { x:usize,y:usize,w:usize,h:usize }

impl Area {
    fn blocks(self,div:usize) -> usize { self.w*self.h*4/div }

    fn origin(self,i:usize,div:usize) -> (usize,usize) {
        let (x,y) = location(i,self.w,div);
        (self.x*16/div+x,self.y*16+y)
    }
}

pub(super) fn location(i:usize,cols:usize,div:usize) -> (usize,usize) {
    let per_row = 2/div;
    let mb = i/(2*per_row);
    ((mb%cols*per_row+i%per_row)*8,(mb/cols*2+i/per_row%2)*8)
}

pub(super) fn place(plane:&mut [u16],w:usize,x:usize,y:usize,block:[u16;64]) {
    if x>=w { return; }
    let count = (w-x).min(8);
    for (j,row) in block.chunks_exact(8).enumerate() {
        let p = (y+j)*w+x;
        if p>=plane.len() { break; }
        plane[p..p+count].copy_from_slice(&row[..count]);
    }
}

impl Picture {
    /// Construct one frame at level 7.1 band 3 with a uniform tile QP.
    pub fn new(width:usize,height:usize,format:Format,planes:Vec<Vec<u16>>,qp:u8) -> R<Self> {
        let mut pic = Self { width,height,format,planes,level:213,band:3,color:None,distance_ms:0,
            matrices:None,tile_width:width.div_ceil(16).max(16),tile_height:height.div_ceil(16).max(8),
            repeat_sizes:true,tile_qps:Vec::new() };
        pic.set_tiles(pic.tile_width,pic.tile_height,qp)?;
        pic.validate()?;
        Ok(pic)
    }

    pub fn set_tiles(&mut self,w:usize,h:usize,qp:u8) -> R<()> {
        let n = self.format.components()?;
        let tiles = self.areas(w,h)?;
        self.check_qp(qp)?;
        self.tile_width = w;
        self.tile_height = h;
        self.tile_qps = vec![vec![qp;n];tiles.len()];
        Ok(())
    }

    fn areas(&self,w:usize,h:usize) -> R<Vec<Area>> {
        let n = self.format.components()?;
        if self.width==0 || self.height==0 || self.width>=1<<24 || self.height>=1<<24 ||
            (self.format.chroma==2 && self.width%2!=0) { return Err(bad("invalid APV frame dimensions")); }
        if !(16..1<<20).contains(&w) || !(8..1<<20).contains(&h) { return Err(bad("invalid APV tile geometry")); }
        let (cols,rows) = (self.width.div_ceil(16),self.height.div_ceil(16));
        if cols.div_ceil(w)>20 || rows.div_ceil(h)>20 { return Err(bad("APV exceeds 20 tile rows or columns")); }
        if cols as u64*rows as u64*256*n as u64>1<<27 { return Err(no("APV padded frame exceeds sample budget")); }
        if !(30..=213).contains(&self.level) || !matches!(self.level%30,0|3) || self.band>3 {
            return Err(bad("invalid APV level or band"));
        }
        if let Some(m) = &self.matrices {
            if m.len()!=n || m.iter().flatten().any(|&v| v==0) { return Err(bad("invalid APV quantization matrix")); }
        }
        let mut result = Vec::new();
        for y in (0..rows).step_by(h) {
            for x in (0..cols).step_by(w) {
                result.push(Area { x,y,w:w.min(cols-x),h:h.min(rows-y) });
            }
        }
        Ok(result)
    }

    fn check_qp(&self,q:u8) -> R<()> {
        if q>51+6*(self.format.depth-8) { return Err(bad("APV tile QP exceeds depth-dependent range")); }
        Ok(())
    }

    fn validate(&self) -> R<Vec<Area>> {
        let areas = self.areas(self.tile_width,self.tile_height)?;
        let n = self.format.components()?;
        if self.tile_qps.len()!=areas.len() || self.planes.len()!=n { return Err(bad("wrong APV tile or component count")); }
        for row in &self.tile_qps {
            if row.len()!=n { return Err(bad("wrong APV QP count")); }
            for &q in row { self.check_qp(q)?; }
        }
        for (c,plane) in self.planes.iter().enumerate() {
            if plane.len()!=self.width*self.height/self.format.divisor(c) ||
               plane.iter().any(|&v| v>=1<<self.format.depth) { return Err(bad("invalid APV plane length or sample value")); }
        }
        Ok(areas)
    }

    fn scale(&self,t:usize,c:usize) -> Scale {
        let matrix = self.matrices.as_ref().map_or(&[16;64],|m| &m[c]);
        Scale::new(self.format.depth,self.tile_qps[t][c],matrix)
    }

    fn encode_tile(&self,idx:usize,area:Area,bytes:&mut Vec<u8>) -> R<u32> {
        let n = self.planes.len();
        let header = 5+n*5;
        let start = bytes.len();
        bytes.extend([0;4]);
        bytes.extend((header as u16).to_be_bytes());
        bytes.extend((idx as u16).to_be_bytes());
        bytes.resize(start+8+4*n,0);
        bytes.extend(&self.tile_qps[idx]);
        bytes.push(0);
        for (c,plane) in self.planes.iter().enumerate() {
            let div = self.format.divisor(c);
            let width = self.width/div;
            let scale = self.scale(idx,c);
            let blocks = (0..area.blocks(div)).map(|i| {
                let (x,y) = area.origin(i,div);
                scale.forward(std::array::from_fn(|j| {
                    let row = (y+j/8).min(self.height-1);
                    plane[row*width+(x+j%8).min(width-1)]
                }))
            });
            let coded = write_blocks(blocks);
            if bytes.len()+coded.len()>super::unit::LIMIT { return Err(no("APV compressed image exceeds 128 MiB")); }
            let pos = start+8+4*c;
            bytes[pos..pos+4].copy_from_slice(&(coded.len() as u32).to_be_bytes());
            bytes.extend(coded);
        }
        let size = (bytes.len()-start-4) as u32;
        bytes[start..start+4].copy_from_slice(&size.to_be_bytes());
        Ok(size)
    }

    pub(super) fn encode(&self) -> R<Vec<u8>> {
        let areas = self.validate()?;
        let mut bits = Writer::default();
        bits.put(self.format.profile.into(),8);
        bits.put(self.level.into(),8);
        bits.put(u32::from(self.band)<<5,8);
        bits.put(self.width as u32,24);
        bits.put(self.height as u32,24);
        bits.put(self.format.chroma.into(),4);
        bits.put((self.format.depth-8).into(),4);
        bits.put(self.distance_ms.into(),8);
        bits.put(0,16);
        bits.put(self.color.is_some() as u32,1);
        if let Some(color) = self.color {
            bits.put(color.primaries.into(),8);
            bits.put(color.transfer.into(),8);
            bits.put(color.matrix.into(),8);
            bits.put(color.full_range as u32,1);
        }
        bits.put(self.matrices.is_some() as u32,1);
        if let Some(matrices) = &self.matrices {
            for &x in matrices.iter().flatten() { bits.put(x.into(),8); }
        }
        bits.put(self.tile_width as u32,20);
        bits.put(self.tile_height as u32,20);
        bits.put(self.repeat_sizes as u32,1);
        let mut data = Vec::new();
        for (i,area) in areas.into_iter().enumerate() {
            let size = self.encode_tile(i,area,&mut data)?;
            if self.repeat_sizes { bits.put(size,32); }
        }
        bits.put(0,8);
        bits.data.extend(data);
        Ok(bits.data)
    }

    pub(super) fn decode(data:&[u8]) -> R<Self> {
        let mut b = Reader::new(data);
        let profile = b.get(8)? as u8;
        let level = b.get(8)? as u8;
        let band = b.get(3)? as u8;
        b.zero(5)?;
        let width = b.get(24)? as usize;
        let height = b.get(24)? as usize;
        let format = Format { profile,chroma:b.get(4)? as u8,depth:b.get(4)? as u8+8 };
        let n = format.components()?;
        let distance_ms = b.get(8)? as u8;
        b.zero(16)?;
        let color = if b.get(1)?!=0 {
            Some(Color { primaries:b.get(8)? as u8,transfer:b.get(8)? as u8,matrix:b.get(8)? as u8,full_range:b.get(1)?!=0 })
        } else { None };
        let matrices = if b.get(1)?!=0 {
            let mut m = vec![[0;64];n];
            for x in m.iter_mut().flatten() { *x = b.get(8)? as u8; }
            Some(m)
        } else { None };
        let tile_width = b.get(20)? as usize;
        let tile_height = b.get(20)? as usize;
        let repeat_sizes = b.get(1)?!=0;
        let mut pic = Self { width,height,format,distance_ms,level,band,color,matrices,tile_width,tile_height,
            repeat_sizes,tile_qps:Vec::new(),planes:Vec::new() };
        let areas = pic.areas(tile_width,tile_height)?;
        let mut copies = Vec::new();
        if repeat_sizes {
            for _ in &areas { copies.push(b.get(32)? as usize); }
        }
        b.zero(8)?;
        b.zero((8-b.pos%8)%8)?;
        // Check all bounded tile slices and coefficient streams before
        // allocating the planes, even for a very large advertised image.
        let mut parts = Vec::new();
        for (i,area) in areas.iter().enumerate() {
            let size = b.get(32)? as usize;
            if repeat_sizes && copies[i]!=size { return Err(bad("APV tile size copy differs")); }
            let mut tile = Reader::new(b.take(size)?);
            if tile.get(16)? as usize!=5+5*n || tile.get(16)? as usize!=i { return Err(bad("wrong APV tile size or index")); }
            let mut sizes = Vec::new();
            for _ in 0..n { sizes.push(tile.get(32)? as usize); }
            let qps = tile.take(n)?.to_vec();
            for &q in &qps { pic.check_qp(q)?; }
            pic.tile_qps.push(qps);
            tile.zero(8)?;
            for (c,size) in sizes.into_iter().enumerate() {
                let part = tile.take(size)?;
                read_blocks(part,area.blocks(format.divisor(c)),|_,_| {})?;
                parts.push(part);
            }
        }
        if data[b.pos/8..].iter().any(|&v| v!=255) { return Err(bad("invalid APV frame filler")); }
        for c in 0..n {
            let div = format.divisor(c);
            let w = width/div;
            let mut plane = vec![0;w*height];
            for (i,&area) in areas.iter().enumerate() {
                let scale = pic.scale(i,c);
                read_blocks(parts[i*n+c],area.blocks(div),|j,block| {
                    let (x,y) = area.origin(j,div);
                    place(&mut plane,w,x,y,scale.inverse(&block));
                })?;
            }
            pic.planes.push(plane);
        }
        Ok(pic)
    }
}
