//! Code shared by the `omva` binaries.
//!
//! - Parsing, error and escaping primitives that were duplicated identically
//!   (or near-identically, per the migration notes) across the probe/remux/
//!   cut/extract/join/decode/analyze binaries: BMFF box scanning, the
//!   structured-error type + its one-line JSON form, and the JSON/XML/CSV
//!   escapers.
//! - [`aac`] and [`mp3`]: the audio decoders, used by [`sound`].
//! - [`digest`]: a digest of the bytes that were written or read back.
//! - [`edit_list`]: the edit list of a track, as the file has it.
//! - [`h264`]: the video decoder backend, used by `measure::black` and by the
//!   `frame` component.
//! - [`input`]: opening an input and reading parts of it.
//! - [`math`]: mathematical functions with the same result on every system.
//! - [`measure`]: the measurements of the Stage 3 components, callable from
//!   the exit verification of any component.
//! - [`movie`]: what an MP4 or MOV file contains, whether its samples are
//!   described in the sample tables or in movie fragments.
//! - [`mpeg_audio`]: which frames an MP3 file contains, and what they state.
//! - [`mux`]: writing samples of such files into a new file, and checking the
//!   written file against them, used by `remux`, `cut`, `extract` and `join`.
//! - [`output`]: a new file that gets the name of the output when it is
//!   complete and checked.
//! - [`probe`]: what kind of file an input is and which streams it has. The
//!   component `probe` prints this, and `analyze` has it in its report.
//! - [`sample_entry`]: what the sample entry of a track states, used by every
//!   component that reads MP4 or MOV files.
//! - [`sound`]: the decoded sound of a file, with every sample at the time at
//!   which the file plays it, used by `decode` and `analyze`.
//! - [`wav`]: what the chunks of a WAV file state.
//!
//! `usage.rs` stays out of this crate on purpose.

use std::fmt::Write as _;

pub mod aac;
mod aac_tables;
mod bits;
pub mod digest;
pub mod edit_list;
pub mod h264;
pub mod input;
pub mod math;
pub mod measure;
pub mod mp3;
mod mp3_tables;
pub mod movie;
pub mod mpeg_audio;
pub mod mux;
pub mod output;
pub mod probe;
pub mod sample_entry;
pub mod sound;
#[cfg(test)]
mod test_files;
pub mod wav;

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

/// Main-group CSV escaper (quotes on `,`, `"`, `\n`, `\r`). Not the
/// `frame.rs` variant, which does not quote on `\r` — `frame.rs` is out
/// of scope for this migration.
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
fn unsupported(code: &str, message: &str) -> PErr {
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

/// BMFF box scan: size 0 (=> runs to `end`), 64-bit size (`size==1`),
/// and out-of-range errors match `src/main.rs`'s pre-migration
/// `parse_boxes` exactly (same error codes/messages/order of checks).
pub fn parse_boxes(d: &[u8], start: usize, end: usize) -> R<Vec<BoxRec>> {
    if end > d.len() || start > end {
        return Err(corrupt("truncated", "box range beyond eof"));
    }
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let size32 = ru32(d, pos)?;
        let typ = [d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]];
        let (hdr, bs): (usize, u64) = if size32 == 1 {
            if pos + 16 > end {
                return Err(corrupt("truncated", "box64 header truncated"));
            }
            (16, ru64(d, pos + 8)?)
        } else if size32 == 0 {
            (8, (end - pos) as u64)
        } else {
            (8, size32 as u64)
        };
        if bs < hdr as u64 {
            return Err(corrupt("invalid_header", "invalid box size"));
        }
        let box_end = pos as u64 + bs;
        if box_end > end as u64 {
            return Err(corrupt("truncated", "box runs past end of range"));
        }
        let cs = pos + hdr;
        let ce = box_end as usize;
        out.push((typ, cs, ce));
        pos = ce;
    }
    Ok(out)
}

/// Same scan as [`parse_boxes`] but keeping full per-box bookkeeping
/// (`hdr_start`/`body_start`/`end`) via [`BoxFull`].
pub fn parse_boxes_full(d: &[u8], start: usize, end: usize) -> R<Vec<BoxFull>> {
    if end > d.len() || start > end {
        return Err(corrupt("truncated", "box range beyond eof"));
    }
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let size32 = ru32(d, pos)?;
        let typ = [d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]];
        let (hdr, bs): (usize, u64) = if size32 == 1 {
            if pos + 16 > end {
                return Err(corrupt("truncated", "box64 header truncated"));
            }
            (16, ru64(d, pos + 8)?)
        } else if size32 == 0 {
            (8, (end - pos) as u64)
        } else {
            (8, size32 as u64)
        };
        if bs < hdr as u64 {
            return Err(corrupt("invalid_header", "invalid box size"));
        }
        let box_end = pos as u64 + bs;
        if box_end > end as u64 {
            return Err(corrupt("truncated", "box runs past end of range"));
        }
        let cs = pos + hdr;
        let ce = box_end as usize;
        out.push(BoxFull {
            typ,
            hdr_start: pos,
            body_start: cs,
            end: ce,
        });
        pos = ce;
    }
    Ok(out)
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
