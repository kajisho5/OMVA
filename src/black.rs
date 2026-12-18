// black: black frame detection for H.264 video tracks in MP4/MOV.
// Contract: docs/black-spec.md. Section numbers in comments refer to it.

#[path = "usage.rs"] mod usage;
#[path = "h264.rs"] mod h264;

use std::sync::atomic::{AtomicUsize, Ordering};

pub struct PErr { pub code: String, pub category: String, pub message: String }
pub type R<T> = Result<T, PErr>;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "corrupt_file".to_string(), message: msg.to_string() }
}
pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "unsupported_format".to_string(), message: msg.to_string() }
}
pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "io_error".to_string(), message: msg.to_string() }
}
pub fn invalid_arg(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "invalid_argument".to_string(), message: msg.to_string() }
}
pub fn verify_failed(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "verification_failed".to_string(), message: msg.to_string() }
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(&e.code), json_escape(&e.category), json_escape(&e.message)
    )
}

const USAGE: &str = "Usage: black [--format json|xml|csv] [--track <n>] [--pixel-threshold <p>] [--picture-ratio <r>] [--min-duration <seconds>] <input>";

const FLAGS: &[&str] = &["--format", "--track", "--pixel-threshold", "--picture-ratio", "--min-duration"];

// ---------- arguments (§2) ----------

/// A decimal number as written on the command line: (a + b / 10^k), with an
/// optional leading minus. Every judgment is made on these integers (§5.1).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dec { neg: bool, a: u128, b: u128, k: u32 }

impl Dec {
    /// 10^k. k is 18 or less.
    fn pow(&self) -> u128 { 10u128.pow(self.k) }
    /// The value times 10^k. a has at most 12 digits, so this is below 10^31.
    fn num(&self) -> u128 { self.a * self.pow() + self.b }
    /// The value written without loss (§6): no leading zeros, no trailing
    /// fractional zeros, at least one fractional digit. The sign is not written.
    fn canonical(&self) -> String {
        let mut frac = if self.k == 0 { String::new() } else { format!("{:0width$}", self.b, width = self.k as usize) };
        while frac.ends_with('0') { frac.pop(); }
        if frac.is_empty() { frac.push('0'); }
        format!("{}.{}", self.a, frac)
    }
}

/// The numeric grammar of §2.2 item 5.
fn parse_dec(s: &str) -> Option<Dec> {
    let mut chars = s.as_bytes();
    let mut neg = false;
    if chars.first() == Some(&b'-') {
        neg = true;
        chars = &chars[1..];
    }
    let mut i = 0;
    while i < chars.len() && chars[i].is_ascii_digit() { i += 1; }
    if i == 0 || i > 12 { return None; }
    let a: u128 = std::str::from_utf8(&chars[..i]).ok()?.parse().ok()?;
    let mut rest = &chars[i..];
    let mut b: u128 = 0;
    let mut k: u32 = 0;
    if !rest.is_empty() {
        if rest[0] != b'.' { return None; }
        rest = &rest[1..];
        let mut j = 0;
        while j < rest.len() && rest[j].is_ascii_digit() { j += 1; }
        if j == 0 || j > 18 { return None; }
        if j != rest.len() { return None; }
        k = j as u32;
        b = std::str::from_utf8(&rest[..j]).ok()?.parse().ok()?;
    }
    Some(Dec { neg, a, b, k })
}

struct Args {
    format: String,
    track: u64,
    pixel: Dec,
    ratio: Dec,
    min_dur: Dec,
    input: String,
}

/// Argument syntax (§2.2). Err(()) is a usage error.
fn parse_args(args: &[String]) -> Result<Args, ()> {
    let mut format = "json".to_string();
    let mut track: u64 = 1;
    let mut pixel = Dec { neg: false, a: 0, b: 10, k: 2 };
    let mut ratio = Dec { neg: false, a: 0, b: 98, k: 2 };
    let mut min_dur = Dec { neg: false, a: 2, b: 0, k: 1 };
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with("--") {
            let (name, inline_val) = match a.find('=') {
                Some(p) => (&a[..p], Some(a[p + 1..].to_string())),
                None => (a.as_str(), None),
            };
            if !FLAGS.contains(&name) { return Err(()); }
            let value = match inline_val {
                Some(v) => v,
                None => {
                    if i + 1 >= args.len() { return Err(()); }
                    i += 1;
                    args[i].clone()
                }
            };
            match name {
                "--format" => {
                    if value != "json" && value != "xml" && value != "csv" { return Err(()); }
                    format = value;
                }
                "--track" => {
                    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return Err(()); }
                    let v: u64 = value.parse().map_err(|_| ())?;
                    if v == 0 { return Err(()); }
                    track = v;
                }
                "--pixel-threshold" => pixel = parse_dec(&value).ok_or(())?,
                "--picture-ratio" => ratio = parse_dec(&value).ok_or(())?,
                "--min-duration" => min_dur = parse_dec(&value).ok_or(())?,
                _ => return Err(()),
            }
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(());
        } else {
            positional.push(a.clone());
            i += 1;
        }
    }
    if positional.len() != 1 { return Err(()); }
    Ok(Args { format, track, pixel, ratio, min_dur, input: positional[0].clone() })
}

/// Validation of argument values (§2.4 step 2).
fn validate_values(args: &Args) -> R<()> {
    if args.pixel.neg || args.ratio.neg || args.min_dur.neg {
        return Err(invalid_arg("invalid_range", "negative value"));
    }
    if args.pixel.num() > args.pixel.pow() {
        return Err(invalid_arg("invalid_range", "pixel threshold above 1"));
    }
    if args.ratio.num() > args.ratio.pow() {
        return Err(invalid_arg("invalid_range", "picture ratio above 1"));
    }
    Ok(())
}

// ---------- box parsing (frame specification §3) ----------

struct BoxInfo {
    typ: [u8; 4],
    content_start: usize,
    box_end: usize,
}

fn parse_box(data: &[u8], start: usize, region_end: usize) -> R<BoxInfo> {
    if start + 8 > region_end {
        return Err(corrupt("invalid_header", "box header truncated"));
    }
    let size32 = u32::from_be_bytes([data[start], data[start + 1], data[start + 2], data[start + 3]]) as u64;
    let typ = [data[start + 4], data[start + 5], data[start + 6], data[start + 7]];
    let (header_len, size): (usize, u64);
    if size32 == 1 {
        if start + 16 > region_end {
            return Err(corrupt("invalid_header", "box header truncated"));
        }
        let big = u64::from_be_bytes([
            data[start + 8], data[start + 9], data[start + 10], data[start + 11],
            data[start + 12], data[start + 13], data[start + 14], data[start + 15],
        ]);
        header_len = 16;
        size = big;
    } else if size32 == 0 {
        header_len = 8;
        size = (region_end - start) as u64;
    } else {
        header_len = 8;
        size = size32;
    }
    if size < header_len as u64 {
        return Err(corrupt("invalid_header", "box size smaller than header"));
    }
    // A 64-bit size can exceed the address space; that is a box that extends
    // beyond its region like any other.
    let box_end = match (start as u64).checked_add(size) {
        Some(end) if end <= region_end as u64 => end as usize,
        _ => return Err(corrupt("truncated", "box extends beyond region")),
    };
    Ok(BoxInfo { typ, content_start: start + header_len, box_end })
}

fn iter_boxes(data: &[u8], start: usize, end: usize) -> R<Vec<BoxInfo>> {
    let mut v = Vec::new();
    let mut pos = start;
    while pos < end {
        let b = parse_box(data, pos, end)?;
        pos = b.box_end;
        v.push(b);
    }
    Ok(v)
}

fn find_box<'a>(boxes: &'a [BoxInfo], typ: &[u8; 4]) -> Option<&'a BoxInfo> {
    boxes.iter().find(|b| &b.typ == typ)
}

struct SttsEntry { count: u32, delta: u32 }
struct CttsEntry { count: u32, offset: i32 }
struct StscEntry { first_chunk: u32, samples_per_chunk: u32, sdi: u32 }

/// Sample sizes as `stsz` declares them. A uniform size is not expanded, so
/// a table that declares more samples than the file can hold costs nothing
/// until the samples are located.
enum SampleSizes {
    Table(Vec<u32>),
    Uniform { size: u32, count: u32 },
}

impl SampleSizes {
    fn len(&self) -> usize {
        match self {
            SampleSizes::Table(v) => v.len(),
            SampleSizes::Uniform { count, .. } => *count as usize,
        }
    }
    fn get(&self, i: usize) -> u32 {
        match self {
            SampleSizes::Table(v) => v[i],
            SampleSizes::Uniform { size, .. } => *size,
        }
    }
}

struct TrackInfo {
    codec_type: String,
    timescale: u32,
    e: i64,
    stsd_entries: Vec<(usize, usize, [u8; 4])>, // offset (absolute), size, fourcc
    stts: Vec<SttsEntry>,
    ctts: Vec<CttsEntry>,
    stsc: Vec<StscEntry>,
    sizes: SampleSizes,
    chunk_offsets: Vec<u64>,
    usable: bool,
}

impl TrackInfo {
    fn bare(codec_type: &str, timescale: u32, e: i64, usable: bool) -> TrackInfo {
        TrackInfo {
            codec_type: codec_type.to_string(),
            timescale,
            e,
            stsd_entries: Vec::new(),
            stts: Vec::new(),
            ctts: Vec::new(),
            stsc: Vec::new(),
            sizes: SampleSizes::Table(Vec::new()),
            chunk_offsets: Vec::new(),
            usable,
        }
    }
}

fn read_u32(d: &[u8], o: usize) -> R<u32> {
    if o + 4 > d.len() { return Err(corrupt("truncated", "truncated field")); }
    Ok(u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]))
}
fn read_u64(d: &[u8], o: usize) -> R<u64> {
    if o + 8 > d.len() { return Err(corrupt("truncated", "truncated field")); }
    Ok(u64::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3], d[o + 4], d[o + 5], d[o + 6], d[o + 7]]))
}

/// One track, read the way frame reads it. `stss` is not read (§3.1).
fn parse_track(data: &[u8], trak: &BoxInfo, selected: bool) -> R<TrackInfo> {
    let trak_boxes = iter_boxes(data, trak.content_start, trak.box_end)?;
    let mdia = match find_box(&trak_boxes, b"mdia") {
        Some(m) => m,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing mdia")); }
            return Ok(TrackInfo::bare("data", 0, 0, false));
        }
    };
    let mdia_boxes = iter_boxes(data, mdia.content_start, mdia.box_end)?;

    let hdlr = match find_box(&mdia_boxes, b"hdlr") {
        Some(h) => h,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing hdlr")); }
            return Ok(TrackInfo::bare("data", 0, 0, false));
        }
    };
    let hc = &data[hdlr.content_start..hdlr.box_end];
    if hc.len() < 12 {
        if selected { return Err(corrupt("truncated", "hdlr truncated")); }
        return Ok(TrackInfo::bare("data", 0, 0, false));
    }
    let codec_type = match &hc[8..12] {
        b"vide" => "video",
        b"soun" => "audio",
        b"text" | b"subt" | b"sbtl" => "subtitle",
        _ => "data",
    };

    let mdhd = match find_box(&mdia_boxes, b"mdhd") {
        Some(m) => m,
        None => {
            if selected { return Err(corrupt("missing_required_box", "missing mdhd")); }
            return Ok(TrackInfo::bare(codec_type, 0, 0, false));
        }
    };
    let mc = &data[mdhd.content_start..mdhd.box_end];
    if mc.is_empty() {
        return Err(corrupt("truncated", "mdhd truncated"));
    }
    let timescale = match mc[0] {
        0 => read_u32(mc, 12)?,
        1 => read_u32(mc, 20)?,
        _ => return Err(corrupt("invalid_header", "bad mdhd version")),
    };
    if timescale == 0 {
        return Err(corrupt("invalid_header", "zero timescale"));
    }

    // E: the media_time of the first non-empty edit (frame specification §4.2).
    let mut e: i64 = 0;
    if let Some(edts) = find_box(&trak_boxes, b"edts") {
        let edts_boxes = iter_boxes(data, edts.content_start, edts.box_end)?;
        if let Some(elst) = find_box(&edts_boxes, b"elst") {
            let ec = &data[elst.content_start..elst.box_end];
            if ec.is_empty() { return Err(corrupt("truncated", "elst truncated")); }
            let ver = ec[0];
            let count = read_u32(ec, 4)?;
            let mut off = 8usize;
            let mut found = false;
            for _ in 0..count {
                let media_time: i64;
                if ver == 1 {
                    if off + 16 > ec.len() { return Err(corrupt("truncated", "elst truncated")); }
                    media_time = read_u64(ec, off + 8)? as i64;
                    off += 16;
                } else {
                    if off + 8 > ec.len() { return Err(corrupt("truncated", "elst truncated")); }
                    media_time = read_u32(ec, off + 4)? as i32 as i64;
                    off += 8;
                }
                if !found && media_time >= 0 {
                    e = media_time;
                    found = true;
                }
            }
        }
    }

    if !selected {
        return Ok(TrackInfo::bare(codec_type, timescale, e, true));
    }

    let minf = find_box(&mdia_boxes, b"minf").ok_or_else(|| corrupt("missing_required_box", "missing minf"))?;
    let minf_boxes = iter_boxes(data, minf.content_start, minf.box_end)?;
    let stbl = find_box(&minf_boxes, b"stbl").ok_or_else(|| corrupt("missing_required_box", "missing stbl"))?;
    let stbl_boxes = iter_boxes(data, stbl.content_start, stbl.box_end)?;

    let stsd = find_box(&stbl_boxes, b"stsd").ok_or_else(|| corrupt("missing_required_box", "missing stsd"))?;
    let sc = &data[stsd.content_start..stsd.box_end];
    if sc.len() < 8 { return Err(corrupt("truncated", "stsd truncated")); }
    let entry_count = read_u32(sc, 4)?;
    let mut stsd_entries = Vec::new();
    let mut pos = 8usize;
    for _ in 0..entry_count {
        if pos + 8 > sc.len() { return Err(corrupt("truncated", "stsd entry truncated")); }
        let esize = read_u32(sc, pos)? as usize;
        let fourcc = [sc[pos + 4], sc[pos + 5], sc[pos + 6], sc[pos + 7]];
        if esize < 8 || pos + esize > sc.len() { return Err(corrupt("truncated", "stsd entry truncated")); }
        stsd_entries.push((stsd.content_start + pos, esize, fourcc));
        pos += esize;
    }

    let stts_box = find_box(&stbl_boxes, b"stts").ok_or_else(|| corrupt("missing_required_box", "missing stts"))?;
    let tc = &data[stts_box.content_start..stts_box.box_end];
    if tc.len() < 8 { return Err(corrupt("truncated", "stts truncated")); }
    let scount = read_u32(tc, 4)?;
    if 8usize + (scount as usize).saturating_mul(8) > tc.len() { return Err(corrupt("truncated", "stts truncated")); }
    let mut stts = Vec::new();
    let mut p = 8usize;
    for _ in 0..scount {
        stts.push(SttsEntry { count: read_u32(tc, p)?, delta: read_u32(tc, p + 4)? });
        p += 8;
    }

    let mut ctts = Vec::new();
    if let Some(cb) = find_box(&stbl_boxes, b"ctts") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.is_empty() { return Err(corrupt("truncated", "ctts truncated")); }
        let ver = cc[0];
        if ver != 0 && ver != 1 { return Err(corrupt("invalid_header", "bad ctts version")); }
        let count = read_u32(cc, 4)?;
        if 8usize + (count as usize).saturating_mul(8) > cc.len() { return Err(corrupt("truncated", "ctts truncated")); }
        let mut p = 8usize;
        for _ in 0..count {
            ctts.push(CttsEntry { count: read_u32(cc, p)?, offset: read_u32(cc, p + 4)? as i32 });
            p += 8;
        }
    }

    let stsc_box = find_box(&stbl_boxes, b"stsc").ok_or_else(|| corrupt("missing_required_box", "missing stsc"))?;
    let scc = &data[stsc_box.content_start..stsc_box.box_end];
    if scc.len() < 8 { return Err(corrupt("truncated", "stsc truncated")); }
    let cnt = read_u32(scc, 4)?;
    if 8usize + (cnt as usize).saturating_mul(12) > scc.len() { return Err(corrupt("truncated", "stsc truncated")); }
    let mut stsc = Vec::new();
    let mut p = 8usize;
    for _ in 0..cnt {
        stsc.push(StscEntry {
            first_chunk: read_u32(scc, p)?,
            samples_per_chunk: read_u32(scc, p + 4)?,
            sdi: read_u32(scc, p + 8)?,
        });
        p += 12;
    }

    let stsz_box = find_box(&stbl_boxes, b"stsz").ok_or_else(|| corrupt("missing_required_box", "missing stsz"))?;
    let zc = &data[stsz_box.content_start..stsz_box.box_end];
    if zc.len() < 12 { return Err(corrupt("truncated", "stsz truncated")); }
    let sample_size = read_u32(zc, 4)?;
    let sample_count = read_u32(zc, 8)?;
    let sizes = if sample_size == 0 {
        if 12usize + (sample_count as usize).saturating_mul(4) > zc.len() { return Err(corrupt("truncated", "stsz truncated")); }
        let mut v = Vec::with_capacity(sample_count as usize);
        let mut p = 12usize;
        for _ in 0..sample_count {
            v.push(read_u32(zc, p)?);
            p += 4;
        }
        SampleSizes::Table(v)
    } else {
        SampleSizes::Uniform { size: sample_size, count: sample_count }
    };

    let mut chunk_offsets = Vec::new();
    if let Some(cb) = find_box(&stbl_boxes, b"stco") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.len() < 8 { return Err(corrupt("truncated", "stco truncated")); }
        let cnt = read_u32(cc, 4)?;
        if 8usize + (cnt as usize).saturating_mul(4) > cc.len() { return Err(corrupt("truncated", "stco truncated")); }
        let mut p = 8usize;
        for _ in 0..cnt {
            chunk_offsets.push(read_u32(cc, p)? as u64);
            p += 4;
        }
    } else if let Some(cb) = find_box(&stbl_boxes, b"co64") {
        let cc = &data[cb.content_start..cb.box_end];
        if cc.len() < 8 { return Err(corrupt("truncated", "co64 truncated")); }
        let cnt = read_u32(cc, 4)?;
        if 8usize + (cnt as usize).saturating_mul(8) > cc.len() { return Err(corrupt("truncated", "co64 truncated")); }
        let mut p = 8usize;
        for _ in 0..cnt {
            chunk_offsets.push(read_u64(cc, p)?);
            p += 8;
        }
    } else {
        return Err(corrupt("missing_required_box", "missing stco/co64"));
    }

    Ok(TrackInfo {
        codec_type: codec_type.to_string(),
        timescale,
        e,
        stsd_entries,
        stts,
        ctts,
        stsc,
        sizes,
        chunk_offsets,
        usable: true,
    })
}

// ---------- sample locations (§3.3) ----------

struct SampleLoc { offset: u64, size: u32, sdi: u32 }

/// The byte range and sample description index of every sample, by one walk
/// over the chunks. The `stsc` entry that applies to chunk c is the last
/// entry in table order whose first_chunk is c or less.
fn locate_all(ti: &TrackInfo, file_len: u64) -> R<Vec<SampleLoc>> {
    let n = ti.sizes.len();
    // Entries in ascending first_chunk. While the chunk number rises, the
    // entry that applies is the largest table index among those passed.
    let mut by_first: Vec<usize> = (0..ti.stsc.len()).collect();
    by_first.sort_by_key(|&i| (ti.stsc[i].first_chunk, i));
    let mut passed = 0usize;
    let mut applies: Option<usize> = None;

    let mut out: Vec<SampleLoc> = Vec::new();
    let mut chunk: u64 = 1;
    while out.len() < n {
        if chunk > ti.chunk_offsets.len() as u64 {
            return Err(corrupt("truncated", "sample location beyond chunks"));
        }
        while passed < by_first.len() && (ti.stsc[by_first[passed]].first_chunk as u64) <= chunk {
            let idx = by_first[passed];
            applies = Some(match applies { Some(a) => a.max(idx), None => idx });
            passed += 1;
        }
        let (spc, sdi) = match applies {
            Some(a) => (ti.stsc[a].samples_per_chunk, ti.stsc[a].sdi),
            None => (1, 1),
        };
        let mut off = ti.chunk_offsets[(chunk - 1) as usize];
        let mut in_chunk = 0u32;
        while in_chunk < spc && out.len() < n {
            let size = ti.sizes.get(out.len());
            let end = match off.checked_add(size as u64) {
                Some(end) if end <= file_len => end,
                _ => return Err(corrupt("truncated", "sample data beyond file")),
            };
            out.push(SampleLoc { offset: off, size, sdi });
            off = end;
            in_chunk += 1;
        }
        chunk += 1;
    }
    Ok(out)
}

// ---------- presentation times (§3.2) ----------

struct Times {
    dts: Vec<i64>,
    raw_pts: Vec<i64>,
    /// Positions in presentation order: order[j] is the sample index σ(j).
    order: Vec<usize>,
    /// t_0 .. t_N in units of 1/timescale.
    ticks: Vec<i64>,
}

fn presentation_times(ti: &TrackInfo, n: usize) -> R<Times> {
    let mut dts: Vec<i64> = Vec::with_capacity(n);
    let mut delta: Vec<u32> = Vec::with_capacity(n);
    let mut cur: i64 = 0;
    'stts: for e in &ti.stts {
        for _ in 0..e.count {
            if dts.len() >= n { break 'stts; }
            dts.push(cur);
            delta.push(e.delta);
            cur = cur.checked_add(e.delta as i64).ok_or_else(|| corrupt("invalid_header", "dts overflow"))?;
        }
    }
    // Samples that stts does not cover repeat the last time, with delta 0.
    while dts.len() < n {
        dts.push(cur);
        delta.push(0);
    }

    let mut cto: Vec<i64> = vec![0i64; n];
    let mut idx = 0usize;
    'ctts: for e in &ti.ctts {
        for _ in 0..e.count {
            if idx >= n { break 'ctts; }
            cto[idx] = e.offset as i64;
            idx += 1;
        }
    }

    let mut raw_pts: Vec<i64> = Vec::with_capacity(n);
    for i in 0..n {
        raw_pts.push(dts[i].checked_add(cto[i]).ok_or_else(|| corrupt("invalid_header", "pts overflow"))?);
    }

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (raw_pts[i], i));

    let mut ticks: Vec<i64> = Vec::with_capacity(n + 1);
    for &i in &order {
        ticks.push(raw_pts[i].checked_sub(ti.e).ok_or_else(|| corrupt("invalid_header", "pts overflow"))?);
    }
    let last = order[n - 1];
    ticks.push(ticks[n - 1].checked_add(delta[last] as i64).ok_or_else(|| corrupt("invalid_header", "pts overflow"))?);

    Ok(Times { dts, raw_pts, order, ticks })
}

// ---------- configuration record (frame specification §3.5) ----------

fn read_avcc(data: &[u8], entry_off: usize, entry_size: usize) -> R<h264::Config> {
    if entry_size < 86 {
        return Err(corrupt("missing_required_box", "no avcC"));
    }
    let child_boxes = iter_boxes(data, entry_off + 86, entry_off + entry_size)?;
    let avcc = find_box(&child_boxes, b"avcC").ok_or_else(|| corrupt("missing_required_box", "no avcC"))?;
    let ac = &data[avcc.content_start..avcc.box_end];
    if ac.len() < 6 {
        return Err(corrupt("truncated", "avcC truncated"));
    }
    if ac[0] != 1 {
        return Err(corrupt("invalid_header", "bad avcC version"));
    }
    let length_size_minus_one = ac[4] & 0x03;
    if length_size_minus_one == 2 {
        return Err(corrupt("invalid_header", "bad nal length size"));
    }
    let sps_count = ac[5] & 0x1F;
    if sps_count == 0 {
        return Err(corrupt("missing_required_box", "no SPS"));
    }
    let mut p = 6usize;
    let mut sps = Vec::new();
    for _ in 0..sps_count {
        if p + 2 > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        let len = u16::from_be_bytes([ac[p], ac[p + 1]]) as usize;
        p += 2;
        if p + len > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        sps.push(ac[p..p + len].to_vec());
        p += len;
    }
    if p >= ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
    let pps_count = ac[p];
    p += 1;
    let mut pps = Vec::new();
    for _ in 0..pps_count {
        if p + 2 > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        let len = u16::from_be_bytes([ac[p], ac[p + 1]]) as usize;
        p += 2;
        if p + len > ac.len() { return Err(corrupt("truncated", "avcC truncated")); }
        pps.push(ac[p..p + len].to_vec());
        p += len;
    }
    Ok(h264::Config { sps, pps, nal_length_size: (length_size_minus_one + 1) as usize })
}

// ---------- requests (§4.1) ----------

/// Whether the sample contains a NAL unit of type 5, walking it as
/// length-prefixed NAL units. The walk stops at the end of the sample, at a
/// length of 0, or at a length that extends beyond the sample.
fn contains_idr_nal(sample: &[u8], nal_length_size: usize) -> bool {
    let mut p = 0usize;
    loop {
        if sample.len() - p < nal_length_size { return false; }
        let mut len = 0usize;
        for &b in &sample[p..p + nal_length_size] {
            len = (len << 8) | b as usize;
        }
        p += nal_length_size;
        if len == 0 || len > sample.len() - p { return false; }
        if sample[p] & 0x1f == 5 { return true; }
        p += len;
    }
}

// ---------- detection (§5) ----------

/// The luma threshold T (§5.1).
fn luma_threshold(p: &Dec, full_range: bool) -> u32 {
    if full_range {
        (p.num() * 255 / p.pow()) as u32
    } else {
        16 + (p.num() * 219 / p.pow()) as u32
    }
}

/// The smallest number of black pixels for which a picture is black: ceil(r * W * H).
fn min_black_pixels(r: &Dec, pixels: u128) -> u128 {
    let v = r.num() * pixels;
    v / r.pow() + if v % r.pow() != 0 { 1 } else { 0 }
}

/// B / (W * H) >= r, evaluated exactly.
fn is_black_picture(black_pixels: u64, r: &Dec, pixels: u128) -> bool {
    (black_pixels as u128) * r.pow() >= r.num() * pixels
}

/// First count: each luma value of the display region is compared with T.
fn count_direct(y: &[u8], stride: usize, w: usize, h: usize, t: u32) -> u64 {
    if t >= 255 {
        return (w as u64) * (h as u64); // every 8-bit value is <= T
    }
    let t = t as u8;
    let mut n = 0u64;
    for row in 0..h {
        let line = &y[row * stride..row * stride + w];
        n += line.iter().filter(|&&v| v <= t).count() as u64;
    }
    n
}

/// Second count: a 256-bin histogram, then the sum of the bins 0 to T.
/// Returns (that sum, the sum of all bins).
///
/// The histogram is gathered in four partial tables, one for each of four
/// neighbouring samples, so that equal neighbours do not wait for one
/// another's bin; the tables are added up before they can overflow.
fn count_histogram(y: &[u8], stride: usize, w: usize, h: usize, t: u32) -> (u64, u64) {
    let mut hist = [0u64; 256];
    let mut part = [[0u32; 256]; 4];
    let mut pending = 0u64; // samples in the partial tables
    for row in 0..h {
        if pending + (w as u64) > u32::MAX as u64 {
            fold_partial_tables(&mut hist, &mut part);
            pending = 0;
        }
        pending += w as u64;
        let line = &y[row * stride..row * stride + w];
        let mut fours = line.chunks_exact(4);
        for q in &mut fours {
            part[0][q[0] as usize] += 1;
            part[1][q[1] as usize] += 1;
            part[2][q[2] as usize] += 1;
            part[3][q[3] as usize] += 1;
        }
        for &v in fours.remainder() {
            part[0][v as usize] += 1;
        }
    }
    fold_partial_tables(&mut hist, &mut part);
    let upto = (t as usize).min(255);
    (hist[..=upto].iter().sum(), hist.iter().sum())
}

fn fold_partial_tables(hist: &mut [u64; 256], part: &mut [[u32; 256]; 4]) {
    for table in part.iter_mut() {
        for (bin, n) in hist.iter_mut().zip(table.iter_mut()) {
            *bin += *n as u64;
            *n = 0;
        }
    }
}

// ---------- worker threads (§4.3) ----------

/// Runs `job(i)` for every i in 0..n on up to `workers` threads, the
/// calling thread included, and returns the results by index.
///
/// When `ends(&result)` holds for a result, the jobs after it need not run
/// and may be left as None; every job before it still runs to its end. A
/// helper thread that cannot be started is not an error: the others do its
/// work.
fn run_side_by_side<T, J, E>(n: usize, workers: usize, job: J, ends: E) -> Vec<Option<T>>
where
    T: Send,
    J: Fn(usize) -> T + Sync,
    E: Fn(&T) -> bool + Sync,
{
    let next = AtomicUsize::new(0);
    let first_end = AtomicUsize::new(usize::MAX);
    let run = || -> Vec<(usize, T)> {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n || first_end.load(Ordering::Relaxed) < i {
                break;
            }
            let result = job(i);
            if ends(&result) {
                first_end.fetch_min(i, Ordering::Relaxed);
            }
            done.push((i, result));
        }
        done
    };

    let mut results: Vec<Option<T>> = Vec::new();
    results.resize_with(n, || None);
    let helpers = workers.min(n).saturating_sub(1);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..helpers {
            // The stack size a main thread usually has, so that a helper can
            // decode whatever the calling thread can.
            if let Ok(h) = std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(scope, &run) {
                handles.push(h);
            }
        }
        for (i, result) in run() {
            results[i] = Some(result);
        }
        for h in handles {
            match h.join() {
                Ok(list) => {
                    for (i, result) in list {
                        results[i] = Some(result);
                    }
                }
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
    });
    results
}

/// (width, height, full_range) of a decoded picture.
type Picture = (u32, u32, bool);

/// The two counts of one picture: (first count, second count, whether the
/// histogram summed to W x H).
type Counts = (u64, u64, bool);

/// What processing one request (§4.2) gave.
struct RequestOutcome {
    /// The first frame of the response, once it has passed its own checks.
    /// The caller compares it with the first frame of the track.
    first_picture: Option<Picture>,
    /// The backend id and the counts by source index, or the first error.
    result: R<(String, Vec<Counts>)>,
}

/// Checks a response (§4.2) frame by frame in the order the backend
/// returned it, then counts the black pixels of its pictures (§7) on up to
/// `count_workers` threads. Returns the counts by source index.
fn examine_response(
    frames: &[h264::DecodedFrame],
    expected: usize,
    pixel: &Dec,
    count_workers: usize,
    first_picture: &mut Option<Picture>,
) -> R<Vec<Counts>> {
    if frames.len() != expected {
        return Err(verify_failed("mismatch", "backend did not return one frame per access unit"));
    }
    let mut seen = vec![false; expected];
    for f in frames {
        let si = f.source_index as usize;
        if si >= seen.len() || seen[si] {
            return Err(verify_failed("mismatch", "backend returned an unexpected source index"));
        }
        seen[si] = true;
        let (w, h) = (f.width as usize, f.height as usize);
        let y = &f.planes[0];
        let stride = y.stride as usize;
        let fits = w > 0 && h > 0 && stride >= w
            && stride.checked_mul(h).map_or(false, |need| y.data.len() >= need);
        if !fits {
            return Err(verify_failed("mismatch", "backend returned a luma plane smaller than the picture"));
        }
        let this: Picture = (f.width, f.height, f.color.full_range);
        match *first_picture {
            None => *first_picture = Some(this),
            Some(p) if p != this => {
                return Err(unsupported("unsupported_format", "picture size or range changes within the track"));
            }
            _ => {}
        }
    }
    let threshold = match *first_picture {
        Some((_, _, full_range)) => luma_threshold(pixel, full_range),
        None => return Err(verify_failed("mismatch", "no picture was decoded")),
    };

    let counted = run_side_by_side(
        frames.len(),
        count_workers,
        |k| -> Counts {
            let f = &frames[k];
            let (w, h) = (f.width as usize, f.height as usize);
            let y = &f.planes[0];
            let stride = y.stride as usize;
            let direct = count_direct(&y.data, stride, w, h, threshold);
            let (upto, total) = count_histogram(&y.data, stride, w, h, threshold);
            (direct, upto, total == (w as u64) * (h as u64))
        },
        |_| false,
    );
    let mut counts: Vec<Counts> = vec![(0, 0, false); expected];
    for (f, c) in frames.iter().zip(counted) {
        match c {
            Some(c) => counts[f.source_index as usize] = c,
            None => return Err(verify_failed("mismatch", "a picture was not counted")),
        }
    }
    Ok(counts)
}

/// First scan (§5.3 as written): a state machine over the pictures in
/// presentation order; a run is kept if (t_e - t_s) * 10^k >= d * timescale.
fn scan_runs(black: &[bool], ticks: &[i64], d: &Dec, timescale: u32) -> Vec<(usize, usize)> {
    let n = black.len();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for j in 0..=n {
        let is_black = j < n && black[j];
        match (start, is_black) {
            (None, true) => start = Some(j),
            (Some(s), false) => {
                let span = (ticks[j] as i128 - ticks[s] as i128) as u128;
                let long_enough = match d.num().checked_mul(timescale as u128) {
                    Some(rhs) => span * d.pow() >= rhs,
                    None => false, // D exceeds every representable duration
                };
                if long_enough { out.push((s, j)); }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Second scan: the positions of the black pictures are collected, grouped
/// into consecutive positions, and compared with the minimum number of ticks
/// ceil(d * timescale / 10^k).
fn rescan_runs(black: &[bool], ticks: &[i64], d: &Dec, timescale: u32) -> Vec<(usize, usize)> {
    let min_ticks: u128 = match d.num().checked_mul(timescale as u128) {
        Some(v) => v / d.pow() + if v % d.pow() != 0 { 1 } else { 0 },
        None => return Vec::new(),
    };
    let positions: Vec<usize> = (0..black.len()).filter(|&j| black[j]).collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < positions.len() {
        let mut k = i;
        while k + 1 < positions.len() && positions[k + 1] == positions[k] + 1 { k += 1; }
        let (s, e) = (positions[i], positions[k] + 1);
        let span = (ticks[e] as i128 - ticks[s] as i128) as u128;
        if span >= min_ticks { out.push((s, e)); }
        i = k + 1;
    }
    out
}

/// The structural conditions of the `segments_consistency` check (§7).
fn segments_consistent(segs: &[(usize, usize)], black: &[bool], black_frames: u64) -> bool {
    let n = black.len();
    let mut prev_end: Option<usize> = None;
    let mut sum = 0u64;
    for &(s, e) in segs {
        if !(s < e && e <= n) { return false; }
        if let Some(pe) = prev_end {
            if s <= pe { return false; }
        }
        if !black[s..e].iter().all(|&b| b) { return false; }
        if s > 0 && black[s - 1] { return false; }
        if e < n && black[e] { return false; }
        sum += (e - s) as u64;
        prev_end = Some(e);
    }
    sum == black_frames
}

// ---------- report (§6) ----------

struct Check { name: &'static str, expected: String, actual: String, ok: bool }

struct Segment { start: usize, end: usize, start_tick: i64, end_tick: i64, min_black: u64 }

struct Report {
    path: String,
    track_index: usize,
    backend_id: String,
    width: u32,
    height: u32,
    full_range: bool,
    timescale: u32,
    frames: usize,
    first_tick: i64,
    last_tick: i64,
    pixel: Dec,
    ratio: Dec,
    min_dur: Dec,
    luma_threshold: u32,
    min_black_pixels: u128,
    segments: Vec<Segment>,
    checks: Vec<Check>,
}

/// num / den with exactly 6 fractional digits, rounded half away from zero.
fn fixed6(num: i128, den: i128) -> String {
    let neg = (num < 0) != (den < 0) && num != 0;
    let scaled = num.unsigned_abs() * 1_000_000u128;
    let den_abs = den.unsigned_abs();
    let mut q = scaled / den_abs;
    if (scaled % den_abs) * 2 >= den_abs { q += 1; }
    format!("{}{}.{:06}", if neg && q != 0 { "-" } else { "" }, q / 1_000_000, q % 1_000_000)
}

impl Report {
    fn pixels(&self) -> i128 { self.width as i128 * self.height as i128 }
    fn range(&self) -> &'static str { if self.full_range { "full" } else { "limited" } }
    fn secs(&self, ticks: i128) -> String { fixed6(ticks, self.timescale as i128) }
    fn span(&self) -> i128 { self.last_tick as i128 - self.first_tick as i128 }
    fn black_frames(&self) -> u64 { self.segments.iter().map(|s| (s.end - s.start) as u64).sum() }
    fn black_ticks(&self) -> i128 {
        self.segments.iter().map(|s| s.end_tick as i128 - s.start_tick as i128).sum()
    }
    fn black_ratio(&self) -> String {
        if self.span() == 0 { fixed6(0, 1) } else { fixed6(self.black_ticks(), self.span()) }
    }
    /// The values of one segment, in the column order of §6.
    fn segment_values(&self, s: &Segment) -> [String; 9] {
        [
            s.start.to_string(),
            s.end.to_string(),
            (s.end - s.start).to_string(),
            s.start_tick.to_string(),
            s.end_tick.to_string(),
            self.secs(s.start_tick as i128),
            self.secs(s.end_tick as i128),
            self.secs(s.end_tick as i128 - s.start_tick as i128),
            fixed6(s.min_black as i128, self.pixels()),
        ]
    }

    fn to_json(&self) -> String {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str(&format!(
            "  \"input\": {{ \"path\": \"{}\", \"track_index\": {}, \"codec_name\": \"h264\", \"backend_id\": \"{}\", \"width\": {}, \"height\": {}, \"range\": \"{}\", \"timescale\": {}, \"frames\": {}, \"duration\": {} }},\n",
            json_escape(&self.path), self.track_index, json_escape(&self.backend_id), self.width, self.height,
            self.range(), self.timescale, self.frames, self.secs(self.span())
        ));
        s.push_str(&format!(
            "  \"parameters\": {{ \"pixel_threshold\": {}, \"luma_threshold\": {}, \"picture_ratio\": {}, \"min_black_pixels\": {}, \"min_duration\": {} }},\n",
            self.pixel.canonical(), self.luma_threshold, self.ratio.canonical(), self.min_black_pixels, self.min_dur.canonical()
        ));
        if self.segments.is_empty() {
            s.push_str("  \"segments\": [],\n");
        } else {
            s.push_str("  \"segments\": [\n");
            for (i, seg) in self.segments.iter().enumerate() {
                let v = self.segment_values(seg);
                s.push_str(&format!(
                    "    {{ \"start_frame\": {}, \"end_frame\": {}, \"frames\": {}, \"start_pts\": {}, \"end_pts\": {}, \"start\": {}, \"end\": {}, \"duration\": {}, \"min_black_ratio\": {} }}{}\n",
                    v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8],
                    if i + 1 < self.segments.len() { "," } else { "" }
                ));
            }
            s.push_str("  ],\n");
        }
        s.push_str(&format!(
            "  \"summary\": {{ \"segment_count\": {}, \"black_frames\": {}, \"total_black_duration\": {}, \"black_ratio\": {} }},\n",
            self.segments.len(), self.black_frames(), self.secs(self.black_ticks()), self.black_ratio()
        ));
        s.push_str("  \"verified\": true,\n");
        s.push_str("  \"checks\": [\n");
        for (i, c) in self.checks.iter().enumerate() {
            s.push_str(&format!(
                "    {{ \"name\": \"{}\", \"expected\": \"{}\", \"actual\": \"{}\", \"ok\": {} }}{}\n",
                json_escape(c.name), json_escape(&c.expected), json_escape(&c.actual), c.ok,
                if i + 1 < self.checks.len() { "," } else { "" }
            ));
        }
        s.push_str("  ]\n");
        s.push('}');
        s
    }

    fn to_xml(&self) -> String {
        let mut s = String::new();
        s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        s.push_str("<black verified=\"true\">\n");
        s.push_str(&format!(
            "  <input path=\"{}\" track_index=\"{}\" codec_name=\"h264\" backend_id=\"{}\" width=\"{}\" height=\"{}\" range=\"{}\" timescale=\"{}\" frames=\"{}\" duration=\"{}\"/>\n",
            xml_escape(&self.path), self.track_index, xml_escape(&self.backend_id), self.width, self.height,
            self.range(), self.timescale, self.frames, self.secs(self.span())
        ));
        s.push_str(&format!(
            "  <parameters pixel_threshold=\"{}\" luma_threshold=\"{}\" picture_ratio=\"{}\" min_black_pixels=\"{}\" min_duration=\"{}\"/>\n",
            self.pixel.canonical(), self.luma_threshold, self.ratio.canonical(), self.min_black_pixels, self.min_dur.canonical()
        ));
        if self.segments.is_empty() {
            s.push_str("  <segments/>\n");
        } else {
            s.push_str("  <segments>\n");
            for seg in &self.segments {
                let v = self.segment_values(seg);
                s.push_str(&format!(
                    "    <segment start_frame=\"{}\" end_frame=\"{}\" frames=\"{}\" start_pts=\"{}\" end_pts=\"{}\" start=\"{}\" end=\"{}\" duration=\"{}\" min_black_ratio=\"{}\"/>\n",
                    v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]
                ));
            }
            s.push_str("  </segments>\n");
        }
        s.push_str(&format!(
            "  <summary segment_count=\"{}\" black_frames=\"{}\" total_black_duration=\"{}\" black_ratio=\"{}\"/>\n",
            self.segments.len(), self.black_frames(), self.secs(self.black_ticks()), self.black_ratio()
        ));
        s.push_str("  <checks>\n");
        for c in &self.checks {
            s.push_str(&format!(
                "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
                xml_escape(c.name), xml_escape(&c.expected), xml_escape(&c.actual), c.ok
            ));
        }
        s.push_str("  </checks>\n");
        s.push_str("</black>");
        s
    }

    fn to_csv(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!(
            "input,{},{},h264,{},{},{},{},{},{},{}",
            csv_escape(&self.path), self.track_index, csv_escape(&self.backend_id), self.width, self.height,
            self.range(), self.timescale, self.frames, self.secs(self.span())
        ));
        lines.push(format!(
            "parameters,{},{},{},{},{}",
            self.pixel.canonical(), self.luma_threshold, self.ratio.canonical(), self.min_black_pixels, self.min_dur.canonical()
        ));
        for seg in &self.segments {
            lines.push(format!("segment,{}", self.segment_values(seg).join(",")));
        }
        lines.push(format!(
            "summary,{},{},{},{}",
            self.segments.len(), self.black_frames(), self.secs(self.black_ticks()), self.black_ratio()
        ));
        for c in &self.checks {
            lines.push(format!(
                "check,{},{},{},{}",
                csv_escape(c.name), csv_escape(&c.expected), csv_escape(&c.actual), c.ok
            ));
        }
        lines.push("verified,true".to_string());
        lines.join("\n")
    }
}

// ---------- run ----------

/// Steps 4 to 9 of §2.4 on the bytes of the input file.
fn analyze(data: &[u8], args: &Args) -> R<Report> {
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    analyze_with_workers(data, args, workers)
}

/// `analyze` with an explicit number of worker threads (§4.3). The report
/// and the error returned do not depend on `workers` (§2.5).
fn analyze_with_workers(data: &[u8], args: &Args, workers: usize) -> R<Report> {
    // Container parsing and track selection (§3.1).
    let top_boxes = iter_boxes(data, 0, data.len())?;
    let allowed: &[&[u8; 4]] = &[b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta"];
    if !top_boxes.iter().take(8).any(|b| allowed.iter().any(|a| **a == b.typ)) {
        return Err(unsupported("unsupported_format", "not a recognized container"));
    }
    let moov = find_box(&top_boxes, b"moov").ok_or_else(|| corrupt("missing_required_box", "missing moov"))?;
    let moov_boxes = iter_boxes(data, moov.content_start, moov.box_end)?;
    let traks: Vec<&BoxInfo> = moov_boxes.iter().filter(|b| &b.typ == b"trak").collect();

    let mut video_stream_indices: Vec<usize> = Vec::new();
    for (i, t) in traks.iter().enumerate() {
        if parse_track(data, t, false)?.codec_type == "video" {
            video_stream_indices.push(i);
        }
    }
    if video_stream_indices.is_empty() {
        return Err(unsupported("no_video_track", "no video track"));
    }
    if args.track > video_stream_indices.len() as u64 {
        return Err(invalid_arg("track_out_of_range", "track out of range"));
    }
    let track_index = video_stream_indices[(args.track - 1) as usize];
    let ti = parse_track(data, traks[track_index], true)?;
    if !ti.usable {
        return Err(corrupt("missing_required_box", "selected track unusable"));
    }
    let n = ti.sizes.len();
    if n == 0 {
        return Err(corrupt("no_keyframe", "no samples"));
    }

    // Sample locations (§3.3), then presentation times (§3.2).
    let locs = locate_all(&ti, data.len() as u64)?;
    let times = presentation_times(&ti, n)?;

    // Sample description and configuration record (§3.4).
    for loc in &locs {
        if loc.sdi == 0 || (loc.sdi as usize) > ti.stsd_entries.len() {
            return Err(corrupt("invalid_header", "bad sample description index"));
        }
    }
    if locs.iter().any(|l| l.sdi != locs[0].sdi) {
        return Err(unsupported("unsupported_format", "more than one sample description in use"));
    }
    let (entry_off, entry_size, fourcc) = ti.stsd_entries[(locs[0].sdi - 1) as usize];
    if &fourcc != b"avc1" {
        return Err(unsupported("unsupported_codec", "not avc1"));
    }
    let config = read_avcc(data, entry_off, entry_size)?;

    // Requests (§4.1): sample 0, and every later sample with an IDR NAL unit.
    let sample = |i: usize| -> &[u8] {
        let l = &locs[i];
        &data[l.offset as usize..l.offset as usize + l.size as usize]
    };
    let mut starts: Vec<usize> = vec![0];
    for i in 1..n {
        if contains_idr_nal(sample(i), config.nal_length_size) { starts.push(i); }
    }
    starts.push(n);

    // The requests are processed side by side (§4.3): decoding (§4.2) and
    // the two pixel counts (§7). The outcomes are then taken in sample
    // order, so that the first error is the one a serial run would meet.
    let requests = starts.len() - 1;
    let workers = workers.max(1);
    let count_workers = (workers / requests.min(workers)).max(1);
    let process = |r: usize| -> RequestOutcome {
        let (first, end) = (starts[r], starts[r + 1]);
        let aus: Vec<h264::AccessUnitIn> = (first..end)
            .map(|i| h264::AccessUnitIn { data: sample(i).to_vec(), pts: times.raw_pts[i], dts: times.dts[i] })
            .collect();
        let mut first_picture = None;
        let result = h264::decode_with_workers("h264", &config, &aus, ti.timescale, None, 1).and_then(|(id, frames)| {
            let counts = examine_response(&frames, aus.len(), &args.pixel, count_workers, &mut first_picture)?;
            Ok((id, counts))
        });
        RequestOutcome { first_picture, result }
    };
    let outcomes = run_side_by_side(requests, workers, process, |o| o.result.is_err());

    let mut backend_id = String::new();
    let mut picture: Option<Picture> = None;
    let mut count_a: Vec<u64> = vec![0; n];
    let mut count_b: Vec<u64> = vec![0; n];
    let mut histograms_complete = true;
    let mut examined = 0usize;
    for (r, outcome) in outcomes.into_iter().enumerate() {
        let outcome = match outcome {
            Some(o) => o,
            // Only requests after a failed one are left unprocessed, and
            // the failed one has already returned below.
            None => return Err(verify_failed("mismatch", "a request was not processed")),
        };
        if let Some(this) = outcome.first_picture {
            match picture {
                None => picture = Some(this),
                Some(p) if p != this => {
                    return Err(unsupported("unsupported_format", "picture size or range changes within the track"));
                }
                _ => {}
            }
        }
        let (id, counts) = outcome.result?;
        if r == 0 { backend_id = id; }
        for (si, (direct, upto, complete)) in counts.into_iter().enumerate() {
            let i = starts[r] + si;
            count_a[i] = direct;
            count_b[i] = upto;
            if !complete { histograms_complete = false; }
            examined += 1;
        }
    }
    let (width, height, full_range) = match picture {
        Some(p) => p,
        None => return Err(verify_failed("mismatch", "no picture was decoded")),
    };
    let pixels = width as u128 * height as u128;

    // Detection (§5): black pictures in presentation order, then segments.
    let black: Vec<bool> = times.order.iter().map(|&i| is_black_picture(count_a[i], &args.ratio, pixels)).collect();
    let runs = scan_runs(&black, &times.ticks, &args.min_dur, ti.timescale);
    let rerun = rescan_runs(&black, &times.ticks, &args.min_dur, ti.timescale);
    let segments: Vec<Segment> = runs.iter().map(|&(s, e)| Segment {
        start: s,
        end: e,
        start_tick: times.ticks[s],
        end_tick: times.ticks[e],
        min_black: times.order[s..e].iter().map(|&i| count_a[i]).min().unwrap_or(0),
    }).collect();

    let mut report = Report {
        path: args.input.clone(),
        track_index,
        backend_id,
        width,
        height,
        full_range,
        timescale: ti.timescale,
        frames: n,
        first_tick: times.ticks[0],
        last_tick: times.ticks[n],
        pixel: args.pixel,
        ratio: args.ratio,
        min_dur: args.min_dur,
        luma_threshold: luma_threshold(&args.pixel, full_range),
        min_black_pixels: min_black_pixels(&args.ratio, pixels),
        segments,
        checks: Vec::new(),
    };

    // Verification (§7).
    let total_a: u64 = count_a.iter().sum();
    let total_b: u64 = count_b.iter().sum();
    let consistent = segments_consistent(&runs, &black, report.black_frames());
    report.checks = vec![
        Check { name: "frame_count", expected: n.to_string(), actual: examined.to_string(), ok: examined == n },
        Check {
            name: "black_recount",
            expected: total_a.to_string(),
            actual: total_b.to_string(),
            ok: count_a == count_b && histograms_complete,
        },
        Check {
            name: "segments_rescan",
            expected: runs.len().to_string(),
            actual: rerun.len().to_string(),
            ok: runs == rerun,
        },
        Check {
            name: "segments_consistency",
            expected: "consistent".to_string(),
            actual: if consistent { "consistent" } else { "inconsistent" }.to_string(),
            ok: consistent,
        },
    ];
    if let Some(failed) = report.checks.iter().find(|c| !c.ok) {
        return Err(verify_failed("mismatch", &format!("{} check failed", failed.name)));
    }
    Ok(report)
}

fn run(args: &Args) -> R<String> {
    validate_values(args)?;
    let data = match std::fs::read(&args.input) {
        Ok(d) => d,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(io_err("file_not_found", "input file not found"));
            }
            return Err(io_err("io_error", "failed to read input"));
        }
    };
    let report = analyze(&data, args)?;
    Ok(match args.format.as_str() {
        "xml" => report.to_xml(),
        "csv" => report.to_csv(),
        _ => report.to_json(),
    })
}

fn real_main() -> i32 {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut rec = usage::Usage::start("black", FLAGS);

    let args = match parse_args(&raw_args) {
        Ok(a) => a,
        Err(()) => {
            eprintln!("{}", USAGE);
            rec.set_end("usage", None);
            return 2;
        }
    };
    rec.set_files(&[args.input.as_str()]);

    match run(&args) {
        Ok(report) => {
            println!("{}", report);
            // No set_end on success: the usage record is "completed" exactly when no end was set.
            0
        }
        Err(e) => {
            eprintln!("{}", err_json(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- a small H.264 writer for the fixtures ----------
    //
    // The pictures are built by hand so that every luma value is known:
    // IDR pictures whose macroblocks are all I_PCM (the samples are stored
    // raw), and P pictures whose macroblocks are all skipped (the picture
    // repeats the previous one). Nothing here comes from an encoder.

    struct Bits { bytes: Vec<u8>, cur: u8, n: u8 }

    impl Bits {
        fn new() -> Bits { Bits { bytes: Vec::new(), cur: 0, n: 0 } }
        fn bit(&mut self, b: u32) {
            self.cur = (self.cur << 1) | (b as u8 & 1);
            self.n += 1;
            if self.n == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.n = 0;
            }
        }
        fn u(&mut self, n: u32, v: u32) {
            for i in (0..n).rev() { self.bit((v >> i) & 1); }
        }
        fn ue(&mut self, v: u32) {
            let x = v + 1;
            let len = 32 - x.leading_zeros();
            self.u(len - 1, 0);
            self.u(len, x);
        }
        fn se(&mut self, v: i32) {
            self.ue(if v > 0 { (2 * v - 1) as u32 } else { (-2 * v) as u32 });
        }
        fn align_zero(&mut self) {
            while self.n != 0 { self.bit(0); }
        }
        fn raw(&mut self, b: &[u8]) {
            assert_eq!(self.n, 0);
            self.bytes.extend_from_slice(b);
        }
        /// Appends the RBSP trailing bits and returns the bytes.
        fn rbsp(mut self) -> Vec<u8> {
            self.bit(1);
            self.align_zero();
            self.bytes
        }
    }

    /// A NAL unit: the header byte, then the RBSP with emulation prevention.
    fn nal(ref_idc: u8, typ: u8, rbsp: Vec<u8>) -> Vec<u8> {
        let mut out = vec![(ref_idc << 5) | typ];
        let mut zeros = 0;
        for b in rbsp {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out
    }

    /// Main profile, frame_num of 4 bits, picture order count type 2, one
    /// reference frame. `crop` is (right, bottom) in units of 2 luma samples.
    fn sps(mbw: u32, mbh: u32, full_range: bool, crop: Option<(u32, u32)>) -> Vec<u8> {
        let mut b = Bits::new();
        b.u(8, 77);
        b.u(8, 0x40);
        b.u(8, 21);
        b.ue(0); // seq_parameter_set_id
        b.ue(0); // log2_max_frame_num_minus4
        b.ue(2); // pic_order_cnt_type
        b.ue(1); // max_num_ref_frames
        b.u(1, 0); // gaps_in_frame_num_value_allowed_flag
        b.ue(mbw - 1);
        b.ue(mbh - 1);
        b.u(1, 1); // frame_mbs_only_flag
        b.u(1, 1); // direct_8x8_inference_flag
        match crop {
            Some((right, bottom)) => {
                b.u(1, 1);
                b.ue(0);
                b.ue(right);
                b.ue(0);
                b.ue(bottom);
            }
            None => b.u(1, 0),
        }
        b.u(1, 1); // vui_parameters_present_flag
        b.u(1, 0); // aspect_ratio_info_present_flag
        b.u(1, 0); // overscan_info_present_flag
        if full_range {
            b.u(1, 1); // video_signal_type_present_flag
            b.u(3, 5); // video_format
            b.u(1, 1); // video_full_range_flag
            b.u(1, 0); // colour_description_present_flag
        } else {
            b.u(1, 0);
        }
        b.u(1, 0); // chroma_loc_info_present_flag
        b.u(1, 0); // timing_info_present_flag
        b.u(1, 0); // nal_hrd_parameters_present_flag
        b.u(1, 0); // vcl_hrd_parameters_present_flag
        b.u(1, 0); // pic_struct_present_flag
        b.u(1, 1); // bitstream_restriction_flag
        b.u(1, 1); // motion_vectors_over_pic_boundaries_flag
        b.ue(0);
        b.ue(0);
        b.ue(16);
        b.ue(16);
        b.ue(0); // max_num_reorder_frames
        b.ue(2); // max_dec_frame_buffering
        nal(3, 7, b.rbsp())
    }

    /// CAVLC, one slice group, deblocking filter control present.
    fn pps() -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // pic_parameter_set_id
        b.ue(0); // seq_parameter_set_id
        b.u(1, 0); // entropy_coding_mode_flag
        b.u(1, 0); // bottom_field_pic_order_in_frame_present_flag
        b.ue(0); // num_slice_groups_minus1
        b.ue(0); // num_ref_idx_l0_default_active_minus1
        b.ue(0); // num_ref_idx_l1_default_active_minus1
        b.u(1, 0); // weighted_pred_flag
        b.u(2, 0); // weighted_bipred_idc
        b.se(0); // pic_init_qp_minus26
        b.se(0); // pic_init_qs_minus26
        b.se(0); // chroma_qp_index_offset
        b.u(1, 1); // deblocking_filter_control_present_flag
        b.u(1, 0); // constrained_intra_pred_flag
        b.u(1, 0); // redundant_pic_cnt_present_flag
        nal(3, 8, b.rbsp())
    }

    /// A sample holding one NAL unit behind a 4-byte length.
    fn sample(nal_unit: Vec<u8>) -> Vec<u8> {
        let mut s = (nal_unit.len() as u32).to_be_bytes().to_vec();
        s.extend_from_slice(&nal_unit);
        s
    }

    /// An IDR picture of I_PCM macroblocks. `luma` is the coded picture in
    /// row-major order, (16 * mbw) by (16 * mbh). Chroma is 128.
    fn idr(mbw: usize, mbh: usize, idr_pic_id: u32, luma: &[u8]) -> Vec<u8> {
        assert_eq!(luma.len(), 256 * mbw * mbh);
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(7); // slice_type: I
        b.ue(0); // pic_parameter_set_id
        b.u(4, 0); // frame_num
        b.ue(idr_pic_id);
        b.u(1, 0); // no_output_of_prior_pics_flag
        b.u(1, 0); // long_term_reference_flag
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        for mby in 0..mbh {
            for mbx in 0..mbw {
                b.ue(25); // mb_type: I_PCM
                b.align_zero();
                for y in 0..16 {
                    let row = (mby * 16 + y) * mbw * 16 + mbx * 16;
                    b.raw(&luma[row..row + 16]);
                }
                b.raw(&[128u8; 128]);
            }
        }
        sample(nal(3, 5, b.rbsp()))
    }

    /// A P picture in which every macroblock is skipped.
    fn p_skip(mbw: usize, mbh: usize, frame_num: u32) -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(5); // slice_type: P
        b.ue(0); // pic_parameter_set_id
        b.u(4, frame_num % 16);
        b.u(1, 0); // num_ref_idx_active_override_flag
        b.u(1, 0); // ref_pic_list_modification_flag_l0
        b.u(1, 0); // adaptive_ref_pic_marking_mode_flag
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        b.ue((mbw * mbh) as u32); // mb_skip_run
        sample(nal(2, 1, b.rbsp()))
    }

    // ---------- a small MP4 writer ----------

    fn bx(typ: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut v = ((content.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(typ);
        v.extend_from_slice(content);
        v
    }

    fn be32(v: u32) -> [u8; 4] { v.to_be_bytes() }

    struct Clip {
        timescale: u32,
        samples: Vec<Vec<u8>>,
        deltas: Vec<u32>,
        ctts: Option<Vec<i32>>,
        elst_media_time: Option<u32>,
        sps: Vec<u8>,
        pps: Vec<u8>,
        samples_per_chunk: u32,
        handler: [u8; 4],
        fourcc: [u8; 4],
        /// Added to every chunk offset, to point sample data outside the file.
        offset_shift: u32,
    }

    impl Clip {
        /// Pictures at 10 per second, timescale 10.
        fn new(sps: Vec<u8>, samples: Vec<Vec<u8>>) -> Clip {
            let n = samples.len();
            Clip {
                timescale: 10,
                samples,
                deltas: vec![1; n],
                ctts: None,
                elst_media_time: None,
                sps,
                pps: pps(),
                samples_per_chunk: 3,
                handler: *b"vide",
                fourcc: *b"avc1",
                offset_shift: 0,
            }
        }

        /// The duration fields are not read by black; they wrap like the 32-bit fields they are.
        fn duration(&self) -> u32 {
            self.deltas.iter().fold(0u32, |a, d| a.wrapping_add(*d))
        }

        fn mp4(&self) -> Vec<u8> {
            let ftyp = bx(b"ftyp", b"isom\x00\x00\x02\x00isomavc1");
            let mut mdat_content = Vec::new();
            let mut chunk_offsets: Vec<u32> = Vec::new();
            for (i, s) in self.samples.iter().enumerate() {
                if i as u32 % self.samples_per_chunk == 0 {
                    chunk_offsets.push((ftyp.len() + 8 + mdat_content.len()) as u32 + self.offset_shift);
                }
                mdat_content.extend_from_slice(s);
            }
            let mdat = bx(b"mdat", &mdat_content);

            let mut avcc = vec![1, self.sps[1], self.sps[2], self.sps[3], 0xFF, 0xE1];
            avcc.extend_from_slice(&(self.sps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(&self.sps);
            avcc.push(1);
            avcc.extend_from_slice(&(self.pps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(&self.pps);

            let mut entry = vec![0u8; 78]; // the fields of a visual sample entry
            entry[7] = 1; // data_reference_index
            entry.extend_from_slice(&bx(b"avcC", &avcc));
            let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
            stsd.extend_from_slice(&bx(&self.fourcc, &entry));

            let mut stts = vec![0, 0, 0, 0];
            stts.extend_from_slice(&be32(self.deltas.len() as u32));
            for d in &self.deltas {
                stts.extend_from_slice(&be32(1));
                stts.extend_from_slice(&be32(*d));
            }

            let mut stsc = vec![0, 0, 0, 0, 0, 0, 0, 1];
            stsc.extend_from_slice(&be32(1));
            stsc.extend_from_slice(&be32(self.samples_per_chunk));
            stsc.extend_from_slice(&be32(1));

            let mut stsz = vec![0, 0, 0, 0, 0, 0, 0, 0];
            stsz.extend_from_slice(&be32(self.samples.len() as u32));
            for s in &self.samples { stsz.extend_from_slice(&be32(s.len() as u32)); }

            let mut stco = vec![0, 0, 0, 0];
            stco.extend_from_slice(&be32(chunk_offsets.len() as u32));
            for o in &chunk_offsets { stco.extend_from_slice(&be32(*o)); }

            let mut stbl = bx(b"stsd", &stsd);
            stbl.extend_from_slice(&bx(b"stts", &stts));
            if let Some(offsets) = &self.ctts {
                let mut ctts = vec![1, 0, 0, 0];
                ctts.extend_from_slice(&be32(offsets.len() as u32));
                for o in offsets {
                    ctts.extend_from_slice(&be32(1));
                    ctts.extend_from_slice(&o.to_be_bytes());
                }
                stbl.extend_from_slice(&bx(b"ctts", &ctts));
            }
            stbl.extend_from_slice(&bx(b"stsc", &stsc));
            stbl.extend_from_slice(&bx(b"stsz", &stsz));
            stbl.extend_from_slice(&bx(b"stco", &stco));

            let mut mdhd = vec![0u8; 12];
            mdhd.extend_from_slice(&be32(self.timescale));
            mdhd.extend_from_slice(&be32(self.duration()));
            mdhd.extend_from_slice(&[0x55, 0xC4, 0, 0]);

            let mut hdlr = vec![0u8; 8];
            hdlr.extend_from_slice(&self.handler);
            hdlr.extend_from_slice(&[0u8; 13]);

            let mut mdia = bx(b"mdhd", &mdhd);
            mdia.extend_from_slice(&bx(b"hdlr", &hdlr));
            mdia.extend_from_slice(&bx(b"minf", &bx(b"stbl", &stbl)));

            let mut trak = Vec::new();
            if let Some(media_time) = self.elst_media_time {
                let mut elst = vec![0, 0, 0, 0, 0, 0, 0, 1];
                elst.extend_from_slice(&be32(self.duration()));
                elst.extend_from_slice(&be32(media_time));
                elst.extend_from_slice(&[0, 1, 0, 0]);
                trak.extend_from_slice(&bx(b"edts", &bx(b"elst", &elst)));
            }
            trak.extend_from_slice(&bx(b"mdia", &mdia));

            let mut out = ftyp;
            out.extend_from_slice(&mdat);
            out.extend_from_slice(&bx(b"moov", &bx(b"trak", &trak)));
            out
        }
    }

    // ---------- helpers ----------

    const BLACK: u8 = 16;
    const BRIGHT: u8 = 200;

    fn flat(v: u8) -> Vec<u8> { vec![v; 256] }

    /// A 16x16 picture whose first `dark` samples in row-major order hold
    /// `low` and the rest `high`.
    fn split(dark: usize, low: u8, high: u8) -> Vec<u8> {
        let mut v = vec![high; 256];
        for p in v.iter_mut().take(dark) { *p = low; }
        v
    }

    /// 16x16 pictures: each element of `runs` is a luma value and a number of
    /// pictures, coded as one IDR picture followed by skipped P pictures.
    fn clip_of_runs(runs: &[(u8, usize)]) -> Clip {
        let mut samples = Vec::new();
        for (r, &(v, count)) in runs.iter().enumerate() {
            samples.push(idr(1, 1, (r % 4) as u32, &flat(v)));
            for k in 1..count { samples.push(p_skip(1, 1, k as u32)); }
        }
        Clip::new(sps(1, 1, false, None), samples)
    }

    fn args_of(extra: &[&str]) -> Args {
        let mut v: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
        v.push("clip.mp4".to_string());
        match parse_args(&v) {
            Ok(a) => a,
            Err(()) => panic!("arguments rejected: {:?}", extra),
        }
    }

    fn report_of(clip: &Clip, extra: &[&str]) -> Report {
        match analyze(&clip.mp4(), &args_of(extra)) {
            Ok(r) => r,
            Err(e) => panic!("expected a report, got {} / {}: {}", e.category, e.code, e.message),
        }
    }

    fn error_of(data: &[u8], extra: &[&str]) -> (String, String) {
        match analyze(data, &args_of(extra)) {
            Ok(_) => panic!("expected an error, got a report"),
            Err(e) => (e.category, e.code),
        }
    }

    fn pair(category: &str, code: &str) -> (String, String) {
        (category.to_string(), code.to_string())
    }

    fn spans(r: &Report) -> Vec<(usize, usize)> {
        r.segments.iter().map(|s| (s.start, s.end)).collect()
    }

    fn dec(s: &str) -> Dec {
        match parse_dec(s) {
            Some(d) => d,
            None => panic!("number rejected: {}", s),
        }
    }

    fn usage_error(v: &[&str]) -> bool {
        let v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        parse_args(&v).is_err()
    }

    // ---------- arguments ----------

    #[test]
    fn numbers_follow_the_grammar_and_are_written_without_loss() {
        assert_eq!(dec("0.10").canonical(), "0.1");
        assert_eq!(dec("2").canonical(), "2.0");
        assert_eq!(dec("0.98").canonical(), "0.98");
        assert_eq!(dec("007.50").canonical(), "7.5");
        assert_eq!(dec("0.000").canonical(), "0.0");
        assert_eq!(dec("123456789012.000000000000000001").canonical(), "123456789012.000000000000000001");
        assert!(dec("-0.5").neg);
        for bad in ["", "-", ".", "1.", ".5", "1e3", "+1", "1,5", "1.5x", " 1", "1234567890123", "0.1234567890123456789"] {
            assert!(parse_dec(bad).is_none(), "accepted {:?}", bad);
        }
    }

    #[test]
    fn argument_syntax_errors_are_usage_errors() {
        let a = args_of(&[]);
        assert_eq!((a.format.as_str(), a.track), ("json", 1));
        assert_eq!((a.pixel.canonical(), a.ratio.canonical(), a.min_dur.canonical()),
                   ("0.1".to_string(), "0.98".to_string(), "2.0".to_string()));

        let a = args_of(&["--format=xml", "--track", "2", "--min-duration", "1", "--min-duration=0.5"]);
        assert_eq!((a.format.as_str(), a.track, a.min_dur.canonical()), ("xml", 2, "0.5".to_string()));

        // A negative number is a well-formed value: it is rejected later, as invalid_range.
        assert!(args_of(&["--min-duration", "-1"]).min_dur.neg);
        // A lone "-" is a positional argument.
        assert!(!usage_error(&["-"]));

        assert!(usage_error(&[]));
        assert!(usage_error(&["a.mp4", "b.mp4"]));
        assert!(usage_error(&["--unknown", "1", "a.mp4"]));
        assert!(usage_error(&["-x", "a.mp4"]));
        assert!(usage_error(&["a.mp4", "--format"]));
        assert!(usage_error(&["--format", "yaml", "a.mp4"]));
        assert!(usage_error(&["--track", "0", "a.mp4"]));
        assert!(usage_error(&["--track", "1x", "a.mp4"]));
        assert!(usage_error(&["--track", "99999999999999999999", "a.mp4"]));
        assert!(usage_error(&["--pixel-threshold", "abc", "a.mp4"]));
        assert!(usage_error(&["--picture-ratio", "1.", "a.mp4"]));
        assert!(usage_error(&["--min-duration", "", "a.mp4"]));
    }

    #[test]
    fn out_of_range_values_are_invalid_range() {
        for bad in [
            ["--pixel-threshold", "-0.1"],
            ["--pixel-threshold", "1.000000000000000001"],
            ["--picture-ratio", "-1"],
            ["--picture-ratio", "1.5"],
            ["--min-duration", "-2"],
        ] {
            match validate_values(&args_of(&bad)) {
                Err(e) => assert_eq!((e.category.as_str(), e.code.as_str()), ("invalid_argument", "invalid_range")),
                Ok(()) => panic!("accepted {:?}", bad),
            }
        }
        for good in [["--pixel-threshold", "1.000"], ["--picture-ratio", "1"], ["--picture-ratio", "0"], ["--min-duration", "0"]] {
            assert!(validate_values(&args_of(&good)).is_ok(), "rejected {:?}", good);
        }
    }

    // ---------- detection rules ----------

    #[test]
    fn luma_threshold_follows_the_range() {
        assert_eq!(luma_threshold(&dec("0.10"), false), 37);
        assert_eq!(luma_threshold(&dec("0.10"), true), 25);
        assert_eq!(luma_threshold(&dec("0"), false), 16);
        assert_eq!(luma_threshold(&dec("0"), true), 0);
        assert_eq!(luma_threshold(&dec("1"), false), 235);
        assert_eq!(luma_threshold(&dec("1"), true), 255);
        assert_eq!(luma_threshold(&dec("0.5"), false), 125); // 16 + floor(109.5)
    }

    #[test]
    fn a_picture_is_black_from_exactly_the_ratio() {
        let r = dec("0.98");
        assert_eq!(min_black_pixels(&r, 256), 251); // 250.88 rounded up
        assert!(is_black_picture(251, &r, 256));
        assert!(!is_black_picture(250, &r, 256));
        // An exact product is not rounded up.
        assert_eq!(min_black_pixels(&dec("0.5"), 256), 128);
        assert!(is_black_picture(128, &dec("0.5"), 256));
        assert!(!is_black_picture(127, &dec("0.5"), 256));
        // The ends of the range.
        assert_eq!(min_black_pixels(&dec("0"), 256), 0);
        assert!(is_black_picture(0, &dec("0"), 256));
        assert_eq!(min_black_pixels(&dec("1"), 256), 256);
        assert!(!is_black_picture(255, &dec("1"), 256));
    }

    #[test]
    fn the_two_counts_agree_and_ignore_what_lies_beyond_the_width() {
        // 4 wide, 2 high, stride 6: the last 2 columns are not part of the picture.
        let y = [10, 37, 38, 200, 0, 0,
                 37, 37, 255, 16, 0, 0];
        assert_eq!(count_direct(&y, 6, 4, 2, 37), 5);
        assert_eq!(count_histogram(&y, 6, 4, 2, 37), (5, 8));
        assert_eq!(count_direct(&y, 6, 4, 2, 255), 8);
        assert_eq!(count_histogram(&y, 6, 4, 2, 255), (8, 8));
    }

    #[test]
    fn the_two_counts_agree_with_a_sample_by_sample_count() {
        // Values from a fixed linear congruential sequence; widths around
        // the multiples of 4 the histogram walks in, and every kind of T.
        let mut state = 12345u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        };
        for &(w, h, stride) in &[(1usize, 1usize, 1usize), (3, 2, 3), (4, 3, 9), (5, 4, 5), (6, 1, 8), (7, 5, 7), (64, 9, 70), (67, 3, 67)] {
            let y: Vec<u8> = (0..stride * h).map(|_| next()).collect();
            for &t in &[0u32, 1, 16, 37, 127, 128, 254, 255] {
                let mut expected = 0u64;
                for row in 0..h {
                    for col in 0..w {
                        if (y[row * stride + col] as u32) <= t { expected += 1; }
                    }
                }
                assert_eq!(count_direct(&y, stride, w, h, t), expected, "direct {}x{} T={}", w, h, t);
                assert_eq!(count_histogram(&y, stride, w, h, t), (expected, (w * h) as u64), "histogram {}x{} T={}", w, h, t);
            }
        }
    }

    // ---------- worker threads ----------

    #[test]
    fn jobs_side_by_side_give_their_results_by_index() {
        for workers in [0usize, 1, 2, 3, 8, 100] {
            for n in [0usize, 1, 2, 37] {
                let results = run_side_by_side(n, workers, |i| i * i, |_| false);
                let expected: Vec<Option<usize>> = (0..n).map(|i| Some(i * i)).collect();
                assert_eq!(results, expected, "workers {} n {}", workers, n);
            }
        }
    }

    #[test]
    fn every_job_before_one_that_ends_the_work_still_runs() {
        for workers in [1usize, 2, 3, 8] {
            for _ in 0..50 {
                // Jobs 11 and 23 end the work. 11 comes first in order.
                let results = run_side_by_side(40, workers, |i| i, |&i| i == 11 || i == 23);
                for i in 0..=11 {
                    assert_eq!(results[i], Some(i), "workers {} job {}", workers, i);
                }
                for (i, r) in results.iter().enumerate() {
                    assert!(r.is_none() || *r == Some(i));
                }
            }
        }
    }

    #[test]
    fn a_run_is_reported_from_exactly_the_minimum_duration() {
        // 10 ticks per second; pictures 1 and 2 are black: 20 ticks, 2 seconds.
        let ticks = [0i64, 10, 20, 30, 40];
        let black = [false, true, true, false];
        for (d, expected) in [
            ("2.0", vec![(1usize, 3usize)]),
            ("2", vec![(1, 3)]),
            ("1.999999999999999999", vec![(1, 3)]),
            ("2.000000000000000001", vec![]),
            ("2.1", vec![]),
            ("0", vec![(1, 3)]),
            ("999999999999", vec![]),
        ] {
            assert_eq!(scan_runs(&black, &ticks, &dec(d), 10), expected, "first scan, d = {}", d);
            assert_eq!(rescan_runs(&black, &ticks, &dec(d), 10), expected, "second scan, d = {}", d);
        }
    }

    #[test]
    fn runs_are_split_by_other_pictures_and_may_reach_either_end() {
        // Ticks may be negative and unevenly spaced; the last run ends at t_N.
        let ticks = [-5i64, 0, 5, 10, 40, 45, 60];
        let black = [true, false, true, true, false, true];
        let all = vec![(0usize, 1usize), (2, 4), (5, 6)];
        assert_eq!(scan_runs(&black, &ticks, &dec("0"), 10), all);
        assert_eq!(rescan_runs(&black, &ticks, &dec("0"), 10), all);
        // 0.5 s, 3.5 s and 1.5 s long.
        let long = vec![(2usize, 4usize), (5, 6)];
        assert_eq!(scan_runs(&black, &ticks, &dec("1.5"), 10), long);
        assert_eq!(rescan_runs(&black, &ticks, &dec("1.5"), 10), long);
        // The largest timescale and the longest duration do not overflow.
        let d = dec("999999999999.999999999999999999");
        assert_eq!(scan_runs(&black, &ticks, &d, u32::MAX), vec![]);
        assert_eq!(rescan_runs(&black, &ticks, &d, u32::MAX), vec![]);
        // No picture at all is black.
        assert_eq!(scan_runs(&[false, false], &[0, 1, 2], &dec("0"), 10), vec![]);
        assert_eq!(rescan_runs(&[false, false], &[0, 1, 2], &dec("0"), 10), vec![]);
    }

    #[test]
    fn inconsistent_segments_are_recognized() {
        let black = [true, true, false, true];
        assert!(segments_consistent(&[(0, 2), (3, 4)], &black, 3));
        assert!(segments_consistent(&[(0, 2)], &black, 2)); // a short run was not reported
        assert!(!segments_consistent(&[(0, 2), (3, 4)], &black, 2)); // sum of lengths
        assert!(!segments_consistent(&[(0, 1)], &black, 1)); // bounded by a black picture
        assert!(!segments_consistent(&[(1, 3)], &black, 2)); // holds a non-black picture
        assert!(!segments_consistent(&[(3, 4), (0, 2)], &black, 3)); // order
        assert!(!segments_consistent(&[(3, 5)], &black, 2)); // beyond the track
        assert!(!segments_consistent(&[(2, 2)], &black, 0)); // empty
    }

    // ---------- container ----------

    #[test]
    fn idr_nal_units_are_found_by_walking_the_lengths() {
        let aud_then_idr = [0, 0, 0, 2, 0x09, 0xF0, 0, 0, 0, 2, 0x65, 0x88];
        assert!(contains_idr_nal(&aud_then_idr, 4));
        assert!(!contains_idr_nal(&[0, 0, 0, 2, 0x41, 0x9A], 4));
        assert!(contains_idr_nal(&[0, 2, 0x25, 0x88], 2)); // the type is the low 5 bits
        assert!(contains_idr_nal(&[2, 0x65, 0x88], 1));
        // The walk stops at a length of 0, at an overrun and at the end.
        assert!(!contains_idr_nal(&[0, 0, 0, 0, 0, 0, 0, 2, 0x65, 0x88], 4));
        assert!(!contains_idr_nal(&[0, 0, 0, 9, 0x65, 0x88], 4));
        assert!(!contains_idr_nal(&[0, 0, 0], 4));
        assert!(!contains_idr_nal(&[], 4));
    }

    fn track_of(stsc: &[(u32, u32, u32)], sizes: SampleSizes, chunk_offsets: &[u64]) -> TrackInfo {
        let mut ti = TrackInfo::bare("video", 10, 0, true);
        ti.stsc = stsc.iter().map(|&(f, s, d)| StscEntry { first_chunk: f, samples_per_chunk: s, sdi: d }).collect();
        ti.sizes = sizes;
        ti.chunk_offsets = chunk_offsets.to_vec();
        ti
    }

    fn locations(ti: &TrackInfo, file_len: u64) -> Vec<(u64, u32, u32)> {
        match locate_all(ti, file_len) {
            Ok(v) => v.iter().map(|l| (l.offset, l.size, l.sdi)).collect(),
            Err(e) => panic!("expected locations, got {} / {}", e.category, e.code),
        }
    }

    fn location_error(ti: &TrackInfo, file_len: u64) -> (String, String) {
        match locate_all(ti, file_len) {
            Ok(_) => panic!("expected an error"),
            Err(e) => (e.category, e.code),
        }
    }

    #[test]
    fn samples_are_located_by_walking_the_chunks() {
        // Chunks 1 and 2 hold 2 samples, chunk 3 onward holds 1 with description 2.
        let ti = track_of(&[(1, 2, 1), (3, 1, 2)], SampleSizes::Table(vec![10, 20, 30, 40, 50, 60]), &[100, 200, 300, 400]);
        assert_eq!(locations(&ti, 1000), vec![
            (100, 10, 1), (110, 20, 1), (200, 30, 1), (230, 40, 1), (300, 50, 2), (400, 60, 2),
        ]);
        // The entry that applies is the last one in table order whose first_chunk is not beyond the chunk.
        let ti = track_of(&[(2, 1, 1), (1, 2, 2)], SampleSizes::Uniform { size: 5, count: 4 }, &[0, 50]);
        assert_eq!(locations(&ti, 1000), vec![(0, 5, 2), (5, 5, 2), (50, 5, 2), (55, 5, 2)]);
        // Without an entry for the first chunks, they hold 1 sample each with description 1.
        let ti = track_of(&[(2, 2, 3)], SampleSizes::Uniform { size: 5, count: 3 }, &[0, 50]);
        assert_eq!(locations(&ti, 1000), vec![(0, 5, 1), (50, 5, 3), (55, 5, 3)]);
    }

    #[test]
    fn samples_outside_the_chunks_or_the_file_are_truncated() {
        let ti = track_of(&[(1, 2, 1)], SampleSizes::Uniform { size: 5, count: 5 }, &[0, 50]);
        assert_eq!(location_error(&ti, 1000), pair("corrupt_file", "truncated"));
        let ti = track_of(&[(1, 2, 1)], SampleSizes::Uniform { size: 5, count: 4 }, &[0, 995]);
        assert_eq!(location_error(&ti, 1000), pair("corrupt_file", "truncated"));
        let ti = track_of(&[(1, 1, 1)], SampleSizes::Uniform { size: 5, count: 1 }, &[u64::MAX - 2]);
        assert_eq!(location_error(&ti, 1000), pair("corrupt_file", "truncated"));
        // A table that declares far more samples than the file holds fails
        // at the first sample beyond the file, without walking the rest.
        let ti = track_of(&[(1, u32::MAX, 1)], SampleSizes::Uniform { size: 1, count: u32::MAX }, &[0]);
        assert_eq!(location_error(&ti, 1000), pair("corrupt_file", "truncated"));
    }

    // ---------- whole files ----------

    #[test]
    fn a_black_run_between_other_pictures_is_reported() {
        let clip = clip_of_runs(&[(BRIGHT, 5), (BLACK, 25), (BRIGHT, 5)]);
        let r = report_of(&clip, &[]);
        assert_eq!((r.frames, r.width, r.height, r.range(), r.timescale), (35, 16, 16, "limited", 10));
        assert_eq!((r.luma_threshold, r.min_black_pixels), (37, 251));
        assert_eq!(spans(&r), vec![(5, 30)]);
        let v = r.segment_values(&r.segments[0]);
        assert_eq!(v, ["5", "30", "25", "5", "30", "0.500000", "3.000000", "2.500000", "1.000000"].map(String::from));
        assert_eq!((r.black_frames(), r.secs(r.black_ticks()), r.black_ratio()),
                   (25, "2.500000".to_string(), "0.714286".to_string()));
        assert!(r.checks.iter().all(|c| c.ok));
        let names: Vec<&str> = r.checks.iter().map(|c| c.name).collect();
        assert_eq!(names, ["frame_count", "black_recount", "segments_rescan", "segments_consistency"]);
        // 25 black pictures of 256 samples each.
        assert_eq!((r.checks[1].expected.as_str(), r.checks[1].actual.as_str()), ("6400", "6400"));
    }

    #[test]
    fn a_run_shorter_than_the_minimum_duration_is_not_reported() {
        let clip = clip_of_runs(&[(BRIGHT, 2), (BLACK, 19), (BRIGHT, 2)]);
        assert_eq!(spans(&report_of(&clip, &[])), vec![]);
        assert_eq!(spans(&report_of(&clip, &["--min-duration", "1.9"])), vec![(2, 21)]);
        let clip = clip_of_runs(&[(BRIGHT, 2), (BLACK, 20), (BRIGHT, 2)]);
        assert_eq!(spans(&report_of(&clip, &[])), vec![(2, 22)]);
    }

    #[test]
    fn a_run_that_reaches_the_last_picture_ends_at_the_end_of_the_track() {
        let clip = clip_of_runs(&[(BRIGHT, 3), (BLACK, 20)]);
        let r = report_of(&clip, &[]);
        assert_eq!(spans(&r), vec![(3, 23)]);
        assert_eq!((r.segments[0].start_tick, r.segments[0].end_tick), (3, 23));
        // A single black picture at the very end is one picture long.
        let clip = clip_of_runs(&[(BRIGHT, 3), (BLACK, 1)]);
        let r = report_of(&clip, &["--min-duration", "0.1"]);
        assert_eq!(spans(&r), vec![(3, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[7], "0.100000");
        assert_eq!(spans(&report_of(&clip, &["--min-duration", "0.11"])), vec![]);
    }

    #[test]
    fn several_runs_and_no_run() {
        let clip = clip_of_runs(&[(BLACK, 3), (BRIGHT, 2), (BLACK, 4), (BRIGHT, 1), (BLACK, 2)]);
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!(spans(&r), vec![(0, 3), (5, 9), (10, 12)]);
        assert_eq!(r.black_frames(), 9);
        assert_eq!(spans(&report_of(&clip, &["--min-duration", "0.3"])), vec![(0, 3), (5, 9)]);

        let clip = clip_of_runs(&[(BRIGHT, 4)]);
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!(spans(&r), vec![]);
        assert!(r.to_json().contains("  \"segments\": [],\n"));
        assert!(r.to_xml().contains("  <segments/>\n"));
        assert_eq!(r.black_ratio(), "0.000000");
    }

    #[test]
    fn the_thresholds_are_inclusive() {
        // 251 of 256 samples at the luma threshold: black. One sample fewer, or one level brighter: not.
        let pictures = [split(251, 37, 38), split(250, 37, 38), split(251, 38, 39), split(256, 37, 37)];
        let samples: Vec<Vec<u8>> = pictures.iter().enumerate().map(|(i, p)| idr(1, 1, (i % 4) as u32, p)).collect();
        let clip = Clip::new(sps(1, 1, false, None), samples);
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!(spans(&r), vec![(0, 1), (3, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "0.980469"); // 251 / 256
        // The same pictures under other thresholds.
        assert_eq!(spans(&report_of(&clip, &["--min-duration", "0", "--picture-ratio", "0.97"])), vec![(0, 2), (3, 4)]);
        let r = report_of(&clip, &["--min-duration", "0", "--pixel-threshold", "0.105"]);
        assert_eq!(r.luma_threshold, 38); // 16 + floor(22.995)
        assert_eq!(spans(&r), vec![(0, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "0.980469"); // the third picture: 251 at 38
    }

    #[test]
    fn full_range_video_uses_the_full_range_threshold() {
        let pictures = [flat(25), flat(26), flat(25)];
        let samples: Vec<Vec<u8>> = pictures.iter().enumerate().map(|(i, p)| idr(1, 1, (i % 4) as u32, p)).collect();
        let r = report_of(&Clip::new(sps(1, 1, true, None), samples.clone()), &["--min-duration", "0"]);
        assert_eq!((r.range(), r.luma_threshold), ("full", 25));
        assert_eq!(spans(&r), vec![(0, 1), (2, 3)]);
        // The same samples as limited range: 26 is within 37.
        let r = report_of(&Clip::new(sps(1, 1, false, None), samples), &["--min-duration", "0"]);
        assert_eq!((r.range(), r.luma_threshold), ("limited", 37));
        assert_eq!(spans(&r), vec![(0, 3)]);
    }

    #[test]
    fn pictures_are_examined_in_presentation_order() {
        // Decoding order: black, bright, black, bright. The composition
        // offsets present them as: black, black, bright, bright.
        let luma = [BLACK, BRIGHT, BLACK, BRIGHT];
        let samples: Vec<Vec<u8>> = luma.iter().enumerate().map(|(i, &v)| idr(1, 1, (i % 4) as u32, &flat(v))).collect();
        let mut clip = Clip::new(sps(1, 1, false, None), samples);
        clip.deltas = vec![1, 1, 1, 3];
        clip.ctts = Some(vec![1, 2, 0, 1]); // presentation times 1, 3, 2, 4
        clip.elst_media_time = Some(1);
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!(spans(&r), vec![(0, 2)]);
        assert_eq!((r.first_tick, r.last_tick), (0, 6)); // the last picture lasts 3 ticks
        assert_eq!(r.segment_values(&r.segments[0])[3..8], ["0", "2", "0.000000", "0.200000", "0.200000"].map(String::from));
        assert_eq!(r.black_ratio(), "0.333333");

        // Without the edit list the ticks keep their offset.
        clip.elst_media_time = None;
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!((r.first_tick, r.last_tick), (1, 7));
        assert_eq!(r.segment_values(&r.segments[0])[3..7], ["1", "3", "0.100000", "0.300000"].map(String::from));

        // Without composition offsets the same samples give two runs.
        clip.ctts = None;
        assert_eq!(spans(&report_of(&clip, &["--min-duration", "0"])), vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn only_the_display_region_is_examined() {
        // A 32x16 coded picture cropped to 20x10. The display region is
        // black; everything the cropping removes is bright.
        let mut luma = vec![BRIGHT; 32 * 16];
        for y in 0..10 {
            for x in 0..20 { luma[y * 32 + x] = BLACK; }
        }
        let clip = Clip::new(sps(2, 1, false, Some((6, 3))), vec![idr(2, 1, 0, &luma), p_skip(2, 1, 1)]);
        let r = report_of(&clip, &["--min-duration", "0"]);
        assert_eq!((r.width, r.height, r.min_black_pixels), (20, 10, 196));
        assert_eq!(spans(&r), vec![(0, 2)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "1.000000");
        assert_eq!(r.checks[1].expected, "400");
    }

    #[test]
    fn the_three_formats_carry_the_same_report() {
        let clip = clip_of_runs(&[(BLACK, 2)]);
        let r = report_of(&clip, &["--min-duration", "0.1"]);
        assert_eq!(r.to_json(), concat!(
            "{\n",
            "  \"input\": { \"path\": \"clip.mp4\", \"track_index\": 0, \"codec_name\": \"h264\", \"backend_id\": \"omva-cpu-h264\", \"width\": 16, \"height\": 16, \"range\": \"limited\", \"timescale\": 10, \"frames\": 2, \"duration\": 0.200000 },\n",
            "  \"parameters\": { \"pixel_threshold\": 0.1, \"luma_threshold\": 37, \"picture_ratio\": 0.98, \"min_black_pixels\": 251, \"min_duration\": 0.1 },\n",
            "  \"segments\": [\n",
            "    { \"start_frame\": 0, \"end_frame\": 2, \"frames\": 2, \"start_pts\": 0, \"end_pts\": 2, \"start\": 0.000000, \"end\": 0.200000, \"duration\": 0.200000, \"min_black_ratio\": 1.000000 }\n",
            "  ],\n",
            "  \"summary\": { \"segment_count\": 1, \"black_frames\": 2, \"total_black_duration\": 0.200000, \"black_ratio\": 1.000000 },\n",
            "  \"verified\": true,\n",
            "  \"checks\": [\n",
            "    { \"name\": \"frame_count\", \"expected\": \"2\", \"actual\": \"2\", \"ok\": true },\n",
            "    { \"name\": \"black_recount\", \"expected\": \"512\", \"actual\": \"512\", \"ok\": true },\n",
            "    { \"name\": \"segments_rescan\", \"expected\": \"1\", \"actual\": \"1\", \"ok\": true },\n",
            "    { \"name\": \"segments_consistency\", \"expected\": \"consistent\", \"actual\": \"consistent\", \"ok\": true }\n",
            "  ]\n",
            "}",
        ));
        assert_eq!(r.to_xml(), concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<black verified=\"true\">\n",
            "  <input path=\"clip.mp4\" track_index=\"0\" codec_name=\"h264\" backend_id=\"omva-cpu-h264\" width=\"16\" height=\"16\" range=\"limited\" timescale=\"10\" frames=\"2\" duration=\"0.200000\"/>\n",
            "  <parameters pixel_threshold=\"0.1\" luma_threshold=\"37\" picture_ratio=\"0.98\" min_black_pixels=\"251\" min_duration=\"0.1\"/>\n",
            "  <segments>\n",
            "    <segment start_frame=\"0\" end_frame=\"2\" frames=\"2\" start_pts=\"0\" end_pts=\"2\" start=\"0.000000\" end=\"0.200000\" duration=\"0.200000\" min_black_ratio=\"1.000000\"/>\n",
            "  </segments>\n",
            "  <summary segment_count=\"1\" black_frames=\"2\" total_black_duration=\"0.200000\" black_ratio=\"1.000000\"/>\n",
            "  <checks>\n",
            "    <check name=\"frame_count\" expected=\"2\" actual=\"2\" ok=\"true\"/>\n",
            "    <check name=\"black_recount\" expected=\"512\" actual=\"512\" ok=\"true\"/>\n",
            "    <check name=\"segments_rescan\" expected=\"1\" actual=\"1\" ok=\"true\"/>\n",
            "    <check name=\"segments_consistency\" expected=\"consistent\" actual=\"consistent\" ok=\"true\"/>\n",
            "  </checks>\n",
            "</black>",
        ));
        assert_eq!(r.to_csv(), concat!(
            "input,clip.mp4,0,h264,omva-cpu-h264,16,16,limited,10,2,0.200000\n",
            "parameters,0.1,37,0.98,251,0.1\n",
            "segment,0,2,2,0,2,0.000000,0.200000,0.200000,1.000000\n",
            "summary,1,2,0.200000,1.000000\n",
            "check,frame_count,2,2,true\n",
            "check,black_recount,512,512,true\n",
            "check,segments_rescan,1,1,true\n",
            "check,segments_consistency,consistent,consistent,true\n",
            "verified,true",
        ));
    }

    #[test]
    fn the_report_is_the_same_on_every_run() {
        let data = clip_of_runs(&[(BRIGHT, 2), (BLACK, 3), (BRIGHT, 1)]).mp4();
        let args = args_of(&["--min-duration", "0"]);
        let first = analyze(&data, &args).ok().map(|r| r.to_json());
        let second = analyze(&data, &args).ok().map(|r| r.to_json());
        assert!(first.is_some());
        assert_eq!(first, second);
    }

    #[test]
    fn the_report_does_not_depend_on_the_number_of_worker_threads() {
        // Seven requests, then one request of seven pictures.
        let several = clip_of_runs(&[(BRIGHT, 2), (BLACK, 3), (BRIGHT, 1), (BLACK, 1), (BLACK, 4), (BRIGHT, 2), (BLACK, 2)]);
        let mut single = vec![idr(1, 1, 0, &flat(BLACK))];
        for k in 1..7 { single.push(p_skip(1, 1, k)); }
        let single = Clip::new(sps(1, 1, false, None), single);
        for (clip, expected) in [(&several, vec![(2, 5), (6, 11), (13, 15)]), (&single, vec![(0, 7)])] {
            let data = clip.mp4();
            let args = args_of(&["--min-duration", "0"]);
            let serial = match analyze_with_workers(&data, &args, 1) {
                Ok(r) => r,
                Err(e) => panic!("expected a report, got {} / {}: {}", e.category, e.code, e.message),
            };
            assert_eq!(spans(&serial), expected);
            for workers in [0usize, 2, 3, 4, 8, 64] {
                let json = analyze_with_workers(&data, &args, workers).ok().map(|r| r.to_json());
                assert_eq!(json, Some(serial.to_json()), "workers {}", workers);
            }
        }
    }

    #[test]
    fn the_first_error_in_sample_order_is_returned_for_any_number_of_worker_threads() {
        fn error(data: &[u8], workers: usize) -> (String, String, String) {
            match analyze_with_workers(data, &args_of(&[]), workers) {
                Ok(_) => panic!("expected an error, got a report"),
                Err(e) => (e.category, e.code, e.message),
            }
        }
        // Eight samples. The third carries one macroblock where the
        // parameter set declares two. The sixth is a NAL unit of length 0,
        // which fails the request it belongs to (the one that starts at
        // the fifth sample). The two fail in different ways.
        let good = |id: u32| idr(2, 1, id, &vec![BLACK; 512]);
        let short = idr(1, 1, 2, &flat(BLACK));
        let empty = vec![0u8, 0, 0, 0];
        let samples = vec![good(0), good(1), short.clone(), good(3), good(0), empty.clone(), good(2), good(3)];
        let both = Clip::new(sps(2, 1, false, None), samples).mp4();
        let only_first = Clip::new(sps(2, 1, false, None), vec![good(0), good(1), short, good(3)]).mp4();
        let only_second = Clip::new(sps(2, 1, false, None), vec![good(0), good(1), empty, good(3)]).mp4();

        let first = error(&only_first, 1);
        let second = error(&only_second, 1);
        assert_ne!(first, second); // the two failures can be told apart
        for workers in [1usize, 2, 3, 4, 8, 64] {
            for _ in 0..20 {
                assert_eq!(error(&both, workers), first, "workers {}", workers);
            }
        }
    }

    // ---------- errors ----------

    #[test]
    fn container_errors_keep_their_codes() {
        let good = clip_of_runs(&[(BLACK, 2)]);
        assert_eq!(error_of(&bx(b"abcd", &[0u8; 16]), &[]), pair("unsupported_format", "unsupported_format"));
        assert_eq!(error_of(&bx(b"ftyp", b"isom\x00\x00\x02\x00"), &[]), pair("corrupt_file", "missing_required_box"));
        assert_eq!(error_of(&[0, 0, 0, 4, b'f', b't', b'y', b'p'], &[]), pair("corrupt_file", "invalid_header"));
        let data = good.mp4();
        assert_eq!(error_of(&data[..data.len() - 1], &[]), pair("corrupt_file", "truncated"));
        assert_eq!(error_of(&data, &["--track", "2"]), pair("invalid_argument", "track_out_of_range"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.handler = *b"soun";
        assert_eq!(error_of(&clip.mp4(), &[]), pair("unsupported_format", "no_video_track"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.fourcc = *b"hvc1";
        assert_eq!(error_of(&clip.mp4(), &[]), pair("unsupported_format", "unsupported_codec"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.timescale = 0;
        assert_eq!(error_of(&clip.mp4(), &[]), pair("corrupt_file", "invalid_header"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.offset_shift = 1_000_000;
        assert_eq!(error_of(&clip.mp4(), &[]), pair("corrupt_file", "truncated"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.samples.clear();
        clip.deltas.clear();
        assert_eq!(error_of(&clip.mp4(), &[]), pair("corrupt_file", "no_keyframe"));

        let mut clip = clip_of_runs(&[(BLACK, 2)]);
        clip.deltas = vec![1, u32::MAX];
        clip.ctts = Some(vec![i32::MAX, i32::MAX]);
        clip.elst_media_time = Some(0);
        assert!(analyze(&clip.mp4(), &args_of(&[])).is_ok()); // large values that still fit
    }

    #[test]
    fn decoder_errors_are_passed_on_unaltered() {
        // The track starts with a picture that is not IDR.
        let clip = Clip::new(sps(1, 1, false, None), vec![p_skip(1, 1, 1), idr(1, 1, 0, &flat(BLACK))]);
        assert_eq!(error_of(&clip.mp4(), &[]), pair("unsupported_format", "non_idr_start_not_supported"));
        // The second picture carries one macroblock where the parameter set declares two.
        let clip = Clip::new(sps(2, 1, false, None), vec![idr(2, 1, 0, &vec![BLACK; 512]), idr(1, 1, 1, &flat(BLACK))]);
        assert_eq!(error_of(&clip.mp4(), &[]), pair("corrupt_file", "invalid_bitstream"));
    }
}
