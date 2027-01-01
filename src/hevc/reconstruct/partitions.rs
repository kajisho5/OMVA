//! Tile scan (§6.5.1), subset boundaries and CABAC synchronization (§9.3.2).

use super::*;
mod workers;

#[derive(Clone, Copy)]
struct Tile {
    x: usize,
    y: usize,
    right: usize,
    bottom: usize,
}

fn boundaries(n: usize, count: usize, sizes: &[usize]) -> R<Vec<usize>> {
    require(count > 0 && count <= n, "invalid HEVC tile count")?;
    let mut ends = vec![0];
    let mut last = 0;
    for i in 1..count {
        last = if sizes.is_empty() { i*n/count } else { last+sizes[i-1] };
        require(last < n, "HEVC tile extends beyond picture")?;
        ends.push(last);
    }
    ends.push(n);
    Ok(ends)
}

fn tiles(p: &Pps, width: usize, height: usize) -> R<Vec<Tile>> {
    let [nx,ny] = if p.tiles { p.tile_counts } else { [1,1] };
    let cols = boundaries(width,nx,&p.tile_sizes[0])?;
    let rows = boundaries(height,ny,&p.tile_sizes[1])?;
    let mut out = Vec::new();
    for y in rows.windows(2) {
        for x in cols.windows(2) {
            out.push(Tile { x: x[0], y: y[0], right: x[1], bottom: y[1] });
        }
    }
    Ok(out)
}

// The last bit read into the CABAC offset is the stop or alignment
// bit (§9.3.5.6). Only the final subset can have cabac_zero_word padding.
fn trailing(bytes: &[u8], position: usize, last: bool) -> R<()> {
    let end = position.div_ceil(8);
    require(end > 0 && end <= bytes.len(), "missing HEVC CABAC trailing bits")?;
    let mask = 1u8 << ((8-position%8)%8);
    require(bytes[end-1] & (mask | (mask-1)) == mask, "invalid HEVC CABAC alignment")?;
    let extra = &bytes[end..];
    require(extra.is_empty() || (last && extra.len() % 2 == 0 && extra.iter().all(|&b| b == 0)),
        "data after HEVC CABAC termination")
}

pub(super) fn decode(s: &Sps, p: &Pps, pic: &Picture, poc: i32, ready: &BTreeMap<u32, Saved>,
                     buffer: &order::Buffer, data: &mut PictureData, helpers: &Helpers) -> R<()> {
    let (w,h) = s.grid();
    let width = w as usize;
    let side = s.ctb as usize;
    let tiles = tiles(p,width,h as usize)?;
    if helpers.free() > 0 && pic.segments.len() == 1 && !pic.segments[0].slice.starts.is_empty() {
        let segment = &pic.segments[0];
        let lists = Lists::new(s,&segment.slice,poc,ready,buffer)?;
        return workers::decode(s,p,segment,lists,&tiles,data,helpers);
    }
    let mut scan = tiles.iter().enumerate().flat_map(|(i, t)| {
        (t.y..t.bottom).flat_map(move |y| (t.x..t.right).map(move |x| (i,x,y)))
    }).peekable();
    let mut slice_id = 0;
    let mut qp = 0;
    let mut saved = None;
    let mut wave = None;
    for (segment_id, segment) in pic.segments.iter().enumerate() {
        let slice = &segment.slice;
        let lists = Lists::new(s, slice, poc, ready, buffer)?;
        require(scan.peek().is_some_and(|&(_,x,y)| y*width+x == slice.address), "slice outside tile scan order")?;
        if !slice.dependent {
            slice_id = segment_id;
            qp = slice.qp;
            saved = None;
            wave = None;
        }
        let initial = || Contexts::new(slice.init, slice.qp);
        let mut starts = slice.starts.iter().copied().chain([segment.data.len()]);
        let mut start = 0;
        let mut end = starts.next().ok_or_else(|| invalid("empty segment"))?;
        let c = Cabac::new(&segment.data[..end], saved.take().unwrap_or_else(initial))?;
        let mut tree = Tree { s, p, slice, lists, c, data, qp, region: (slice_id,0), origin: (0,0),
            delta_pending: false, chroma_pending: false, offsets: [0; 2] };
        loop {
            let (tile,x,y) = scan.next().ok_or_else(|| invalid("CTU past end of picture"))?;
            let addr = y*width+x;
            let t = tiles[tile];
            tree.region = (slice_id,tile);
            if x == t.x {
                if y == t.y {
                    wave = None;
                    tree.c.contexts = initial();
                    tree.qp = slice.qp;
                } else if p.sync {
                    tree.c.contexts = wave.take().unwrap_or_else(initial);
                    tree.qp = slice.qp;
                }
            }
            tree.data.row(s,y*side)?;
            tree.read_filters(addr,slice_id,tile)?;
            tree.coding_tree(x*side, y*side, side, 0).map_err(|mut e| {
                e.message = format!("segment {segment_id} CTU {addr}, bit {}: {}", tree.c.bits.0.position(), e.message);
                e
            })?;
            if p.sync && x == t.x+1 { wave = Some(tree.c.contexts.clone()); }
            if tree.c.terminate()? {
                require(starts.next().is_none(), "unused HEVC entry points")?;
                trailing(&segment.data[start..end],tree.c.bits.0.position(),true)?;
                saved = Some(tree.c.contexts);
                qp = tree.qp;
                break;
            }
            if x+1 == t.right && (p.sync || y+1 == t.bottom) {
                require(tree.c.terminate()?, "missing end_of_subset_one_bit")?;
                trailing(&segment.data[start..end],tree.c.bits.0.position(),false)?;
                start = end;
                end = starts.next().ok_or_else(|| invalid("missing HEVC entry point"))?;
                tree.c = Cabac::new(&segment.data[start..end],initial())?;
            }
        }
    }
    require(scan.next().is_none(), "HEVC slice ended before final CTU")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabac_stop_and_alignment() {
        assert!(trailing(&[0x88], 5, false).is_ok());
        assert!(trailing(&[0x80], 5, false).is_err());
        assert!(trailing(&[0x89], 5, false).is_err());
        assert!(trailing(&[0x88,0,0], 5, true).is_ok());
        assert!(trailing(&[0x88,0,0], 5, false).is_err());
        assert!(trailing(&[0x88,0], 5, true).is_err());
    }

    #[test]
    fn tile_boundaries() {
        assert_eq!(boundaries(11,3,&[]).unwrap(), [0,3,7,11]);
        assert_eq!(boundaries(11,3,&[5,2]).unwrap(), [0,5,7,11]);
        assert!(boundaries(11,3,&[5,6]).is_err());
    }
}
