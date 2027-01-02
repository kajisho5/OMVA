//! VP9 chunks and superframes. Sections refer to the WebM bitstream
//! and decoding process specification v0.7.

use crate::{bits::BitReader as Bits, corrupt, h264::{ColorInfo, Stated}, PErr, R};

mod header;
mod defaults;
mod tables;
mod symbol;
mod transform;
mod intra;
mod coef;
mod tile;
use header::{Header, State};

fn invalid(why: &str) -> PErr { corrupt("invalid_bitstream",why) }

fn require(ok: bool, why: &str) -> R<()> {
    if ok { Ok(()) } else { Err(invalid(why)) }
}

// Annex B. The two copies of the marker delimit little-endian byte
// counts. Reject an index that leaves a gap as well as an overrun.
fn split(data: &[u8]) -> R<Vec<&[u8]>> {
    require(data.len() <= usize::MAX/8,"VP9 chunk bit length exceeds address space")?;
    let &m = data.last().ok_or_else(|| invalid("empty VP9 chunk"))?;
    if m >> 5 != 6 { return Ok(vec![data]); }
    let n = (m as usize & 7)+1;
    let bytes = (m as usize >> 3 & 3)+1;
    let start = data.len().checked_sub(2+n*bytes).ok_or_else(|| invalid("truncated VP9 superframe index"))?;
    let (mut payload,index) = data.split_at(start);
    require(index[0] == m,"inconsistent VP9 superframe markers")?;
    let mut frames = Vec::with_capacity(n);
    for size in index[1..index.len()-1].chunks_exact(bytes) {
        let mut word = [0;4];
        word[..bytes].copy_from_slice(size);
        let len = u32::from_le_bytes(word) as usize;
        require(len != 0 && len <= payload.len(),"empty or truncated VP9 subframe")?;
        let (frame,rest) = payload.split_at(len);
        require(frame[len-1] >> 5 != 6,"VP9 frame ends in a superframe marker")?;
        frames.push(frame);
        payload = rest;
    }
    require(payload.is_empty(),"bytes left before VP9 superframe index")?;
    Ok(frames)
}

/// The colours of a `color_space` (§7.2.2) in the numbers of H.273.
pub fn color(space: u32, full_range: bool) -> ColorInfo {
    let matrix_coefficients = match space {
        1 | 3 => Some(6),
        2 => Some(1),
        4 => Some(7),
        5 => Some(9),
        7 => Some(0),
        _ => None,
    };
    ColorInfo { matrix_coefficients,full_range,..ColorInfo::default() }
}

/// What the picture that a chunk shows states, and the number of the kind of colours in
/// H.264. If it shows none, its first one counts, because the next chunk can show that again.
/// The chunk has to begin with a key frame, else there is `None`.
pub fn stated(chunk: &[u8]) -> R<Option<(Stated, u32)>> {
    if !is_key(chunk) { return Ok(None); }
    let mut state = State::default();
    let mut shown = None;
    for frame in split(chunk)? {
        let h = state.read(&mut Bits::new(frame))?;
        if h.show || shown.is_none() {
            let f = h.format;
            let chroma = match f.sub { (1,1) => 1, (1,0) => 2, (0,0) => 3, _ => 4 };
            let color = color(f.space,f.full);
            shown = Some((Stated { width:h.width,height:h.height,color,sample_aspect:None },chroma));
        }
        state.update(h);
    }
    Ok(shown)
}

/// Whether a chunk begins with a key frame, which replaces all others. Its first byte says so
/// (§6.2), and for the profile 3 the second one.
pub fn is_key(chunk: &[u8]) -> bool {
    let word = (chunk.first().map_or(0,|&b| b as u32) << 8) | chunk.get(1).map_or(0,|&b| b as u32);
    let at = 12-(word >> 12 & 3 == 3) as u32;
    // The marker, and behind the profile nothing that is shown again, and the type 0.
    word >> 14 == 2 && word >> (at-2) & 3 == 0
}

#[derive(Clone)]
pub struct Frame<T = u16> {
    pub source_index: u32,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub render_size: (u32,u32),
    pub depth: u32,
    pub subsampling: (u32,u32),
    pub color_space: u32,
    pub full_range: bool,
    pub planes: Vec<Vec<T>>,
}

/// Samples at their coded precision. The picture and the reference slots
/// share the same allocation until the last use of the picture.
#[derive(Clone)]
pub enum NativeFrame {
    Byte(std::sync::Arc<Frame<u8>>),
    Wide(std::sync::Arc<Frame>),
}

impl NativeFrame {
    /// The original public interface uses one word per sample at every depth.
    fn into_words(self) -> Frame {
        match self {
            Self::Wide(f) => std::sync::Arc::unwrap_or_clone(f),
            Self::Byte(f) => Frame {
                source_index:f.source_index, random_access:f.random_access,
                width:f.width, height:f.height, render_size:f.render_size,
                depth:f.depth, subsampling:f.subsampling, color_space:f.color_space, full_range:f.full_range,
                planes:f.planes.iter().map(|row| row.iter().copied().map(u16::from).collect()).collect(),
            },
        }
    }
}

#[derive(Default)]
pub struct Decoder {
    state: State,
    contexts: symbol::Contexts,
    strips: (Vec<tile::Picture<u8>>,Vec<tile::Picture<u16>>),
    byte: tile::Saved<u8>,
    wide: tile::Saved<u16>,
    index: u32,
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    fn chunk<T>(&mut self, data: &[u8], mut visit: impl FnMut(u32,&Header,&[u8],&[&[u8]]) -> R<T>) -> R<Vec<T>> {
        let mut state = self.state.clone();
        let mut output = Vec::new();
        let mut offset = 0;
        let mut parse = || -> R<()> {
            for bytes in split(data)? {
                let mut bits = Bits::new(bytes);
                let h = state.read(&mut bits)?;
                let (compressed,tiles) = h.partitions(&bytes[bits.position()/8..])?;
                let frame = visit(self.index,&h,compressed,&tiles)?;
                if h.show { output.push(frame); }
                state.update(h);
                offset += bytes.len();
            }
            Ok(())
        };
        parse().map_err(|mut e| {
            if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
            e.message = format!("VP9 chunk {}, frame at byte {offset}: {}",self.index,e.message);
            e
        })?;
        self.index = self.index.checked_add(1).ok_or_else(|| invalid("VP9 chunk index overflow"))?;
        self.state = state;
        Ok(output)
    }

    /// Decode one chunk, including any hidden frames on which its output depends.
    pub fn decode(&mut self, data: &[u8]) -> R<Vec<Frame>> {
        Ok(self.decode_native(data)?.into_iter().map(NativeFrame::into_words).collect())
    }

    /// Decode without widening byte samples for the word-oriented interface.
    pub fn decode_native(&mut self, data: &[u8]) -> R<Vec<NativeFrame>> {
        let mut contexts = self.contexts.clone();
        let mut strips = std::mem::take(&mut self.strips);
        let (mut byte,mut wide) = (self.byte.clone(),self.wide.clone());
        let output = self.chunk(data,|index,h,c,tiles| {
            if let Some(i) = h.existing {
                return if h.format.depth == 8 {
                    byte.redisplay(index,i).map(|f| NativeFrame::Byte(f.into()))
                } else {
                    wide.redisplay(index,i).map(|f| NativeFrame::Wide(f.into()))
                };
            }
            let mut m = contexts.load(h,c)?;
            // A hidden intra-only frame can replace just a subset of the
            // slots with a different format. Retire the other copies too.
            let frame = if h.format.depth == 8 {
                wide.forget(h.refresh);
                NativeFrame::Byte(tile::decode(index,h,&mut m,tiles,&mut byte,&mut strips.0)?)
            } else {
                byte.forget(h.refresh);
                NativeFrame::Wide(tile::decode(index,h,&mut m,tiles,&mut wide,&mut strips.1)?)
            };
            contexts.update(h,m);
            Ok(frame)
        })?;
        self.strips = strips;
        self.byte = byte;
        self.wide = wide;
        self.contexts = contexts;
        Ok(output)
    }
}

#[test]
fn superframe_lengths() {
    let a = [0x88,0x89,0xc9,1,0,1,0,0xc9];
    assert_eq!(split(&a).unwrap(),[&a[0..1],&a[1..2]]);
    for i in [2,3,5,6] {
        let mut bad = a;
        bad[i] ^= 1;
        assert!(split(&bad).is_err());
    }
    assert!(split(&[]).is_err());
    assert!(split(&[0xc0]).is_err());
    assert_eq!(split(&[8,0xc0,1,0xc0]).unwrap(),[&[8][..]]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    fn key() -> Vec<u8> { header(1) }

    fn header(length: u32) -> Vec<u8> {
        let mut b = BitWriter::default();
        b.put(0x82498342,32);
        b.put(2,4);
        b.put(48,16);
        b.put(22,16);
        b.flag(false);
        b.put(15,4);
        b.put(5,6);
        b.put(2,3);
        b.flag(false);
        b.put(3,8);
        b.put(0,5); // no offsets, segments or extra tile rows
        b.put(length,16);
        let mut data = b.finish();
        data.extend([0,0]);
        data
    }

    #[test]
    fn key_and_redisplay() {
        let mut d = Decoder::new();
        let data = key();
        let shown = d.chunk(&data,|i,h,c,t| {
            assert_eq!(c,[0]);
            assert_eq!(t,[&[0][..]]);
            assert!(h.key && h.intra && h.parallel && h.save);
            assert_eq!((h.level,h.sharp,h.q,h.context),(5,2,3,0));
            assert_eq!(h.params.deltas,[1,0,-1,-1,0,0]);
            Ok((i,h.render,h.format.depth))
        }).unwrap();
        assert_eq!(shown,[(0,(49,23),8)]);
        for j in 0..8 {
            let out = d.chunk(&[0x88+j,0],|i,h,_,_| Ok((i,h.existing,h.width,h.height))).unwrap();
            assert_eq!(out,[(j as u32+1,Some(j as usize),49,23)]);
        }
        assert!(d.chunk(&[0x88,1],|_,_,_,_| Ok(())).is_err());
        let err = Decoder::new().decode(&[0x88]).err().unwrap();
        assert_eq!(err.code,"invalid_bitstream");
        assert!(err.message.contains("slot 0"));
    }

    #[test]
    fn header_limits_and_rollback() {
        let data = key();
        let mut d = Decoder::new();
        for i in 0..data.len() { assert!(d.chunk(&data[..i],|_,_,_,_| Ok(())).is_err()); }
        for i in 0..4 {
            let mut bad = data.clone();
            bad[i] ^= 128;
            assert!(d.chunk(&bad,|_,_,_,_| Ok(())).is_err());
        }
        let mut big = data.clone();
        big[4..9].fill(255);
        big[4] = 0x0f;
        big[8] = 0xf0;
        let e = d.chunk(&big,|_,_,_,_| Ok(())).unwrap_err();
        assert!(e.message.contains("level"));
        let mut both = data.clone();
        both.extend([0,0xc1,data.len() as u8,1,0xc1]);
        assert!(d.chunk(&both,|_,_,_,_| Ok(())).is_err());
        assert!(d.chunk(&[0x88],|_,_,_,_| Ok(())).is_err());
        assert_eq!(d.index,0);
    }

    #[test]
    fn failed_tile_does_not_refresh_slots() {
        // Zero decisions select DC prediction, no coefficients, no
        // subdivision other than the mandatory splits at the edges.
        let mut data = header(8);
        data.extend([0;32]);
        let mut d = Decoder::new();
        let mut broken = data.clone();
        broken.push(1);
        let mut both = data.clone();
        both.extend(&broken);
        both.extend([0xc1,data.len() as u8,broken.len() as u8,0xc1]);
        let err = d.decode(&both).err().unwrap();
        assert!(err.message.contains("padding"));
        assert!(d.decode(&[0x88]).is_err());
        let frames = d.decode(&data).unwrap();
        assert_eq!(frames[0].source_index,0);
        assert!(frames[0].planes.iter().flatten().all(|&v| v == 128));
        for n in 0..8 { assert!(d.decode(&broken[..n]).is_err()); }
        let shown = d.decode(&[0x8f]).unwrap();
        assert_eq!(shown[0].source_index,1);
        assert_eq!(shown[0].planes,frames[0].planes);
    }

    #[test]
    fn tile_lengths_are_big_endian() {
        let h = Header { length:1,cols:1,..Header::default() };
        let bytes = [9,0,0,0,2,8,1,2];
        let (header,tiles) = h.partitions(&bytes).unwrap();
        assert_eq!(header,[9]);
        assert_eq!(tiles,[&[8,1][..],&[2][..]]);
        assert!(h.partitions(&bytes[..7]).is_err());
        assert!(h.partitions(&[9,255,255,255,255,1,1]).is_err());
    }
}
