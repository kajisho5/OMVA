//! Code shared by the `omva` binaries.
//!
//! - Parsing, error and escaping primitives that were duplicated identically
//!   (or near-identically, per the migration notes) across the probe/remux/
//!   cut/extract/join/decode/analyze binaries: BMFF box scanning, the
//!   structured-error type + its one-line JSON form, and the JSON/XML/CSV
//!   escapers.
//! - [`aac`] and [`mp3`]: the audio decoders, used by [`sound`].
//! - [`byte_stream`] and [`h265`]: pictures and sound that stand one after another without a
//!   container, used by [`transport`].
//! - [`decimal`]: decimal numbers of the command line, and times as reports
//!   state them, without rounding in between.
//! - [`digest`]: a digest of the bytes that were written or read back.
//! - [`edit_list`]: the edit list of a track, as the file has it.
//! - [`font`] and [`lettering`]: the outlines of a font file, and texts that become
//!   a part of pictures, used by `convert`.
//! - [`h264`]: the video decoder backend, used by `measure::black` and by the
//!   `frame` component.
//! - [`input`]: opening an input and reading parts of it.
//! - [`math`]: mathematical functions with the same result on every system.
//! - [`matroska`]: what a Matroska or WebM file contains, as a [`movie`].
//! - [`measure`]: the measurements of the Stage 3 components, callable from
//!   the exit verification of any component.
//! - [`movie`]: what an MP4 or MOV file contains, whether its samples are
//!   described in the sample tables or in movie fragments.
//! - [`mpeg_audio`]: which frames an MP3 file contains, and what they state.
//! - [`mux`]: writing samples of such files into a new file, and checking the
//!   written file against them, used by `remux`, `cut`, `extract` and `join`.
//! - [`output`]: a new file that gets the name of the output when it is
//!   complete and checked.
//! - [`picture`]: the pictures of a video track, and the samples that a decoder
//!   needs for one of them.
//! - [`process`]: the arguments of a component, its report, and the defects
//!   that it finds in itself.
//! - [`probe`]: what kind of file an input is and which streams it has. The
//!   component `probe` prints this, and `analyze` has it in its report.
//! - [`sample_entry`]: what the sample entry of a track states, used by every
//!   component that reads MP4 or MOV files.
//! - [`sound`]: the decoded sound of a file, with every sample at the time at
//!   which the file plays it, used by `decode` and `analyze`.
//! - [`transport`]: what an MPEG transport stream contains, as a [`movie`].
//! - [`wav`]: what the chunks of a WAV file state.
//!
//! `usage.rs` stays out of this crate on purpose.

use std::fmt::Write as _;

pub mod aac;
mod aac_tables;
pub mod ac3;
pub mod animation_writers;
pub mod av1;
mod bits;
mod cff;
pub mod byte_stream;
pub mod chapters;
pub mod chroma;
pub mod decimal;
pub mod digest;
pub mod edit_list;
pub mod elementary;
pub mod ffv1;
pub mod filters;
pub mod filters_sound;
pub mod flac;
pub mod flac_encoder;
pub mod flac_file;
pub mod font;
pub mod g7xx;
mod gapless;
pub mod h264;
pub mod hevc;
mod imdct;
pub mod h265;
pub mod head;
pub mod images;
pub mod input;
pub mod job;
pub mod jpeg;
pub mod jpeg2000;
pub mod lettering;
pub mod limiter;
pub mod math;
pub mod raw_video;
pub mod theora_dirac_h261;
pub mod theora_full;
pub mod adpcm;
pub mod adpcm_file;
pub mod picture_encode;
pub mod vp8_encoder;
pub mod matroska;
pub mod md5;
pub mod measure;
pub mod mp3;
mod mp3_tables;
pub mod movie;
pub mod mpeg_audio;
pub mod mpeg_audio_codec;
pub mod mpeg2;
pub mod mux;
pub mod output;
pub mod parallel;
pub mod picture;
pub mod plain_pictures;
pub mod png;
pub mod presented;
pub mod probe;
pub mod process;
mod raster;
pub mod sample_entry;
pub mod reshape;
pub mod rgb;
pub mod scale;
pub mod sections;
pub mod raw_sound;
pub mod sound;
pub mod sound_encode;
pub mod subtitles;
pub mod transport;
// The decoders behind one interface.
pub mod video;
pub mod vp8;
#[cfg(test)]
mod test_files;
pub mod vp9;
pub mod wav;
pub mod gif;
pub mod webp;

/// Structured, serializable error shared by all migrated binaries.
///
/// `details`, when present, is inserted **raw** (unescaped, unquoted) as a
/// JSON fragment by [`err_json`] — this matches the pre-migration
/// remux/cut/extract/join behavior where `details` already held a
/// pre-built JSON value.
#[derive(Debug, Clone)]
pub struct PErr {
    pub code: String,
    pub category: String,
    pub message: String,
    pub details: Option<String>,
}

impl PErr {
    pub fn new(
        category: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        PErr {
            category: category.into(),
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(
        category: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        PErr {
            category: category.into(),
            code: code.into(),
            message: message.into(),
            details: Some(details.into()),
        }
    }
}

pub type R<T> = Result<T, PErr>;

/// One-line JSON rendering of a [`PErr`]. Byte-identical to every
/// pre-migration `err_json` for the case actually exercised by each
/// binary (no-details for probe/decode/analyze groups; both branches for
/// remux/cut/extract/join).
pub fn err_json(e: &PErr) -> String {
    match &e.details {
        Some(det) => format!(
            "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\",\"details\":{}}}}}",
            json_escape(&e.code),
            json_escape(&e.category),
            json_escape(&e.message),
            det
        ),
        None => format!(
            "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
            json_escape(&e.code),
            json_escape(&e.category),
            json_escape(&e.message)
        ),
    }
}

/// Main-group JSON string escaper (byte-identical output to the
/// loudness-group variant too; this is the `write!`-based implementation).
pub fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

pub fn xml_escape(s: &str) -> String {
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

/// Main-group CSV escaper (quotes on `,`, `"`, `\n`, `\r`).
pub fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub type BoxRec = ([u8; 4], usize, usize);

#[derive(Debug, Clone, Copy)]
pub struct BoxFull {
    pub typ: [u8; 4],
    pub hdr_start: usize,
    pub body_start: usize,
    pub end: usize,
}

/// Internal error constructor mirroring every binary's local `corrupt()`
/// helper (category fixed to `"corrupt_file"`). Private: each binary keeps its
/// own `corrupt()`/`unsupported()`/`io_err()` helpers, unchanged, per the
/// task's move list.
fn corrupt(code: &str, message: &str) -> PErr {
    PErr::new("corrupt_file", code, message)
}

/// Like [`corrupt`], for the category `"unsupported_format"`.
pub fn unsupported(code: &str, message: &str) -> PErr {
    PErr::new("unsupported_format", code, message)
}

/// Like [`corrupt`], for the category `"io_error"`.
fn io_err(code: &str, message: &str) -> PErr {
    PErr::new("io_error", code, message)
}

/// Big-endian u32 reader. Only ever called where the caller has already
/// bounds-checked (`pos + 4 <= d.len()`), matching every pre-migration
/// call site — kept fallible (`R<u32>`) only so it composes with `?`.
fn ru32(d: &[u8], pos: usize) -> R<u32> {
    Ok(u32::from_be_bytes([
        d[pos],
        d[pos + 1],
        d[pos + 2],
        d[pos + 3],
    ]))
}

/// Big-endian u64 reader; see [`ru32`] for the bounds-checking contract.
fn ru64(d: &[u8], pos: usize) -> R<u64> {
    Ok(u64::from_be_bytes([
        d[pos],
        d[pos + 1],
        d[pos + 2],
        d[pos + 3],
        d[pos + 4],
        d[pos + 5],
        d[pos + 6],
        d[pos + 7],
    ]))
}

/// Why a box cannot be read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BadBox {
    /// Its header is not complete.
    CutShort,
    /// It is stated to be shorter than its header.
    TooShort,
    /// It is stated to end behind the end of what it lies in.
    TooLong,
}

/// The length of the header of a box, and of the whole box. `size` and `large`
/// are its two size fields, `large` if there is room for one. `left` is what
/// lies between the start of the box and the end of what it lies in.
///
/// A box that is returned has a header, and does not reach behind `left`.
/// Every scan relies on this: it advances with each box, and it ends.
pub fn box_lengths(size: u32, large: Option<u64>, left: u64) -> Result<(u64, u64), BadBox> {
    let (header, whole) = match size {
        0 => (8, left),
        1 => (16, large.ok_or(BadBox::CutShort)?),
        size => (8, size as u64),
    };
    if left < header {
        Err(BadBox::CutShort)
    } else if whole < header {
        Err(BadBox::TooShort)
    } else if whole > left {
        Err(BadBox::TooLong)
    } else {
        Ok((header, whole))
    }
}

/// The box that starts at `at`, inside of what ends at `end`. What follows it
/// is at least 8 bytes further.
pub fn read_box(d: &[u8], at: usize, end: usize) -> Result<BoxFull, BadBox> {
    let d = d.get(at..end).ok_or(BadBox::CutShort)?;
    let (size, rest) = d.split_first_chunk().ok_or(BadBox::CutShort)?;
    let (typ, rest) = rest.split_first_chunk().ok_or(BadBox::CutShort)?;
    let large = rest.first_chunk().map(|large| u64::from_be_bytes(*large));
    let (header, whole) = box_lengths(u32::from_be_bytes(*size), large, d.len() as u64)?;
    Ok(BoxFull { typ: *typ, hdr_start: at, body_start: at + header as usize, end: at + whole as usize })
}

/// The boxes between `start` and `end`. Less than 8 bytes behind the last one
/// are no box.
pub fn parse_boxes_full(d: &[u8], start: usize, end: usize) -> R<Vec<BoxFull>> {
    if end > d.len() || start > end {
        return Err(corrupt("truncated", "box range beyond eof"));
    }
    let (mut boxes, mut at) = (Vec::new(), start);
    while end - at >= 8 {
        let found = read_box(d, at, end).map_err(|bad| match bad {
            BadBox::CutShort => corrupt("truncated", "box64 header truncated"),
            BadBox::TooShort => corrupt("invalid_header", "invalid box size"),
            BadBox::TooLong => corrupt("truncated", "box runs past end of range"),
        })?;
        at = found.end;
        boxes.push(found);
    }
    Ok(boxes)
}

/// The type of each box, and where its content starts and ends.
pub fn parse_boxes(d: &[u8], start: usize, end: usize) -> R<Vec<BoxRec>> {
    let boxes = parse_boxes_full(d, start, end)?;
    Ok(boxes.iter().map(|b| (b.typ, b.body_start, b.end)).collect())
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All values of all three fields.
    #[kani::proof]
    fn a_box_never_ends_before_it_starts() {
        let (size, large, left): (u32, Option<u64>, u64) = kani::any();
        let (header, whole) = match (size, large) {
            (0, _) => (8, left),
            (1, Some(large)) => (16, large),
            (1, None) => return assert!(box_lengths(size, large, left) == Err(BadBox::CutShort)),
            _ => (8, size as u64),
        };
        let (found, is_inside) = (box_lengths(size, large, left), header <= whole && whole <= left);
        assert!(found.ok() == is_inside.then_some((header, whole)));
        assert!((found == Err(BadBox::CutShort)) == (left < header));
    }

    /// Data of less than 2⁴⁰ bytes, any bytes at any place in it, and any region.
    #[kani::proof]
    fn a_box_lies_inside_its_region() {
        let (length, at, end, head): (usize, usize, usize, [u8; 16]) = kani::any();
        kani::assume(length < 1 << 40);
        let mut d = vec![0; length];
        if let Some(place) = d.get_mut(at..) {
            let count = place.len().min(16);
            place[..count].copy_from_slice(&head[..count]);
        }
        if let Ok(b) = read_box(&d, at, end) {
            assert!(b.hdr_start == at && at + 8 <= b.body_start);
            assert!(b.body_start <= b.end && b.end <= end && end <= length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversize_box_is_corrupt_file_not_panic() {
        // declared size = 100 (0x64), type = "free", but the slice we hand in
        // is only 8 bytes long -> the box claims to extend past `end`.
        let data: Vec<u8> = vec![0x00, 0x00, 0x00, 0x64, b'f', b'r', b'e', b'e'];

        let result = parse_boxes(&data, 0, data.len());

        match result {
            Err(e) => assert_eq!(e.category, "corrupt_file"),
            Ok(_) => panic!("expected corrupt_file error for oversize box, got Ok"),
        }
    }

    /// Sizes near 2⁶⁴ must not lead back to an earlier position.
    #[test]
    fn a_box_never_ends_before_it_starts() {
        for back in [0u64, 1, 8, 16, 24, 32] {
            let size = 0u64.wrapping_sub(back).to_be_bytes();
            let data = [b"\0\0\0\x18free", &[0; 16][..], b"\0\0\0\x01free", &size, &[0; 16]].concat();
            let error = parse_boxes(&data, 0, data.len()).unwrap_err();
            let expected = if back == 0 { "invalid_header" } else { "truncated" };
            assert_eq!((error.category.as_str(), error.code.as_str()), ("corrupt_file", expected), "{back}");
        }
    }

    #[test]
    fn well_formed_small_box_parses_ok() {
        // size = 8, type = "free", no payload -> exactly fills the 8-byte slice.
        let data: Vec<u8> = vec![0x00, 0x00, 0x00, 0x08, b'f', b'r', b'e', b'e'];

        let result = parse_boxes(&data, 0, data.len());

        match result {
            Ok(boxes) => assert_eq!(boxes.len(), 1),
            Err(e) => panic!(
                "expected Ok for well-formed box, got category={} code={}",
                e.category, e.code
            ),
        }
    }
}
pub mod avi;
pub mod flv;
pub mod ogg;
pub mod mpeg_ps;
pub mod mxf;
pub mod pcm_files;
pub mod avi_file;
pub mod ogg_file;
pub mod flv_file;
pub mod mpeg_ps_file;
pub mod mxf_file;
pub mod pcm_files_file;
pub mod ts_writer;
pub mod writers;
pub mod image_formats;
pub mod image_formats_2;
