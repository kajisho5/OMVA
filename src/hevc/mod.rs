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

pub struct Frame {
    pub source_index: u32,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub depths: [u32; 2],
    pub chroma_format: u32,
    pub planes: Vec<Vec<u16>>,
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16, u16)>,
}

pub use syntax::access_units;

#[derive(Default)]
pub struct Decoder {
    vps: BTreeMap<u32, Vps>,
    sps: BTreeMap<u32, Arc<Sps>>,
    pps: BTreeMap<u32, Arc<Pps>>,
    next: u32,
    check_hashes: bool,
    ready: BTreeMap<u32, reconstruct::Saved>,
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

// Parameter sets can change in the next access unit. Each job retains
// the versions and the reference markings active at its own picture.
struct Job {
    index: u32,
    poc: i32,
    pic: Picture,
    p: Arc<Pps>,
    s: Arc<Sps>,
    buffer: order::Buffer,
    indices: Vec<u32>,
}

impl Job {
    fn run(&self, ready: &BTreeMap<u32, reconstruct::Saved>, helpers: &Helpers) -> R<reconstruct::Saved> {
        reconstruct::picture(&self.s, &self.p, &self.pic, self.index, self.poc, ready, &self.buffer, helpers)
            .map_err(|mut e| {
                if e.category == "corrupt_file" { e.code = "invalid_bitstream".into(); }
                e.message = format!("HEVC picture {}: {}", self.index, e.message);
                e
            })
    }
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

    fn prepare(&mut self, units: &[&[u8]]) -> R<(Option<Picture>, Vec<u32>)> {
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

    fn output(ready: &mut BTreeMap<u32, reconstruct::Saved>, buffer: &order::Buffer, indices: Vec<u32>) -> R<Vec<Frame>> {
        let frames = indices.into_iter().map(|i| ready.get(&i).map(|p| p.frame(i)).ok_or_else(|| invalid("missing decoded HEVC frame")))
            .collect::<R<Vec<_>>>()?;
        ready.retain(|&i, _| buffer.pending(i) || buffer.reference(i).is_some());
        Ok(frames)
    }

    fn schedule(&mut self, units: &[&[u8]]) -> R<Option<Job>> {
        let index = self.next;
        let (pic, indices) = self.prepare(units).map_err(|mut e| {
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
        Ok(Some(Job { index, poc, pic, s, p, buffer: self.buffer.clone(), indices }))
    }

    /// Decode one access unit. Parameter sets can arrive alone.
    pub fn decode(&mut self, units: &[&[u8]]) -> R<Vec<Frame>> {
        let Some(job) = self.schedule(units)? else { return Ok(Vec::new()); };
        let helpers = Helpers::new(parallel::processors().min(8)-1);
        self.ready.insert(job.index,job.run(&self.ready,&helpers)?);
        Self::output(&mut self.ready,&job.buffer,job.indices)
    }

    fn group(&mut self, jobs: &mut Vec<Job>, helpers: &Helpers, emit: &mut impl FnMut(Frame) -> R<()>) -> R<()> {
        let batch = std::mem::take(jobs);
        let mut pictures = Vec::new();
        parallel::in_order(helpers, |job: &Job| job.run(&self.ready,helpers), |result| {
            pictures.push(result?);
            Ok(())
        }, |push,_| {
            for job in batch.iter() { push(job,0)?; }
            Ok(())
        })?;
        for (job,picture) in batch.into_iter().zip(pictures) {
            self.ready.insert(job.index,picture);
            for frame in Self::output(&mut self.ready,&job.buffer,job.indices)? { emit(frame)?; }
        }
        Ok(())
    }

    /// Decode an Annex B stream, sharing the available threads between
    /// independent pictures and their tiles and wavefronts.
    pub fn decode_stream(&mut self, bytes: &[u8], mut emit: impl FnMut(Frame) -> R<()>) -> R<()> {
        let count = parallel::processors().min(8);
        let helpers = Helpers::new(count-1);
        let mut jobs = Vec::<Job>::new();
        let parsed = access_units(bytes, |units| {
            let Some(job) = self.schedule(units)? else { return Ok(()); };
            if jobs.len() >= count.min(job.s.limits.capacity) ||
                jobs.iter().any(|j| job.buffer.reference(j.index).is_some()) {
                self.group(&mut jobs,&helpers,&mut emit)?;
            }
            jobs.push(job);
            Ok(())
        });
        if !jobs.is_empty() { self.group(&mut jobs,&helpers,&mut emit)?; }
        parsed?;
        for frame in self.finish()? { emit(frame)?; }
        Ok(())
    }

    pub fn finish(&mut self) -> R<Vec<Frame>> {
        let mut indices = Vec::new();
        self.buffer.flush(&mut indices)?;
        Self::output(&mut self.ready,&self.buffer,indices)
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
            hash::check(0, &expected, &planes, s).unwrap();
        }
    }

    #[test]
    fn parameter_sets_activate_at_slice_and_cra_discards_buffered_pictures_after_eos() {
        let [v, s, p] = parameters([8,8]);
        let mut dec = Decoder::new();
        assert!(dec.decode(&[&p, &s, &v]).unwrap().is_empty());
        let mut out = Vec::new();
        for (kind, poc) in [(19, 0), (1, 3), (1, 1), (1, 2)] {
            out.extend(dec.prepare(&[&intra(kind, poc)]).unwrap().1);
        }
        assert_eq!(out, [0, 2]);
        out.extend(dec.prepare(&[&[72, 1]]).unwrap().1);
        out.extend(dec.prepare(&[&intra(21, 5)]).unwrap().1);
        dec.buffer.flush(&mut out).unwrap();
        assert_eq!(out, [0, 2, 4]);
    }
}
