//! One arithmetic decoder per entry point. At a wavefront the next
//! row needs the bottom edge of each CTU and the second CTU's contexts.

use super::*;
use crate::parallel::{in_order, Helpers};
use std::sync::mpsc::{channel, Receiver, Sender};

struct Border<T> {
    samples: [Vec<T>; 3],
    blocks: Vec<Block>,
    ctu: filter::Ctu,
    contexts: Option<Contexts>,
}

struct Work<'a, T> {
    bytes: &'a [u8],
    last: bool,
    region: Tile,
    tile: usize,
    above: Option<Receiver<Border<T>>>,
    below: Option<Sender<Border<T>>>,
}

impl<T: Sample> Tree<'_, T> {
    fn border(&self, column: usize) -> Border<T> {
        let d = &self.data;
        let side = self.s.ctb as usize;
        let x = column*side;
        let w = (d.width-x).min(side);
        let mut samples = Default::default();
        let lines: &mut [Vec<T>; 3] = &mut samples;
        for (i,plane) in d.planes.iter().enumerate() {
            let sx = self.s.subsampling(i).0;
            let start = plane.len() - d.width/sx + x/sx;
            lines[i].extend_from_slice(&plane[start..start+w/sx]);
        }
        let start = d.blocks.len() - d.width/4 + x/4;
        let blocks = d.blocks[start..start+w/4].to_vec();
        let ctu = d.ctus[d.ctus.len()-1];
        let contexts = (column == 1).then(|| self.c.contexts.clone());
        Border { samples, blocks, ctu, contexts }
    }

    fn import(&mut self, column: usize, border: Border<T>) {
        let side = self.s.ctb as usize;
        let x = column*side;
        let d = &mut self.data;
        for (i, plane) in d.planes.iter_mut().enumerate() {
            let (sx,sy) = self.s.subsampling(i);
            let start = (side/sy-1)*(d.width/sx) + x/sx;
            plane[start..start+border.samples[i].len()].copy_from_slice(&border.samples[i]);
        }
        let start = (side/4-1)*(d.width/4) + x/4;
        d.blocks[start..start+border.blocks.len()].copy_from_slice(&border.blocks);
        d.ctus[column] = border.ctu;
        if let Some(contexts) = border.contexts { self.c.contexts = contexts; }
    }
}

struct Piece<T> {
    region: Tile,
    top: usize,
    data: PictureData<T>,
}

impl<T: Sample> Piece<T> {
    fn append(self, output: &mut PictureData<T>, s: &Sps) -> R<()> {
        let side = s.ctb as usize;
        let x = self.region.x*side;
        let y = self.region.y*side;
        let d = self.data;
        let rows = d.height-self.top;
        if d.width != output.width { output.row(s,y+rows-1)?; }
        fn put<T: Copy>(dst: &mut Vec<T>, src: &[T], stride: usize, width: usize, x: usize, y: usize) {
            if width == stride {
                dst.extend_from_slice(src);
            } else {
                for (i,row) in src.chunks_exact(width).enumerate() {
                    let start = (y+i)*stride + x;
                    dst[start..start+width].copy_from_slice(row);
                }
            }
        }
        for (i, plane) in d.planes.iter().enumerate() {
            let (sx,sy) = s.subsampling(i);
            let start = self.top/sy * (d.width/sx);
            put(&mut output.planes[i], &plane[start..], output.width/sx, d.width/sx, x/sx, y/sy);
        }
        let width = d.width.div_ceil(side);
        let full = output.width.div_ceil(side);
        if width != full {
            let size = self.region.bottom*full;
            if output.ctus.len() < size { output.ctus.resize(size,filter::Ctu::default()); }
        }
        put(&mut output.ctus,&d.ctus[self.top/side*width..],full,width,x/side,y/side);
        put(&mut output.blocks,&d.blocks[self.top/4*(d.width/4)..],output.width/4,d.width/4,x/4,y/4);
        Ok(())
    }
}

fn piece<T: Sample>(s: &Sps, p: &Pps, slice: &Slice, lists: &Lists<'_, T>, work: Work<'_, T>) -> R<Piece<T>> {
    let t = work.region;
    let side = s.ctb as usize;
    // The upper CTB row is local padding. Import only its last sample
    // line and block row, the ones visible to prediction.
    let top = if work.above.is_some() { side } else { 0 };
    let origin = (t.x*side,t.y*side-top);
    let mut data = PictureData::new(s);
    data.width = (t.right*side).min(data.width)-origin.0;
    data.height = (t.bottom*side).min(data.height)-origin.1;
    let cols = t.right-t.x;
    if top != 0 { data.ctus.resize(cols,filter::Ctu::default()); }
    let c = Cabac::new(work.bytes,Contexts::new(slice.init,slice.qp))?;
    let mut tree = Tree { s, p, slice, lists: lists.clone(), c, data: &mut data, qp: slice.qp,
        region: (0,work.tile), origin, delta_pending: false, chroma_pending: false, offsets: [0; 2] };
    let mut received = 0;
    for j in t.y..t.bottom {
        let y = j*side-origin.1;
        tree.data.row(s,y)?;
        for col in 0..cols {
            if let Some(rx) = &work.above {
                while received < (col+2).min(cols) {
                    let b = rx.recv().map_err(|_| invalid("missing preceding HEVC wavefront row"))?;
                    tree.import(received,b);
                    received += 1;
                }
            }
            let addr = j * s.grid().0 as usize + t.x + col;
            tree.read_filters(y/side*cols+col,0,work.tile)?;
            tree.coding_tree(col*side,y,side,0).map_err(|mut e| {
                e.message = format!("CTU {addr}, bit {}: {}",tree.c.bits.0.position(),e.message);
                e
            })?;
            let end = col+1 == cols && j+1 == t.bottom;
            require(tree.c.terminate()? == (end && work.last),"wrong HEVC subset end")?;
            if let Some(tx) = &work.below {
                // A receiver can stop early on a decoding error. Its
                // result will be collected in tile scan order.
                let _ = tx.send(tree.border(col));
            }
        }
    }
    if !work.last { require(tree.c.terminate()?, "missing end_of_subset_one_bit")?; }
    trailing(work.bytes,tree.c.bits.0.position(),work.last)?;
    Ok(Piece { region: t, top, data })
}

pub(super) fn decode<T: Sample>(s: &Sps, p: &Pps, segment: &Segment, lists: Lists<'_, T>, tiles: &[Tile],
                     data: &mut PictureData<T>, helpers: &Helpers) -> R<()> {
    let slice = &segment.slice;
    let parts = tiles.iter().map(|t| if p.sync { t.bottom-t.y } else { 1 }).sum::<usize>();
    require(parts == slice.starts.len()+1, "wrong HEVC entry point count")?;
    in_order(helpers, |work| piece(s,p,slice,&lists,work), |result| result?.append(data,s), |push,_| {
        let mut starts = slice.starts.iter().copied().chain([segment.data.len()]);
        let mut start = 0;
        for (tile,&rect) in tiles.iter().enumerate() {
            let mut above = None;
            let step = if p.sync { 1 } else { rect.bottom-rect.y };
            for y in (rect.y..rect.bottom).step_by(step) {
                let region = Tile { y, bottom: y+step, ..rect };
                let (below,next) = if region.bottom < rect.bottom {
                    let (tx,rx) = channel();
                    (Some(tx),Some(rx))
                } else { (None,None) };
                let end = starts.next().ok_or_else(|| invalid("missing HEVC entry point"))?;
                let bytes = &segment.data[start..end];
                let last = end == segment.data.len();
                push(Work { bytes, last, region, tile, above, below },bytes.len())?;
                start = end;
                above = next;
            }
        }
        Ok(())
    })
}
