//! Self-contained MXF, SMPTE ST 377-1, 378 and 390. Keep the KLV values
//! as ranges of the input. Large clip-wrapped essence need never be copied.
use crate::byte_stream::{Codec, Marks, Mpeg, Units};
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::compose::full;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries::{self, PictureFacts};
use crate::{corrupt, unsupported, PErr, R};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

type Id = [u8; 16];
type Rate = (u32, u32);
const PACK: [u8; 13] = [6,14,43,52,2,5,1,1,13,1,2,1,1];
const MAX_ENTRIES: usize = 4_000_000;

fn bad(reason: impl AsRef<str>) -> PErr {
    corrupt("invalid_bitstream", &format!("MXF: {}", reason.as_ref()))
}

fn limit(reason: impl AsRef<str>) -> PErr {
    unsupported("unsupported_format", &format!("MXF: {}", reason.as_ref()))
}

pub fn is_mxf<S: Source + ?Sized>(source: &S) -> R<bool> {
    // Both supported operational patterns require zero run-in.
    let key = source.bytes(0, 14)?;
    Ok(key.starts_with(&PACK) && key.get(13) == Some(&2))
}

fn word<const N: usize>(data: &[u8], pos: usize) -> R<[u8; N]> {
    data.get(pos..).and_then(|tail| tail.first_chunk().copied()).ok_or_else(|| bad("short field in a pack or local set"))
}

fn be32(data: &[u8], pos: usize) -> R<u32> { Ok(u32::from_be_bytes(word(data, pos)?)) }
fn be64(data: &[u8], pos: usize) -> R<u64> { Ok(u64::from_be_bytes(word(data, pos)?)) }

fn klv(input: &Input, at: u64) -> R<(Id, Range<u64>)> {
    let head = input.bytes(at, 25)?;
    let key: Id = word(&head, 0)?;
    if !key.starts_with(&[6,14,43,52]) { return Err(bad(format!("invalid universal label at byte {at}"))); }
    let first = *head.get(16).ok_or_else(|| bad("missing KLV length"))?;
    let (size, n) = match first {
        0..=127 => (u64::from(first), 0),
        129..=136 => {
            let n = usize::from(first-128);
            let bytes = head.get(17..17+n).ok_or_else(|| bad("short BER length"))?;
            (bytes.iter().fold(0u64, |v, &b| v << 8 | u64::from(b)), n as u64)
        }
        _ => return Err(bad(format!("invalid BER length at byte {at}"))),
    };
    let start = at + 17 + n;
    let end = start.checked_add(size).filter(|&end| end <= input.length())
        .ok_or_else(|| bad(format!("KLV at byte {at} extends past the end of the file")))?;
    Ok((key, start..end))
}

fn batch(data: &[u8], size: usize) -> R<std::slice::ChunksExact<'_, u8>> {
    if size == 0 || be32(data, 4)? as usize != size || u64::from(be32(data, 0)?) * size as u64 != (data.len()-8) as u64 {
        return Err(bad("invalid batch size or item count"));
    }
    Ok(data[8..].chunks_exact(size))
}

struct Set {
    kind: u8,
    fields: BTreeMap<u16, Vec<u8>>,
}

impl Set {
    fn parse(kind: u8, mut data: &[u8]) -> R<Self> {
        let mut fields = BTreeMap::new();
        while !data.is_empty() {
            let tag = u16::from_be_bytes(word(data, 0)?);
            let n = u16::from_be_bytes(word(data, 2)?) as usize;
            let (value, tail) = data[4..].split_at_checked(n).ok_or_else(|| bad(format!("short local tag {tag:04x}")))?;
            if fields.insert(tag, value.to_vec()).is_some() { return Err(bad(format!("duplicate tag {tag:04x}"))); }
            data = tail;
        }
        Ok(Set { kind, fields })
    }

    fn field(&self, tag: u16) -> R<&[u8]> {
        self.fields.get(&tag).map(Vec::as_slice).ok_or_else(|| bad(format!("set {:02x} lacks tag {tag:04x}", self.kind)))
    }

    fn value<const N: usize>(&self, tag: u16) -> R<[u8; N]> {
        self.field(tag)?.try_into().map_err(|_| bad(format!("tag {tag:04x} must have {N} bytes")))
    }

    fn number(&self, tag: u16) -> R<u32> { Ok(u32::from_be_bytes(self.value(tag)?)) }
    fn signed(&self, tag: u16) -> R<i64> { Ok(i64::from_be_bytes(self.value(tag)?)) }

    fn rate(&self, tag: u16) -> R<Rate> {
        let pair = self.value::<8>(tag)?;
        let (n,d) = (be32(&pair, 0)?, be32(&pair, 4)?);
        if n == 0 || d == 0 || n > i32::MAX as u32 || d > i32::MAX as u32 {
            return Err(bad(format!("invalid rational {n}/{d} in tag {tag:04x}")));
        }
        Ok((n,d))
    }

    fn name(&self, tag: u16) -> R<Option<String>> {
        let Some(data) = self.fields.get(&tag) else { return Ok(None) };
        if data.len()%2 != 0 { return Err(bad("odd UTF-16 byte count")); }
        let words = data.chunks_exact(2).map(|x| u16::from_be_bytes([x[0],x[1]])).collect::<Vec<_>>();
        let text = String::from_utf16(&words).map_err(|_| bad("invalid UTF-16 name"))?;
        let name = text.trim_end_matches('\0');
        if name.contains('\0') { return Err(bad("embedded NUL in name")); }
        Ok((!name.is_empty()).then(|| name.to_owned()))
    }
}

#[derive(Default)]
struct Metadata {
    sets: BTreeMap<Id, Set>,
    subdescriptors: Option<u16>,
    language: Option<u16>,
}

impl Metadata {
    fn primer(data: &[u8]) -> R<Self> {
        let mut result = Self::default();
        for entry in batch(data, 18)? {
            let tag = u16::from_be_bytes(word(entry, 0)?);
            match be64(entry, 10)? {
                0x06010104_06100000 => result.subdescriptors = Some(tag),
                0x03010102_03150000 => result.language = Some(tag),
                _ => (),
            }
        }
        Ok(result)
    }

    fn resolve(&self, reference: &[u8]) -> R<&Set> {
        self.sets.get(reference).ok_or_else(|| bad("dangling structural metadata reference"))
    }

    fn list(&self, owner: &Set, tag: u16) -> R<Vec<&Set>> {
        batch(owner.field(tag)?, 16)?.map(|id| self.resolve(id)).collect()
    }

    fn spoken(&self, desc: &Set) -> R<Option<String>> {
        let (Some(children), Some(tag)) = (self.subdescriptors, self.language) else { return Ok(None) };
        if !desc.fields.contains_key(&children) { return Ok(None); }
        let mut language = None;
        for child in self.list(desc, children)? {
            if let Some(data) = child.fields.get(&tag) {
                let text = std::str::from_utf8(data).map_err(|_| bad("invalid language code"))?.trim_end_matches('\0');
                if text.is_empty() || !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(bad("invalid RFC 5646 spoken language"));
                }
                if language.as_deref().is_some_and(|s| s != text) { return Ok(None); }
                language = Some(text.to_owned());
            }
        }
        Ok(language)
    }
}

#[derive(Default)]
struct Index {
    fixed: u32,
    rate: Option<Rate>,
    sid: u32,
    entries: Vec<(u64, i8, u8)>,
}

impl Index {
    fn add(&mut self, set: &Set) -> R<()> {
        // ST 377-1, Table 28. Offsets are from display order to coded
        // order. Stream offsets in a clip count from its first value byte.
        let rate = set.rate(0x3f0b)?;
        let sid = set.number(0x3f06)?;
        if self.rate.replace(rate).is_some_and(|prev| prev != rate || self.sid != sid) {
            return Err(bad("index rate or SID changed"));
        }
        self.sid = sid;
        let fixed = if set.fields.contains_key(&0x3f05) { set.number(0x3f05)? } else { 0 };
        if self.fixed != 0 && fixed != self.fixed { return Err(limit("changing constant edit unit size")); }
        self.fixed = fixed;
        let Some(bytes) = set.fields.get(&0x3f0a) else {
            return if fixed == 0 { Err(bad("missing variable-size edit unit index")) } else { Ok(()) };
        };
        let stride = be32(bytes, 4)? as usize;
        if stride < 11 { return Err(bad("index entries shorter than eleven bytes")); }
        let entries = batch(bytes, stride)?;
        if set.signed(0x3f0d)? != entries.len() as i64 { return Err(limit("partial edit unit index")); }
        if entries.len() + self.entries.len() > MAX_ENTRIES { return Err(limit("too many index entries")); }
        if set.signed(0x3f0c)? != self.entries.len() as i64 { return Err(limit("non-consecutive index segments")); }
        for entry in entries {
            let offset = be64(entry, 3)?;
            if self.entries.last().is_some_and(|last| last.0 >= offset) {
                return Err(bad("non-increasing index offsets"));
            }
            self.entries.push((offset, entry[0] as i8, entry[2]));
        }
        Ok(())
    }
}

#[derive(Default)]
struct File {
    meta: Metadata,
    // BodySID and the four-byte Generic Container track number.
    payloads: BTreeMap<(u32, u32), Vec<Range<u64>>>,
    indexes: BTreeMap<u32, Index>,
    atom: Option<bool>,
}

fn scan(input: &Input) -> R<File> {
    let mut file = File::default();
    let (mut at, mut min_end, mut footer, mut body, mut index_sid) = (0,0,0,0,0);
    let mut closed = false;
    let mut parts = Vec::new();
    let (mut total_meta, mut elements, mut indexed) = (0,0,0);
    while at < input.length() {
        let (key, span) = klv(input, at)?;
        let len = span.end-span.start;
        let read = |cap| {
            if len > cap { return Err(limit(format!("oversized metadata at byte {at}"))); }
            input.bytes(span.start, len as usize)
        };
        let pack = key.starts_with(&PACK);
        if pack && matches!(key[13], 2..=4) {
            if (key[13] == 2) != (at == 0) || closed || at < min_end || !(1..=4).contains(&key[14]) || key[15] != 0 {
                return Err(bad(format!("invalid partition at byte {at}")));
            }
            let p = read(1<<20)?;
            let previous = parts.last().map_or(0, |&(_,offset)| offset);
            if be64(&p,8)? != at || be64(&p,16)? != previous { return Err(bad("inconsistent partition links")); }
            let target = be64(&p,24)?;
            if target != 0 {
                if footer != 0 && target != footer { return Err(bad("conflicting footer offsets")); }
                footer = target;
            }
            let (header, index) = (be64(&p,32)?, be64(&p,40)?);
            min_end = span.end.checked_add(header).and_then(|v| v.checked_add(index))
                .filter(|&v| v <= input.length()).ok_or_else(|| bad("partition metadata exceeds file"))?;
            index_sid = be32(&p,48)?;
            if (index == 0) != (index_sid == 0) { return Err(bad("inconsistent partition index SID")); }
            body = be32(&p,60)?;
            closed = key[13] == 4;
            if closed && (!matches!(key[14],2|4) || target != at || body != 0 || be64(&p,52)? != 0) {
                return Err(bad("invalid footer fields"));
            }
            let op: Id = word(&p,64)?;
            if op[..7] != [6,14,43,52,4,1,1] || op[8..12] != [13,1,2,1] { return Err(bad("invalid operational label")); }
            let atom = match op[12..] {
                [1,1,0..=15,0] => false,
                [16,0..=3,0,0] => true,
                _ => return Err(limit("expected OP1a or OP-Atom")),
            };
            if file.atom.replace(atom).is_some_and(|old| old != atom) { return Err(bad("operational pattern changed")); }
            let _ = batch(&p[80..],16)?;
            if parts.len() >= MAX_ENTRIES { return Err(limit("too many partitions")); }
            parts.push((body,at));
        } else if at == 0 {
            return Err(bad("missing header partition"));
        } else if pack && key[13..] == [17,1,0] {
            if !closed || at < min_end || span.end != input.length() || len != parts.len() as u64*12+4 {
                return Err(bad("misplaced or incorrectly sized random index pack"));
            }
            let rip = read(12*MAX_ENTRIES as u64+4)?;
            for (i,&(sid,offset)) in parts.iter().enumerate() {
                if be32(&rip,i*12)? != sid || be64(&rip,i*12+4)? != offset {
                    return Err(bad("random index disagrees with partition"));
                }
            }
            if u64::from(be32(&rip,rip.len()-4)?) != span.end-at { return Err(bad("wrong random index length")); }
        } else if pack && key[13..] == [5,1,0] {
            // A closed footer may repeat and complete an open header.
            file.meta = Metadata::primer(&read(2<<20)?)?;
        } else if key[..7] == [6,14,43,52,2,83,1] {
            if key[8..] == [13,1,2,1,1,16,1,0] {
                let set = Set::parse(0, &read(1<<20)?)?;
                if index_sid == 0 || set.number(0x3f06)? != index_sid { return Err(bad("inconsistent index segment SID")); }
                if file.indexes.len() >= 4096 { return Err(limit("too many indexed body streams")); }
                let table = file.indexes.entry(set.number(0x3f07)?).or_default();
                let previous = table.entries.len();
                table.add(&set)?;
                indexed += table.entries.len()-previous;
                if indexed > MAX_ENTRIES { return Err(limit("too many index entries")); }
            } else if key[8..13] == [13,1,1,1,1] {
                if len > 1<<20 || total_meta + len > 32<<20 { return Err(limit("too much structural metadata")); }
                total_meta += len;
                let set = Set::parse(key[14], &read(1<<20)?)?;
                if file.meta.sets.insert(set.value(0x3c0a)?, set).is_some() { return Err(bad("duplicate set identifier")); }
            }
        } else if key[..7] == [6,14,43,52,1,2,1] && key[8..12] == [13,1,3,1] && matches!(key[12],5|6|21|22) {
            if body == 0 || at < min_end || len == 0 { return Err(bad(format!("invalid essence at byte {at}"))); }
            if elements >= MAX_ENTRIES { return Err(limit("too many essence elements")); }
            elements += 1;
            file.payloads.entry((body,be32(&key,12)?)).or_default().push(span.clone());
        }
        at = span.end;
    }
    if !closed || parts.last().is_none_or(|&(_,offset)| offset != footer) { return Err(bad("missing or misplaced footer")); }
    if file.atom == Some(true) && file.payloads.len() > 1 { return Err(bad("multiple OP-Atom essence tracks")); }
    Ok(file)
}

struct Media {
    entry: Vec<u8>,
    size: (f64, f64),
    scale: u32,
    delay: i64,
    samples: Samples,
    data: Input,
}

fn pcm(desc: &Set, spans: &[Range<u64>], data: Input) -> R<Media> {
    // ST 382 §7.2.1 defines the default when Sound Essence Coding is absent.
    if !matches!(desc.kind, 0x47|0x48) || desc.value::<16>(0x3004)?[12..14] != [2,6] {
        return Err(limit("expected a Wave or AES3 audio descriptor"));
    }
    if desc.fields.contains_key(&0x3d06) && desc.value::<16>(0x3d06)?[8..] != [4,2,2,1,1,0,0,0] {
        return Err(limit("compressed Wave audio"));
    }
    let (num,den) = desc.rate(0x3d03)?;
    if num%den != 0 { return Err(limit("fractional PCM sample rate")); }
    let scale = num/den;
    let channels = u16::try_from(desc.number(0x3d07)?).map_err(|_| limit("too many PCM channels"))?;
    let bits = desc.number(0x3d01)?;
    if channels == 0 || !matches!(bits, 16|24|32) { return Err(limit("expected signed 16, 24 or 32-bit PCM")); }
    let align = u32::from(channels)*(bits/8);
    if u32::from(u16::from_be_bytes(desc.value(0x3d0a)?)) != align {
        return Err(bad("PCM block alignment disagrees with channel count and bit depth"));
    }
    let config = full(b"pcmC", &[1, bits as u8])?;
    let entry = new_entries::sound(b"ipcm", &config, scale, channels, bits as u16)?;
    let mut samples = Samples::default();
    let mut offset = 0;
    for span in spans {
        let length = span.end-span.start;
        if length%u64::from(align) != 0 { return Err(bad("partial PCM sample frame")); }
        let mut frames = length/u64::from(align);
        // One packet per edit unit, or bounded packets for a whole clip.
        let chunk = if spans.len() == 1 { (scale/25).max(1) } else { u32::MAX };
        let chunk = chunk.min((1<<24)/align);
        while frames > 0 {
            if samples.count() >= MAX_ENTRIES { return Err(limit("too many PCM packets")); }
            let duration = frames.min(u64::from(chunk)) as u32;
            let size = duration*align;
            samples.push(1, &Sample { offset, size, time: samples.length(), duration, shift: 0, sync: true, depends: 0, entry: 0 });
            frames -= u64::from(duration);
            offset += u64::from(size);
        }
    }
    Ok(Media { entry, size: (0.0,0.0), scale, delay: 0, samples, data })
}

/// One range per coded picture, in the concatenation of the KLV values.
fn boundaries(spans: &[Range<u64>], index: &Index, length: u64) -> R<Vec<u64>> {
    let mut starts = Vec::new();
    if spans.len() == 1 && index.entries.len() > 1 {
        starts.extend(index.entries.iter().map(|e| e.0));
        if starts[0] != 0 || starts.last().is_some_and(|&s| s >= length) { return Err(bad("picture index outside clip")); }
    } else if spans.len() == 1 && index.fixed != 0 && length > u64::from(index.fixed) {
        let size = u64::from(index.fixed);
        if !length.is_multiple_of(size) { return Err(bad("incomplete fixed-size picture in clip")); }
        if length/size > MAX_ENTRIES as u64 { return Err(limit("too many pictures in clip")); }
        starts.extend((0..length/size).map(|n| n*size));
    } else {
        let mut at = 0;
        for span in spans {
            starts.push(at);
            at += span.end-span.start;
        }
    }
    if !index.entries.is_empty() && starts.len() != index.entries.len() {
        return Err(bad("picture count disagrees with edit unit index"));
    }
    starts.push(length);
    Ok(starts)
}

fn picture_entry(desc: &Set, typ: &[u8;4]) -> R<(Vec<u8>,(f64,f64))> {
    // The stored raster can include codec padding, e.g. 1088 lines for
    // 1080 samples. Aspect ratio refers to the display rectangle (§G.2).
    let dimension = |tag,default| if desc.fields.contains_key(&tag) { desc.number(tag) } else { Ok(default) };
    let layout = desc.value::<1>(0x320c)?[0];
    if layout > 4 { return Err(bad("unknown frame layout")); }
    let lines = if layout == 1 { 2 } else { 1 };
    let width = dimension(0x3205,desc.number(0x3203)?)?;
    let rows = dimension(0x3204,desc.number(0x3202)?)?;
    if width == 0 || rows == 0 || width > 32767 || rows > 32767/lines { return Err(limit("invalid picture dimensions")); }
    let (w,h) = (dimension(0x3209,width)?,dimension(0x3208,rows)?);
    let (x,y) = (dimension(0x320a,0)?,dimension(0x320b,0)?);
    if w == 0 || h == 0 || w > width || h > rows || x > width-w || y > rows-h {
        return Err(bad("display rectangle outside sampled picture"));
    }
    let mut facts = PictureFacts {
        width: width as u16, height: (rows*lines) as u16,
        cropped: [x,y*lines,width-w-x,(rows-h-y)*lines], ..PictureFacts::default()
    };
    let mut shown = f64::from(w);
    if desc.fields.contains_key(&0x320e) {
        let (a,b) = desc.rate(0x320e)?;
        shown = f64::from(h*lines)*f64::from(a)/f64::from(b);
        if shown >= 32768.0 { return Err(limit("display aspect ratio too wide")); }
        let aw = a.checked_mul(h*lines).ok_or_else(|| limit("pixel aspect ratio too large"))?;
        let bh = b.checked_mul(w).ok_or_else(|| limit("pixel aspect ratio too large"))?;
        facts.pixel = (aw != bh).then_some((aw,bh));
    }
    Ok((new_entries::pictures(typ, &[], &facts)?, (shown,f64::from(h*lines))))
}

// The byte-stream reader converts Annex B to length-prefixed NAL units. Its
// positions refer to the virtual stream, not to the intervening KLV headers.
fn video_stream(data: &Input, codec: Option<Codec>, mut marks: Marks) -> R<crate::byte_stream::Video> {
    let mut units = codec.map(Units::new);
    let mut mpeg = Mpeg::default();
    let mut base = 0;
    let mut buffer = Vec::new();
    while base < data.length() {
        buffer.extend(data.bytes(base + buffer.len() as u64, 1<<18)?);
        let last = base + buffer.len() as u64 == data.length();
        let used = match &mut units {
            Some(units) => units.read(&buffer,base,&mut marks,last)?,
            None => mpeg.read(&buffer,base,&mut marks,last)?,
        };
        base += used as u64;
        buffer.drain(..used);
        if last { break; }
    }
    match units { Some(units) => units.finish(), None => mpeg.finish() }
}

fn video(desc: &Set, spans: &[Range<u64>], mut data: Input, index: &Index, rate: Rate) -> R<Media> {
    let (scale, duration) = rate;
    let label = desc.value::<16>(0x3201)?;
    if label[8..12] != [4,1,2,2] { return Err(limit("unsupported picture coding label")); }
    let mut starts = boundaries(spans,index,data.length())?;
    let mut order = Vec::new();
    for (i, &(_,offset,_)) in index.entries.iter().enumerate() {
        let coded = i.checked_add_signed(isize::from(offset)).filter(|&n| n < index.entries.len())
            .ok_or_else(|| bad("temporal offset outside picture index"))?;
        order.push(coded);
    }
    let mut sync = index.entries.iter().map(|e| e.2 & 0x80 != 0).collect::<Vec<_>>();
    let typ = match label[12..] {
        [1,1..=9,_ ,_] if !order.is_empty() => Some(b"m2v1"),
        [3,1,_,_] => Some(b"mjp2"),
        [3,6,profile @ 1..=6,0] => Some([b"apco",b"apcs",b"apcn",b"apch",b"ap4h",b"ap4x"][profile as usize-1]),
        [0x71,_,_,_] => Some(b"AVdn"),
        _ => None,
    };
    let (entry,size) = if let Some(typ) = typ {
        if typ == b"m2v1" && data.bytes(0,4)? != [0,0,1,0xb3] {
            return Err(limit("MPEG-2 picture track lacks an initial sequence header"));
        }
        picture_entry(desc,typ)?
    } else {
        let codec = match label[12..] {
            [1,1..=9|0x10,_,_] => None,
            [1,0x30..=0x32,_,_] => Some(Codec::H264),
            [1,0x40..=0x4f,_,_] => Some(Codec::Hevc),
            _ => return Err(limit(format!("unsupported picture coding {:02x?}", &label[12..]))),
        };
        let mut marks = Marks::default();
        if codec.is_some() {
            if index.entries.iter().any(|e| e.2 & 0x10 != 0) && order.iter().enumerate().all(|(i,&n)| i == n) {
                return Err(limit("reordered NAL pictures without temporal offsets"));
            }
            for (n,&at) in starts[..starts.len()-1].iter().enumerate() {
                marks.add(at,Some(n as i64));
            }
        } else {
            marks.add(0,Some(0));
        }
        let stream = video_stream(&data,codec,marks)?;
        let pictures = stream.pictures;
        if pictures.is_empty() || !stream.left_out.is_empty() || stream.hidden.is_some() {
            return Err(limit("partial picture stream or multiple layers"));
        }
        if (spans.len() > 1 || !order.is_empty()) && pictures.len()+1 != starts.len() {
            return Err(bad("picture count disagrees with essence"));
        }
        if let Some(arranged) = stream.arranged {
            data = Input::made(Arc::new(arranged.of(Arc::new(data))));
        }
        starts = pictures.iter().map(|p| p.offset).chain([data.length()]).collect();
        if starts.windows(2).zip(&pictures).any(|(w,p)| w[1].checked_sub(w[0]) != Some(u64::from(p.size))) {
            return Err(limit("gaps in picture stream"));
        }
        if order.is_empty() {
            order.extend(0..pictures.len());
            order.sort_by_key(|&i| pictures[i].time);
        }
        sync = pictures.iter().map(|p| p.sync).collect();
        (stream.entry,stream.size)
    };
    let count = starts.len()-1;
    if count > MAX_ENTRIES { return Err(limit("too many pictures")); }
    if order.is_empty() { order.extend(0..count); }
    let mut times = vec![-1; count];
    for (display,&coded) in order.iter().enumerate() {
        if times[coded] >= 0 { return Err(bad("duplicate coded picture in temporal index")); }
        times[coded] = display as i64*i64::from(duration);
    }
    let mut places = Vec::new();
    for (i,pair) in starts.windows(2).enumerate() {
        let bytes = u32::try_from(pair[1]-pair[0]).map_err(|_| limit("picture exceeds four GiB"))?;
        places.push((pair[0],bytes,sync.get(i).copied().unwrap_or(true)));
    }
    let (samples,delay) = foreign::in_order(|n| places[n], &times, &order, i64::from(duration))?;
    Ok(Media { entry, size, scale, delay, samples, data })
}

fn ticks(units: i64, rate: Rate, scale: u32) -> R<i64> {
    if units < 0 { return Err(limit("negative clip position or duration")); }
    let n = i128::from(units)*i128::from(rate.1)*i128::from(scale);
    i64::try_from((n+i128::from(rate.0/2))/i128::from(rate.0)).map_err(|_| limit("clip time overflow"))
}

fn played(media: &Media, track: &Set, clip: &Set, rate: Rate) -> R<Played> {
    let start = ticks(clip.signed(0x1201)?, rate, media.scale)?;
    let available = media.samples.length()-start;
    if available <= 0 { return Err(bad("clip begins past the end of the essence")); }
    let mut length = match clip.signed(0x0202)? {
        -1 => available,
        n => ticks(n, track.rate(0x4b01)?, media.scale)?,
    };
    // At a fractional picture rate the last audio frame may round either way.
    if length.abs_diff(available) == 1 && media.size == (0.0,0.0) && rate.0 != media.scale { length = available; }
    if length <= 0 || length > available { return Err(bad("clip duration disagrees with the available essence")); }
    let media = start.checked_add(media.delay).ok_or_else(|| limit("clip offset overflow"))?;
    Ok(Played { start: 0, media, length })
}

fn by_id<'a>(sets: &[&'a Set]) -> R<BTreeMap<u32, &'a Set>> {
    let mut tracks = BTreeMap::new();
    for &set in sets {
        let number = set.number(if set.kind == 0x3b { 0x4801 } else { 0x3006 })?;
        if tracks.insert(number, set).is_some() { return Err(bad("duplicate track identifier")); }
    }
    Ok(tracks)
}

pub fn read(input: Input) -> R<(Input, Foreign)> {
    let File { meta, mut payloads, indexes, .. } = scan(&input)?;
    let preface = meta.sets.values().find(|set| set.kind == 0x2f).ok_or_else(|| bad("missing preface"))?;
    let storage = meta.resolve(preface.field(0x3b03)?)?;
    let packages = meta.list(storage, 0x1901)?;
    let material = packages.iter().find(|p| p.kind == 0x36).ok_or_else(|| bad("missing material package"))?;
    let targets = meta.list(storage, 0x1902)?;
    let [target] = targets.as_slice() else { return Err(limit("expected one local essence container")); };
    let sid = target.number(0x3f07)?;
    let umid = target.value::<32>(0x2701)?;
    let package = packages.iter().find(|p| p.kind == 0x37 && p.fields.get(&0x4401).is_some_and(|v| v == &umid))
        .ok_or_else(|| bad("missing file package for local essence"))?;
    let source = by_id(&meta.list(package,0x4403)?)?;
    let descriptor = meta.resolve(package.field(0x4701)?)?;
    let descriptors = if descriptor.kind == 0x44 { by_id(&meta.list(descriptor,0x3f01)?)? } else { BTreeMap::new() };
    let title = material.name(0x4402)?.or(package.name(0x4402)?);
    let mut left_out = vec!["MXF production metadata and package identifiers".to_string()];
    let mut tracks = vec![];
    let mut parts = vec![];
    let mut offset = 0u64;
    let empty = Index::default();
    let index = indexes.get(&sid).unwrap_or(&empty);
    let (mut sound,mut picture) = (false,false);
    for track in meta.list(material,0x4403)? {
        let sequence = meta.resolve(track.field(0x4803)?)?;
        let definition = sequence.value::<16>(0x0201)?;
        let video_track = match definition[8..] {
            [1,3,2,2,1,0,0,0] => true,
            [1,3,2,2,2,0,0,0] => false,
            _ => {
                left_out.push(format!("MXF timecode or ancillary track {}",track.number(0x4801)?));
                continue;
            }
        };
        let components = meta.list(sequence,0x1001)?;
        let [clip] = components.as_slice() else { return Err(limit("multiple components on a material track")); };
        if clip.kind != 0x11 { return Err(limit("expected a material source clip")); }
        if clip.value::<32>(0x1101)? != umid {
            left_out.push(format!("external MXF track {}",track.number(0x4801)?));
            continue;
        }
        let id = clip.number(0x1102)?;
        let src = source.get(&id).ok_or_else(|| bad("source clip references a missing track"))?;
        if src.signed(0x4b02)? != 0 || track.signed(0x4b02)? != 0 { return Err(limit("nonzero track origin")); }
        let number = src.number(0x4804)?;
        if !matches!((video_track,number >> 24), (true,5|21)|(false,6|22)) {
            return Err(bad("essence track number disagrees with its data definition"));
        }
        let desc = if descriptor.kind == 0x44 {
            descriptors.get(&id).copied().ok_or_else(|| bad("missing descriptor for essence track"))?
        } else { descriptor };
        if desc.fields.contains_key(&0x3006) && desc.number(0x3006)? != id { return Err(bad("descriptor track ID mismatch")); }
        let spans = payloads.remove(&(sid,number)).ok_or_else(|| bad(format!("missing essence for track {number:08x}")))?;
        let data = Input::joined(spans.iter().map(|span| input.part(span.clone())));
        let rate = src.rate(0x4b01)?;
        if index.rate.is_some_and(|(num,den)| u64::from(num)*u64::from(rate.1) != u64::from(den)*u64::from(rate.0)) {
            return Err(bad("index and file track have different edit rates"));
        }
        if index.sid != 0 && target.number(0x3f06)? != index.sid { return Err(bad("index SID differs from linked package")); }
        let media = if video_track { video(desc,&spans,data,index,rate)? } else { pcm(desc,&spans,data)? };
        let edit = played(&media,track,clip,rate)?;
        let Media { entry, size, scale, mut samples, data, .. } = media;
        let next = offset.checked_add(data.length()).filter(|&n| n <= i64::MAX as u64)
            .ok_or_else(|| limit("combined essence too large"))?;
        let chunks = samples.chunks().iter().map(|c| crate::movie::Chunk { offset: c.offset+offset, ..*c }).collect();
        samples.place(chunks);
        offset = next;
        parts.push(data);
        let name = track.name(0x4802)?.or(src.name(0x4802)?).unwrap_or_default();
        let language_tag = meta.spoken(desc)?;
        let language = crate::matroska::language_code(language_tag.as_deref().unwrap_or("und"));
        let first = if video_track { &mut picture } else { &mut sound };
        tracks.push(ForeignTrack {
            handler: if video_track { *b"vide" } else { *b"soun" },
            entry, timescale: scale, samples, played: vec![edit], size,
            matrix: [1.0,0.0,0.0,1.0,0.0,0.0], language, language_tag, name,
            is_enabled: !*first, groups: vec![],
        });
        *first = true;
    }
    if tracks.is_empty() { return Err(limit("no local picture or sound tracks")); }
    if !payloads.is_empty() { return Err(bad("essence not linked to a material track")); }
    let (movie,_) = foreign::movie(Input::joined(parts),tracks,Facts { title,..Facts::default() })?;
    Ok((movie,Foreign { format: "mxf", size: input.length(), unrecognized: 0, left_out }))
}
