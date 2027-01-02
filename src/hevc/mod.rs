//! HEVC base-layer decoder. Clause numbers refer to ITU-T H.265 (01/2026).

mod headers;
mod hash;
mod residual;
mod reconstruct;
mod cabac;
mod tables;
mod intra;
mod transform;
mod order;
mod syntax;

use crate::{corrupt, unsupported, PErr, R};
use crate::h264::ColorInfo;
use headers::{Pps, Slice, Sps, Vps};
use reconstruct::Slot;
use syntax::{Bits, Nal};
use std::collections::BTreeMap;
use std::sync::Arc;
use crate::parallel::{self, Helpers};

fn invalid(why: &str) -> PErr {
    corrupt("invalid_bitstream", why)
}

fn require(ok: bool, why: &str) -> R<()> {
    if ok { Ok(()) } else { Err(invalid(why)) }
}

#[derive(Clone)]
pub struct Frame<T = u16> {
    pub source_index: u32,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub depths: [u32; 2],
    pub chroma_format: u32,
    pub planes: Vec<Vec<T>>,
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16, u16)>,
    /// The odd lines were taken at another moment than the even ones, or may have been.
    pub is_interlaced: bool,
}

/// A picture with its samples in the size that the decoder keeps them in: bytes if luma and
/// colours have 8 bits.
#[derive(Clone)]
pub enum NativeFrame {
    Bytes(Frame<u8>),
    Words(Frame),
}

pub use syntax::access_units;

#[derive(Default)]
pub struct Decoder {
    vps: BTreeMap<u32, Vps>,
    sps: BTreeMap<u32, Arc<Sps>>,
    pps: BTreeMap<u32, Arc<Pps>>,
    next: u32,
    check_hashes: bool,
    ready: BTreeMap<u32, Arc<Slot>>,
    buffer: order::Buffer,
}

struct Picture {
    nal: Nal,
    pps: u32,
    hash: Option<Vec<u8>>,
    segments: Vec<Segment>,
}

struct Segment {
    slice: Slice,
    data: Vec<u8>,
}

/// The head of a picture, read in decoding order. It can be decoded at any time and on
/// any thread: what it needs of other pictures, it waits for. If it is dropped
/// instead, the pictures that refer to it fail.
pub struct Task {
    index: u32,
    pic: Picture,
    p: Arc<Pps>,
    s: Arc<Sps>,
    slot: Arc<Slot>,
    references: Vec<Arc<Slot>>,
    /// The pictures that are to be shown next as soon as this one is decoded.
    shown: Vec<(u32, Arc<Slot>)>,
}

impl Task {
    /// Whether the stream wants the picture to be shown.
    pub fn is_shown(&self) -> bool {
        self.pic.segments[0].slice.output
    }

    /// Whether the picture is one field of an interlaced frame.
    pub fn is_field(&self) -> bool {
        self.s.is_fields
    }

    /// Whether the planes are G, B and R (E.3.1, matrix_coeffs 0).
    pub fn is_rgb(&self) -> bool {
        self.s.format == 3 && self.s.color.matrix_coefficients == Some(0)
    }

    pub fn run(self, helpers: &Helpers) -> R<Decoded> {
        let saved = reconstruct::picture(&self.s, &self.p, &self.pic, self.index, self.slot.poc, &self.references, helpers)
            .map_err(|mut e| {
                if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
                e.message = format!("HEVC picture {}: {}", self.index, e.message);
                e
            })?;
        self.slot.set(Some(saved));
        Ok(Decoded { index: self.index, slot: self.slot.clone() })
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Without effect if it has been decoded.
        self.slot.set(None);
    }
}

/// A decoded picture.
pub struct Decoded {
    index: u32,
    slot: Arc<Slot>,
}

/// The luma samples of a picture, where the decoder has written them. The row `y`
/// begins at `y * stride`.
pub struct Luma<'a> {
    pub data: LumaData<'a>,
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub full_range: bool,
}

#[derive(Debug, PartialEq)]
pub enum LumaData<'a> {
    Bytes(&'a [u8]),
    Words(&'a [u16]),
}

impl Decoded {
    pub fn frame(&self) -> R<Frame> {
        Ok(self.slot.get(&Helpers::new(0))?.frame(self.index))
    }

    /// The same without making words of bytes.
    pub fn native(&self) -> R<NativeFrame> {
        Ok(self.slot.get(&Helpers::new(0))?.native(self.index))
    }

    /// Write cropped planar samples in display format, low byte first.
    pub fn write_planar(&self, out: &mut impl std::io::Write) -> R<()> {
        self.slot.get(&Helpers::new(0))?.write_planar(out)
    }

    pub fn luma(&self) -> R<Luma<'_>> {
        Ok(self.slot.get(&Helpers::new(0))?.luma())
    }
}

/// What a sequence parameter set states about the pictures.
pub struct Stated {
    pub width: u32,
    pub height: u32,
    pub depths: [u32; 2],
    pub chroma_format: u32,
    pub is_fields: bool,
    /// The layers in time: pictures of one of them refer only to those of the same and
    /// of lower ones.
    pub temporal_layers: u32,
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16, u16)>,
}

/// Read a sequence parameter set, with its NAL unit header. `None` if it belongs to
/// another layer than the base layer.
pub fn stated(unit: &[u8]) -> R<Option<Stated>> {
    let nal = Nal::parse(unit)?;
    require(nal.kind == 33, "not a sequence parameter set")?;
    if nal.layer != 0 { return Ok(None); }
    let data = syntax::rbsp(&unit[2..])?;
    let (_, s) = Sps::read(&mut Bits::new(&data)?)?;
    let [left, right, top, bottom] = s.crop;
    Ok(Some(Stated { width: s.width - left - right, height: s.height - top - bottom, depths: s.depths,
        chroma_format: s.format, is_fields: s.is_fields, temporal_layers: s.layers + 1, color: s.color,
        sample_aspect: s.aspect }))
}

impl Decoder {
    pub fn new() -> Decoder {
        Self::default()
    }

    /// Require a decoded picture hash in every access unit containing a picture.
    pub fn require_hashes(&mut self) {
        self.check_hashes = true;
    }

    fn unit(&mut self, bytes: &[u8], pic: &mut Option<Picture>, end: &mut bool) -> R<()> {
        let nal = Nal::parse(bytes)?;
        if nal.layer != 0 { return Ok(()); }
        let data = syntax::rbsp(&bytes[2..])?;
        let mut b = Bits::new(&data)?;
        let mut parse = |b: &mut Bits| -> R<()> {
            match nal.kind {
                32..=34 if pic.is_some() => return Err(invalid("parameter set after picture")),
                32 => {
                    let (id, v) = Vps::read(b)?;
                    self.vps.insert(id, v);
                }
                33 => {
                    let (id, s) = Sps::read(b)?;
                    self.sps.insert(id, Arc::new(s));
                }
                34 => {
                    let (id, p) = Pps::read(b)?;
                    self.pps.insert(id, Arc::new(p));
                }
                35 => {
                    require(b.u(3)? <= 2, "invalid AUD picture type")?;
                    b.end()?;
                }
                // It belongs to the picture in front. Some programs write it into the next access
                // unit, where it says the same.
                36 | 37 if pic.is_none() => self.buffer.end_sequence(),
                36 | 37 => *end = true,
                40 => {
                    let picture = pic.as_mut().ok_or_else(|| invalid("suffix SEI before a picture"))?;
                    let s = &self.sps[&self.pps[&picture.pps].sps];
                    if let Some(hash) = syntax::hash(&data, if s.format == 0 { 1 } else { 3 })? {
                        require(picture.hash.replace(hash).is_none(), "duplicate decoded picture hash")?;
                    }
                }
                0..=9 | 16..=21 => {
                    require(!*end && b.flag()? == pic.is_none(), "wrong first slice segment flag")?;
                    let discard = nal.irap() && b.flag()?;
                    let id = b.ue(63)?;
                    let p = self.pps.get(&id).ok_or_else(|| invalid("slice refers to missing PPS"))?;
                    let s = self.sps.get(&p.sps).ok_or_else(|| invalid("PPS refers to missing SPS"))?;
                    let v = self.vps.get(&s.vps).ok_or_else(|| invalid("SPS refers to missing VPS"))?;
                    require(nal.tid as u32 <= s.layers && s.layers <= v.layers, "TemporalId exceeds sublayer count")?;
                    require(pic.as_ref().is_none_or(|p| p.segments.len() < s.level.segments),
                        "too many slice segments for HEVC level")?;
                    let previous = pic.as_ref().and_then(|p| p.segments.last()).map(|v| &v.slice);
                    let mut slice = Slice::read(b, nal, discard, p, s, previous)?;
                    let header = b.0.position()/8;
                    syntax::entry_points(&bytes[2..], header, &mut slice.starts)?;
                    if let Some(prev) = pic {
                        let first = &prev.segments[0].slice;
                        require(prev.pps == id && prev.nal.tid == nal.tid && prev.nal.kind == nal.kind &&
                            first.lsb == slice.lsb && first.output == slice.output &&
                            first.short == slice.short && first.long == slice.long,
                            "inconsistent slice headers within one HEVC picture")?;
                    }
                    let picture = pic.get_or_insert_with(|| Picture { nal, pps: id, hash: None, segments: Vec::new() });
                    picture.segments.push(Segment { slice, data: data[header..].to_vec() });
                }
                10..=31 => return Err(unsupported("unsupported_extension", "reserved HEVC VCL NAL type")),
                _ => {}
            }
            Ok(())
        };
        parse(&mut b).map_err(|mut e| {
            if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
            e.message = format!("NAL {} bit {}: {}", nal.kind, b.0.position(), e.message);
            e
        })
    }

    fn read(&mut self, units: &[&[u8]]) -> R<(Option<Picture>, Vec<u32>)> {
        let mut pic = None;
        let mut end = false;
        for &unit in units { self.unit(unit, &mut pic, &mut end)?; }
        let mut out = Vec::new();
        if let Some(picture) = &pic {
            let s = &self.sps[&self.pps[&picture.pps].sps];
            self.buffer.add(self.next, picture.nal, s, &picture.segments[0].slice, &mut out)?;
            self.next = self.next.checked_add(1).ok_or_else(|| invalid("HEVC source index overflow"))?;
        }
        if end { self.buffer.end_sequence(); }
        Ok((pic, out))
    }

    /// The slots of these pictures. Those that nobody needs any more are given up.
    fn take(&mut self, indices: Vec<u32>) -> R<Vec<(u32, Arc<Slot>)>> {
        let shown = indices.into_iter().map(|i| self.ready.get(&i).map(|slot| (i, slot.clone())).ok_or_else(|| invalid("missing decoded HEVC frame")))
            .collect::<R<Vec<_>>>()?;
        let Self { ready, buffer, .. } = self;
        ready.retain(|&i, _| buffer.pending(i) || buffer.reference(i).is_some());
        Ok(shown)
    }

    fn frames(shown: &[(u32, Arc<Slot>)]) -> R<Vec<Frame>> {
        shown.iter().map(|(index, slot)| Decoded { index: *index, slot: slot.clone() }.frame()).collect()
    }

    /// Read the headers of an access unit. `None` if it has no picture, or one that
    /// cannot be decoded because it refers to pictures in front of the first one
    /// (§8.3.3.1).
    pub fn prepare(&mut self, units: &[&[u8]]) -> R<Option<Task>> {
        let index = self.next;
        let (pic, indices) = self.read(units).map_err(|mut e| {
            if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
            e.message = format!("HEVC access unit {index}: {}", e.message);
            e
        })?;
        let (Some(pic), Some(poc)) = (pic, self.buffer.reference(index)) else { return Ok(None); };
        if self.check_hashes && pic.hash.is_none() {
            return Err(invalid(&format!("no decoded picture hash at picture {index}")));
        }
        let p = self.pps[&pic.pps].clone();
        let s = self.sps[&p.sps].clone();
        let references = self.buffer.references().filter_map(|i| self.ready.get(&i).cloned()).collect();
        let slot = Slot::new(poc);
        self.ready.insert(index, slot.clone());
        let shown = self.take(indices)?;
        Ok(Some(Task { index, pic, s, p, slot, references, shown }))
    }

    /// Decode one access unit. Parameter sets can arrive alone.
    pub fn decode(&mut self, units: &[&[u8]]) -> R<Vec<Frame>> {
        let Some(mut task) = self.prepare(units)? else { return Ok(Vec::new()); };
        let helpers = Helpers::new(parallel::processors().min(8)-1);
        let shown = std::mem::take(&mut task.shown);
        task.run(&helpers)?;
        Self::frames(&shown)
    }

    /// Decode an Annex B stream, sharing the available threads between pictures and
    /// their tiles and wavefronts.
    pub fn decode_stream(&mut self, bytes: &[u8], mut emit: impl FnMut(Frame) -> R<()>) -> R<()> {
        self.decode_pictures(bytes, |picture| emit(picture.frame()?))
    }

    /// Supply the stored pictures in display order without copying the samples.
    pub fn decode_pictures(&mut self, bytes: &[u8], mut emit: impl FnMut(Decoded) -> R<()>) -> R<()> {
        let helpers = Helpers::new(parallel::processors().min(8)-1);
        let job = |mut task: Task| {
            let shown = std::mem::take(&mut task.shown);
            task.run(&helpers).map(|_| shown)
        };
        let mut sink = |shown: R<Vec<(u32, Arc<Slot>)>>| {
            for (index, slot) in shown? {
                emit(Decoded { index, slot })?;
            }
            Ok(())
        };
        parallel::in_order(&helpers, job, &mut sink, |push, _| {
            access_units(bytes, |units| match self.prepare(units)? {
                Some(task) => push(task, 0),
                None => Ok(()),
            })
        })?;
        let mut indices = Vec::new();
        self.buffer.flush(&mut indices)?;
        sink(self.take(indices))
    }

    pub fn finish(&mut self) -> R<Vec<Frame>> {
        let mut indices = Vec::new();
        self.buffer.flush(&mut indices)?;
        let shown = self.take(indices)?;
        Self::frames(&shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    fn put_ue(w: &mut BitWriter, n: u32) {
        let bits = 32 - (n + 1).leading_zeros();
        w.put(0, bits - 1);
        w.put(n + 1, bits);
    }

    fn unit(kind: u8, mut w: BitWriter) -> Vec<u8> {
        w.flag(true);
        let mut result = vec![kind << 1, 1];
        for b in w.finish() {
            if b <= 3 && result.ends_with(&[0, 0]) { result.push(3); }
            result.push(b);
        }
        result
    }

    fn parameters(depths: [u32; 2]) -> [Vec<u8>; 3] {
        let mut v = BitWriter::default();
        let mut s = BitWriter::default();
        let mut p = BitWriter::default();
        v.put(0x0c01ffff, 32);
        s.put(1, 8);
        for w in [&mut v, &mut s] {
            w.put(1, 8);
            w.put(1 << 30, 32);
            w.put(0, 32);
            w.put(0, 16);
            w.put(30, 8);
        }
        v.flag(false);
        for n in [3, 2, 0] { put_ue(&mut v, n); }
        v.put(0, 6);
        put_ue(&mut v, 0);
        v.put(0, 2);
        for n in [0, 1, 32, 32] { put_ue(&mut s, n); }
        s.flag(false);
        for depth in depths { put_ue(&mut s, depth - 8); }
        put_ue(&mut s, 0);
        s.flag(false);
        for n in [3, 2, 0, 0, 2, 0, 3, 0, 0] { put_ue(&mut s, n); }
        s.put(0, 4);
        put_ue(&mut s, 0);
        s.put(0, 5);
        p.put(3, 2);
        p.put(0, 7);
        p.put(7, 3);
        p.put(0, 3);
        p.put(3, 2);
        p.put(0, 10);
        put_ue(&mut p, 0);
        p.put(0, 2);
        [unit(32, v), unit(33, s), unit(34, p)]
    }

    fn intra(kind: u8, poc: u32) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.flag(true);
        if kind >= 16 { w.flag(false); }
        put_ue(&mut w, 0);
        put_ue(&mut w, 2);
        if kind != 19 {
            w.put(poc, 4);
            w.put(3, 3);
        }
        put_ue(&mut w, 0);
        let mut nal = unit(kind, w);
        nal.extend([0xfe, 0x80]);
        nal
    }

    #[test]
    fn unequal_depths_count_bytes_per_component() {
        // For the 32x32 plane each xor mask 0..31 occurs 32 times.
        // In each 16x16 chroma plane the masks 0..15 occur 16 times.
        for (depths, sums) in [([10,8], [64512u32,6016,10112]), ([8,10], [48640,7936,12032])] {
            let [v,s,p] = parameters(depths);
            let mut dec = Decoder::new();
            dec.decode(&[&v,&s,&p]).unwrap();
            let s = &dec.sps[&0];
            assert_eq!(s.depths, depths);
            let planes = [vec![if depths[0] == 10 { 800 } else { 32 }; 1024],
                vec![16; 256], vec![32; 256]];
            let mut expected = vec![2];
            for sum in sums { expected.extend(sum.to_be_bytes()); }
            hash::check::<u16>(0, &expected, &planes, s).unwrap();
        }
    }

    #[test]
    fn parameter_sets_activate_at_slice_and_cra_discards_buffered_pictures_after_eos() {
        let [v, s, p] = parameters([8,8]);
        let mut dec = Decoder::new();
        assert!(dec.decode(&[&p, &s, &v]).unwrap().is_empty());
        let mut out = Vec::new();
        for (kind, poc) in [(19, 0), (1, 3), (1, 1), (1, 2)] {
            out.extend(dec.read(&[&intra(kind, poc)]).unwrap().1);
        }
        assert_eq!(out, [0, 2]);
        out.extend(dec.read(&[&[72, 1]]).unwrap().1);
        out.extend(dec.read(&[&intra(21, 5)]).unwrap().1);
        dec.buffer.flush(&mut out).unwrap();
        assert_eq!(out, [0, 2, 4]);
    }

    /// A decoder that knows the parameter sets of `parameters`, changed by `change`.
    pub(super) fn decoder(change: impl FnOnce(&mut Sps)) -> Decoder {
        let [v, s, p] = parameters([8, 8]);
        let mut dec = Decoder::new();
        dec.decode(&[&v, &s, &p]).unwrap();
        change(Arc::get_mut(dec.sps.get_mut(&0).unwrap()).unwrap());
        dec
    }

    #[test]
    fn pictures_that_look_past_the_first_key_picture_are_left_out() {
        let mut dec = decoder(|_| {});
        let mut number = |kind, poc| dec.prepare(&[&intra(kind, poc)]).unwrap().map(|task| (task.index, task.slot.poc));
        assert_eq!(number(21, 4), Some((0, 4)));
        assert_eq!([number(9, 2), number(8, 3)], [None; 2]);
        assert_eq!(number(1, 5), Some((3, 5)));
        // Behind a later one, what they refer to is there.
        assert_eq!(number(21, 8), Some((4, 8)));
        assert_eq!(number(9, 6), Some((5, 6)));
    }

    #[test]
    fn a_sequence_ends_behind_a_picture_or_in_front_of_the_next_one() {
        let end: &[u8] = &[36 << 1, 1];
        for place in 0..3 {
            let mut dec = decoder(|_| {});
            let first = intra(19, 0);
            let key = intra(21, 8);
            let last: &[&[u8]] = if place == 1 { &[&first, end] } else { &[&first] };
            assert!(dec.prepare(last).unwrap().is_some());
            let next: &[&[u8]] = if place == 2 { &[end, &key] } else { &[&key] };
            assert!(dec.prepare(next).unwrap().is_some());
            // What looks back can be decoded only if the sequence goes on.
            assert_eq!(dec.prepare(&[&intra(9, 6)]).unwrap().is_some(), place == 0, "{place}");
        }
    }

    #[test]
    fn only_pictures_behind_a_new_one_become_late() {
        let mut dec = decoder(|s| s.limits = headers::Limits { capacity: 16, reorder: 15, latency: Some(2) });
        let mut shown = |kind, poc| dec.read(&[&intra(kind, poc)]).unwrap().1;
        // The picture 8 has to wait for 4 and for 2. Then it is late, and what
        // stands in front of it is shown first.
        assert_eq!([shown(19, 0), shown(1, 8), shown(1, 4)], [vec![], vec![], vec![]]);
        assert_eq!(shown(1, 2), [0, 3, 2, 1]);
    }

    #[test]
    fn distances_of_long_term_references_add_up() {
        let mut dec = decoder(|s| s.long = Some(Vec::new()));
        dec.prepare(&[&intra(19, 0)]).unwrap();
        let mut w = BitWriter::default();
        w.flag(true);
        put_ue(&mut w, 0);
        put_ue(&mut w, 2);
        w.put(1, 4);
        // No short-term references, and two others that no picture uses yet.
        w.put(3, 3);
        put_ue(&mut w, 2);
        for (lsb, cycle) in [(5, 1), (6, 2)] {
            w.put(lsb, 4);
            w.put(1, 2);
            put_ue(&mut w, cycle);
        }
        put_ue(&mut w, 0);
        let mut nal = unit(1, w);
        nal.extend([0xfe, 0x80]);
        let task = dec.prepare(&[&nal]).unwrap().unwrap();
        let long = &task.pic.segments[0].slice.long;
        assert_eq!(long.iter().map(|l| (l.lsb, l.used, l.cycle)).collect::<Vec<_>>(), [(5, false, Some(1)), (6, false, Some(3))]);
    }

    /// Four blocks with raw samples of one value each. Returns the luma samples of the
    /// decoded picture.
    fn raw_blocks(unfiltered: bool) -> Vec<u16> {
        let mut dec = decoder(|s| {
            (s.ctb, s.min_cb) = (16, 16);
            s.pcm = Some(headers::Pcm { min: 16, max: 16, depths: [8, 8], unfiltered });
        });
        let mut contexts = cabac::Contexts::new(0, 26);
        let mut data = Vec::new();
        for (block, value) in [100u8, 104, 108, 112].into_iter().enumerate() {
            // The bytes that say: the slice goes on, the block is not divided, and its
            // samples are raw.
            let head = (0..=u16::MAX).map(u16::to_be_bytes).find(|head| {
                let bytes = [&head[..], &[0; 4]].concat();
                let Ok(mut c) = cabac::Cabac::new(&bytes, contexts.clone()) else { return false };
                let says = (block == 0 || !c.terminate().unwrap()) && c.bin(tables::PART).unwrap() && c.terminate().unwrap();
                let position = c.bits.0.position();
                // Nothing but zeros may fill the last byte.
                let is_whole = position > 8 && position <= 16 && head[1] & ((1u32 << (16 - position)) - 1) as u8 == 0;
                if says && is_whole { contexts = c.contexts.clone(); }
                says && is_whole
            });
            data.extend(head.unwrap());
            data.extend([value; 256]);
            data.extend([128; 128]);
        }
        data.extend([0xfe, 0x80]);
        let mut nal = intra(19, 0);
        nal.truncate(nal.len() - 2);
        nal.extend(data);
        let decoded = dec.prepare(&[&nal]).unwrap().unwrap().run(&Helpers::new(0)).unwrap();
        let frames = decoded.frame().unwrap();
        let mut bytes = Vec::new();
        decoded.write_planar(&mut bytes).unwrap();
        let LumaData::Bytes(luma) = decoded.luma().unwrap().data else { panic!("8 bits are kept as bytes") };
        assert!(luma.iter().copied().map(u16::from).eq(frames.planes[0].iter().copied()));
        assert!(bytes.iter().copied().map(u16::from).eq(frames.planes.iter().flatten().copied()));
        frames.planes[0].clone()
    }

    #[test]
    fn raw_samples_can_be_exempt_from_the_filters() {
        let expected: Vec<u16> = (0..1024).map(|i| 100 + 4 * (i % 32 / 16 + i / 512 * 2) as u16).collect();
        assert_eq!(raw_blocks(true), expected);
        assert_ne!(raw_blocks(false), expected);
    }

    #[test]
    fn a_picture_without_its_reference_fails_instead_of_waiting() {
        let slot = Slot::new(0);
        let waiting = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| slot.get(&Helpers::new(0)).map(|_| ()).map_err(|e| e.code));
            slot.set(None);
            waiting.join().unwrap()
        });
        assert_eq!(waiting, Err("invalid_bitstream".to_string()));
        // A task that is dropped says so to the others.
        let mut dec = decoder(|_| {});
        let task = dec.prepare(&[&intra(19, 0)]).unwrap().unwrap();
        let slot = task.slot.clone();
        drop(task);
        assert!(slot.get(&Helpers::new(0)).is_err());
    }
}
