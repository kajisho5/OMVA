//! AV1 low-overhead temporal units. Section numbers refer to the
//! AV1 Bitstream & Decoding Process Specification.

use crate::{bits::BitReader as Bits, corrupt, h264::{ColorInfo, Stated}, unsupported, PErr, R};
use std::sync::Arc;

mod sequence;
mod metadata;
mod header;
mod tiles;
mod params;
mod symbol;
mod tables;
mod cdf;
mod quant;
mod transform;
mod block;
mod grain;
use sequence::Sequence;
use header::{Header, References};
use tiles::Picture;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", message)
}

fn require(condition: bool, message: &str) -> R<()> {
    if condition { Ok(()) } else { Err(invalid(message)) }
}

fn align(b: &mut Bits) -> R<()> {
    let n = (8-b.position()%8)%8;
    require(b.read(n as u32)? == 0, "nonzero AV1 alignment bit")
}

fn trailing(b: &mut Bits) -> R<()> {
    require(b.flag()?, "missing AV1 trailing one bit")?;
    while b.remaining() != 0 {
        require(b.read(b.remaining().min(32) as u32)? == 0, "nonzero AV1 trailing bit")?;
    }
    Ok(())
}

fn ns(b: &mut Bits, n: u32) -> R<u32> {
    let w = n.ilog2();
    let m = (2 << w)-n;
    let v = b.read(w)?;
    Ok(if v < m { v } else { 2*v-m+b.read(1)? })
}

fn leb128(data: &mut &[u8]) -> R<usize> {
    let mut value = 0u64;
    for i in 0..8 {
        let (&byte, rest) = data.split_first().ok_or_else(|| invalid("truncated AV1 leb128"))?;
        *data = rest;
        value |= ((byte & 127) as u64) << (i*7);
        if byte < 128 {
            require(value <= u32::MAX as u64, "AV1 leb128 exceeds 32 bits")?;
            return Ok(value as usize);
        }
    }
    Err(invalid("AV1 leb128 exceeds eight bytes"))
}

#[derive(Default, Copy, Clone, PartialEq, Eq)]
struct Layer(u8);

impl Layer {
    fn included(self, op: u32) -> bool {
        op == 0 || (op >> (self.0 >> 5) & 1 != 0 && op >> (8+self.spatial()) & 1 != 0)
    }

    fn spatial(self) -> u8 { self.0 >> 3 & 3 }
}

struct Obu<'a> {
    kind: u8,
    layer: Option<Layer>,
    payload: &'a [u8],
}

impl<'a> Obu<'a> {
    fn read(data: &mut &'a [u8]) -> R<Self> {
        let (&h, rest) = data.split_first().ok_or_else(|| invalid("missing AV1 OBU"))?;
        require(h & 0x83 == 2, "invalid low-overhead AV1 OBU header")?;
        *data = rest;
        let layer = if h & 4 != 0 {
            let (&ext, rest) = data.split_first().ok_or_else(|| invalid("missing AV1 OBU extension"))?;
            require(ext & 7 == 0, "reserved AV1 extension bits")?;
            *data = rest;
            Some(Layer(ext))
        } else { None };
        let n = leb128(data)?;
        require(n <= data.len(), "truncated AV1 OBU payload")?;
        let (payload, rest) = data.split_at(n);
        *data = rest;
        Ok(Self { kind: h >> 3 & 15, layer, payload })
    }
}

/// The header of an OBU (§5.3), from its first bytes.
pub struct Head {
    pub kind: u8,
    pub has_size: bool,
    /// Where the payload begins, and how many bytes it has.
    pub payload: usize,
    pub size: usize,
}

impl Head {
    /// `left` is the number of bytes from its start to the end of the sample.
    pub fn read(data: &[u8], left: usize) -> R<Head> {
        let &first = data.first().ok_or_else(|| invalid("missing AV1 OBU"))?;
        require(first & 0x80 == 0,"AV1 OBU with the forbidden bit")?;
        let start = 1+(first >> 2 & 1) as usize;
        let mut rest = data.get(start..).ok_or_else(|| invalid("missing AV1 OBU extension"))?;
        let has_size = first & 2 != 0;
        let (payload,size) = if has_size {
            let size = leb128(&mut rest)?;
            (data.len()-rest.len(),size)
        } else { (start,left-start) };
        require(size <= left-payload,"truncated AV1 OBU payload")?;
        Ok(Head { kind:first >> 3 & 15,has_size,payload,size })
    }
}

/// What the first sequence header among the OBUs of `sample` states, and the number of the
/// kind of colours in H.264. `None` without one. The frame behind it can be smaller than the
/// header allows, and then its size counts.
pub fn stated(sample: &[u8]) -> R<Option<(Stated, u32)>> {
    let mut data = sample;
    while !data.is_empty() {
        let obu = Obu::read(&mut data)?;
        if obu.kind == 1 {
            let s = Sequence::read(&mut Bits::new(obu.payload))?;
            let chroma = match s.format.sub { _ if s.format.mono => 0, (1,1) => 1, (1,0) => 2, _ => 3 };
            // What cannot be read is reported when it is decoded.
            let sizes = Stream::default().unit(sample,|_,_,picture| Ok((picture.h.up,picture.h.height)));
            let (width,height) = sizes.ok().and_then(|sizes| sizes.last().copied()).unwrap_or(s.max);
            let stated = Stated { width,height,color:s.format.color,sample_aspect:None };
            return Ok(Some((stated,chroma)));
        }
    }
    Ok(None)
}

/// Whether decoding can begin with the frame whose header begins like this, if a sequence
/// header stands in front of it: a key frame that is shown, and which so replaces all others
/// (§7.20). A reduced header is always one.
pub fn is_key(header: &[u8], is_reduced: bool) -> bool {
    // Nothing that is shown again, the type 0, and shown.
    is_reduced || header.first().is_some_and(|byte| byte >> 4 == 1)
}

/// Whether a sequence header says that the frame headers are reduced.
pub fn is_reduced(header: &[u8]) -> bool {
    header.first().is_some_and(|byte| byte >> 3 & 1 == 1)
}

#[derive(Clone)]
pub struct Frame<T = u16> {
    pub source_index: u32,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub render_size: (u32, u32),
    pub depth: u32,
    pub subsampling: (u32, u32),
    pub planes: Vec<Vec<T>>,
    pub color: ColorInfo,
}

/// Native samples can be shared with a reference slot until grain is added.
#[derive(Clone)]
pub enum NativeFrame {
    Bytes(Arc<Frame<u8>>),
    Words(Arc<Frame>),
}

impl NativeFrame {
    pub fn random_access(&self) -> bool {
        match self { Self::Bytes(f) => f.random_access, Self::Words(f) => f.random_access }
    }

    pub fn dimensions(&self) -> (u32,u32) {
        match self { Self::Bytes(f) => (f.width,f.height), Self::Words(f) => (f.width,f.height) }
    }

    pub fn sample_count(&self) -> usize {
        match self {
            Self::Bytes(f) => f.planes.iter().map(Vec::len).sum(),
            Self::Words(f) => f.planes.iter().map(Vec::len).sum(),
        }
    }

    pub fn into_words(self) -> Frame {
        match self {
            Self::Words(f) => Arc::unwrap_or_clone(f),
            Self::Bytes(f) => Frame { source_index:f.source_index, random_access:f.random_access,
                width:f.width, height:f.height, render_size:f.render_size, depth:f.depth,
                subsampling:f.subsampling, color:f.color,
                planes:f.planes.iter().map(|p| p.iter().copied().map(u16::from).collect()).collect() },
        }
    }
}

trait Sample: Copy + Default + Send + Sync + Into<i32> {
    fn word(self) -> u16;
    fn clipped(value: u16) -> Self;
    fn native(f: Arc<Frame<Self>>) -> NativeFrame;
    fn get(f: &NativeFrame) -> Option<&Frame<Self>>;
}

impl Sample for u8 {
    fn word(self) -> u16 { self as u16 }
    fn clipped(value: u16) -> Self { value as u8 }
    fn native(f: Arc<Frame<Self>>) -> NativeFrame { NativeFrame::Bytes(f) }
    fn get(f: &NativeFrame) -> Option<&Frame<Self>> {
        if let NativeFrame::Bytes(f) = f { Some(f) } else { None }
    }
}

impl Sample for u16 {
    fn word(self) -> u16 { self }
    fn clipped(value: u16) -> Self { value }
    fn native(f: Arc<Frame<Self>>) -> NativeFrame { NativeFrame::Words(f) }
    fn get(f: &NativeFrame) -> Option<&Frame<Self>> {
        if let NativeFrame::Words(f) = f { Some(f) } else { None }
    }
}

#[derive(Clone,Default)]
struct Stream {
    sequence: Option<Arc<Sequence>>,
    refs: References,
    next: u32,
}

impl Stream {
    fn unit<T>(&mut self, input: &[u8], mut visit: impl FnMut(u32, &Sequence, Picture) -> R<T>) -> R<Vec<T>> {
        require(!input.is_empty(), "empty AV1 temporal unit")?;
        let index = self.next;
        let mut pending: Option<Picture> = None;
        let mut data = input;
        let mut pictures = 0;
        let mut shown = Vec::new();
        let mut last = None;
        let mut extension = None;
        let mut sequence_seen = false;
        let mut coded = 0u8;
        let mut displayed = 0u8;
        while !data.is_empty() {
            let byte = input.len()-data.len();
            let mut parse = || -> R<()> {
                let obu = Obu::read(&mut data)?;
                let mut b = Bits::new(obu.payload);
                if let Some(layer) = obu.layer {
                    require(!matches!(obu.kind,1 | 2 | 8),"extension on non-layer AV1 OBU")?;
                    require(self.sequence.as_ref().is_none_or(|s| s.op != 0),"extension in unlayered AV1 stream")?;
                    require(last.is_none_or(|prev: Layer| prev == layer || prev.spatial() < layer.spatial()),
                        "inconsistent AV1 layer order or temporal ID")?;
                    last = Some(layer);
                }
                match obu.kind {
                    1 => {
                        require(pending.is_none(), "AV1 sequence header between tiles")?;
                        require(sequence_seen || pictures == 0,"late AV1 sequence header")?;
                        let seq = Sequence::read(&mut b)?;
                        if self.sequence.as_ref().is_some_and(|s| s.identity != seq.identity) {
                            require(!sequence_seen,"different AV1 sequence headers in one unit")?;
                            self.refs = References::default();
                        }
                        sequence_seen = true;
                        self.sequence = Some(Arc::new(seq));
                        return Ok(());
                    }
                    2 => {
                        require(byte == 0 && obu.payload.is_empty(), "misplaced or nonempty AV1 temporal delimiter")?;
                        return Ok(());
                    }
                    3 | 4 | 6 | 7 | 8 => {}
                    5 => return metadata::read(obu.payload,obu.layer.is_some()),
                    15 => return require(obu.payload.is_empty() || obu.payload.iter().any(|&v| v != 0),
                        "missing AV1 padding trailing bit"),
                    _ => return Ok(()),
                }
                let s = self.sequence.as_ref().ok_or_else(|| invalid("missing AV1 sequence header"))?;
                if obu.layer.is_some_and(|l| !l.included(s.op)) { return Ok(()); }
                // §6.3.2 infers the base layer for absent extensions. The
                // AOM scalable streams use this form on their base frames.
                let layer = obu.layer.unwrap_or_default();
                let mask = 1 << layer.spatial();
                match obu.kind {
                    3 | 6 => {
                        require(pending.is_none(), "new AV1 header before final tile")?;
                        extension = obu.layer;
                        let first = self.refs.empty();
                        let h = self.refs.read(&mut b,s,layer)?;
                        require(!first || (h.key() && h.show && h.existing.is_none() && layer.0 >> 5 == 0),
                            "AV1 sequence does not begin with a shown key frame")?;
                        require(displayed & mask == 0 || (s.op == 0 && !h.show),
                            "extra frame after AV1 layer display")?;
                        coded |= mask;
                        if obu.kind == 3 {
                            trailing(&mut b)?;
                        } else {
                            require(h.existing.is_none(), "show_existing_frame inside AV1 frame OBU")?;
                            align(&mut b)?;
                        }
                        let mut pic = Picture { h, layer, header: obu.payload, tiles: Vec::new() };
                        if obu.kind == 6 { pic.group(&obu.payload[b.position()/8..],true)?; }
                        pending = Some(pic);
                    }
                    4 | 7 => {
                        let p = pending.as_mut().ok_or_else(|| invalid("missing AV1 frame header"))?;
                        require(p.layer == layer && extension == obu.layer, "different AV1 layers within frame")?;
                        if obu.kind == 7 {
                            require(obu.payload == p.header, "inconsistent redundant AV1 header")?;
                        } else {
                            p.group(obu.payload,false)?;
                        }
                    }
                    _ => return Err(unsupported("unsupported_element","AV1 large scale tile list")),
                }
                if pending.as_ref().is_some_and(|p| p.complete()) {
                    let p = pending.take().ok_or_else(|| invalid("missing AV1 picture"))?;
                    let h = p.h.clone();
                    require(!s.still || (index == 0 && pictures == 0 && h.key() && h.show && h.existing.is_none()),
                        "invalid AV1 still picture")?;
                    let output = visit(index,s,p)?;
                    // §7.18.1. Decode lower layers as references but display
                    // only the highest layer present in this temporal unit.
                    if h.show {
                        if mask > displayed {
                            shown.clear();
                            shown.push(output);
                        }
                        displayed |= mask;
                    }
                    self.refs.update(h);
                    pictures += 1;
                }
                Ok(())
            };
            parse().map_err(|mut e| {
                if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
                e.message = format!("AV1 temporal unit {index}, OBU at byte {byte}: {}",e.message);
                e
            })?;
        }
        require(pending.is_none(), "missing AV1 tiles at end of temporal unit")?;
        if coded != displayed {
            return Err(invalid(&format!("AV1 temporal unit {index} missing layer display")));
        }
        if pictures != 0 {
            self.next = index.checked_add(1).ok_or_else(|| invalid("AV1 temporal unit index overflow"))?;
        }
        Ok(shown)
    }
}

pub struct Decoder {
    stream: Stream,
    pictures: block::Slots,
    scratch: block::Scratch,
    grain: bool,
}

impl Decoder {
    pub fn new(has_grain: bool) -> Self {
        Self { stream: Stream::default(), pictures:block::Slots::default(), scratch:Default::default(), grain: has_grain }
    }

    pub fn decode(&mut self, unit: &[u8]) -> R<Vec<Frame>> {
        Ok(self.decode_native(unit)?.into_iter().map(NativeFrame::into_words).collect())
    }

    /// Decode a temporal unit without widening eight-bit output.
    pub fn decode_native(&mut self, unit: &[u8]) -> R<Vec<NativeFrame>> {
        // A late error (even after a complete hidden frame) must not
        // publish a partial refresh or advance the temporal unit index.
        let mut stream = self.stream.clone();
        let mut pictures = self.pictures.clone();
        let output = stream.unit(unit, |i,s,p| block::decode(i,s,p,self.grain,&mut pictures,&mut self.scratch))?;
        self.stream = stream;
        self.pictures = pictures;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    #[test]
    fn bounded_leb128() {
        let mut data = &[0x85,0x80,0,10][..];
        assert_eq!(leb128(&mut data).unwrap(),5);
        assert_eq!(data,[10]);
        assert_eq!(leb128(&mut &[255,255,255,255,15][..]).unwrap(),u32::MAX as usize);
        for bytes in [&[0x80][..],&[255,255,255,255,16],&[0x80;8]] {
            assert!(leb128(&mut &bytes[..]).is_err());
        }
    }

    #[test]
    fn non_power_of_two_codes() {
        for (i,code) in [0,2,4,6,7].into_iter().enumerate() {
            let data = [code << 5];
            let mut b = Bits::new(&data);
            assert_eq!(ns(&mut b,5).unwrap() as usize,i);
            assert_eq!(b.position(),if i < 3 { 2 } else { 3 });
        }
    }

    fn obu(kind: u8, mut w: BitWriter) -> Vec<u8> {
        w.flag(true);
        let bytes = w.finish();
        let mut out = vec![(kind << 3)+2,bytes.len() as u8];
        out.extend(bytes);
        out
    }

    fn still() -> Vec<u8> {
        let mut w = BitWriter::default();
        w.put(0,3);
        w.put(3,2);
        w.put(0,5);
        w.put(3,4);
        w.put(4,4);
        w.put(15,4);
        w.put(16,5);
        w.put(0,6);
        w.put(1,2); // 8 bits, monochrome
        w.put(0,3);
        obu(1,w)
    }

    #[test]
    fn separate_sequence_and_intra_header() {
        let mut st = Stream::default();
        let seq = still();
        assert!(st.unit(&seq,|_,_,_| Ok(())).unwrap().is_empty());
        let mut w = BitWriter::default();
        w.put(0,3); // CDF updates, no screen tools, default render size
        w.flag(true); // one uniformly spaced tile
        w.put(0,12); // zero quantizer and deltas, no matrices, segmentation or reduced transforms
        let mut unit = obu(3,w);
        unit.extend([0x22,1,0x80]);
        let out = st.unit(&unit,|index,s,p| {
            p.validate(s)?;
            assert_eq!(p.tiles,[&[0x80][..]]);
            Ok((index,p.h.key(),p.h.render,p.h.params.lossless))
        }).unwrap();
        assert_eq!(out,[(0,true,(16,17),[true;8])]);
        for end in 1..seq.len() {
            let e = Decoder::new(false).decode(&seq[..end]).err().unwrap();
            assert_eq!(e.code,"invalid_bitstream");
        }
    }

    #[test]
    fn failure_does_not_replace_the_sequence() {
        let mut decoder = Decoder::new(false);
        let mut data = still();
        data.extend([0x2a,2,1,128]); // truncated content light level
        let error = decoder.decode(&data).err().unwrap();
        assert!(error.message.contains("OBU at byte"));
        assert!(decoder.stream.sequence.is_none());
        decoder.decode(&still()).unwrap();
        for data in [&[0x16,0,0][..], &[0x36,0,0], &[0x7a,1,0]] {
            assert!(decoder.decode(data).is_err());
        }
        assert_eq!(decoder.stream.next,0);
        assert_eq!(decoder.stream.sequence.unwrap().max,(16,17));
    }

    #[test]
    fn duplicate_operating_point() {
        let mut bits = BitWriter::default();
        bits.put(0,7);
        bits.put(1,5);
        for _ in 0..2 { bits.put(257,12); bits.put(0,5); }
        let bytes = bits.finish();
        let err = Sequence::read(&mut Bits::new(&bytes)).err().unwrap();
        assert!(err.message.contains("duplicate"));
    }

    #[test]
    fn show_existing_key_refreshes_all_slots_only_once() {
        let mut st = Stream { sequence: Some(Arc::new(Sequence::default())), ..Stream::default() };
        st.refs.update(Arc::new(Header { showable:true, refresh:4, up:52, ..Header::default() }));
        let unit = [0x1a,1,0xa8];
        let out = st.unit(&unit,|_,_,p| Ok((p.h.existing,p.h.up))).unwrap();
        assert_eq!(out,[(Some(2),52)]);
        for i in 0..8 { assert_eq!(st.refs.get(i).unwrap().up,52); }
        assert!(st.unit(&unit,|_,_,_| Ok(())).is_err());
        let mut empty = Stream { sequence: Some(Arc::new(Sequence::default())), ..Stream::default() };
        assert!(empty.unit(&unit,|_,_,_| Ok(())).is_err());
    }

    #[test]
    fn level_applies_to_the_upscaled_picture() {
        let mut s = Sequence { level:1, ..Sequence::default() };
        assert!(s.limits(640,360).is_ok());
        assert!(s.limits(1280,720).is_err());
        s.level = 5;
        assert!(s.limits(1280,720).is_ok());
    }

    #[test]
    fn tile_groups_follow_raster_order() {
        let s = Sequence { sb:64, ..Sequence::default() };
        let mut h = Header { up:128,width:128,height:128,..Header::default() };
        h.layout = tiles::Layout::read(&mut Bits::new(&[0xe0]),&s,&h).unwrap();
        let mut pic = Picture { h:Arc::new(h),layer:Layer(0),header:&[],tiles:vec![] };
        assert!(pic.group(&[0xd8,0,1,2],false).is_err());
        pic.group(&[0x88,0,1,2],false).unwrap();
        assert!(!pic.complete());
        pic.group(&[0xd8,0,3,4],false).unwrap();
        assert!(pic.complete());
        assert_eq!(pic.tiles.iter().map(|v| v[0]).collect::<Vec<_>>(),[1,2,3,4]);
    }
}
