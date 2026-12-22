//! Code shared by the `omva` binaries.
//!
//! - Parsing, error and escaping primitives that were duplicated identically
//!   (or near-identically, per the migration notes) across the probe/remux/
//!   cut/extract/join/decode/analyze binaries: BMFF box scanning, the
//!   structured-error type + its one-line JSON form, and the JSON/XML/CSV
//!   escapers.
//! - [`measure`]: the measurements of the Stage 3 components, callable from
//!   the exit verification of any component.
//! - [`h264`]: the video decoder backend, used by `measure::black` and by the
//!   `frame` component.
//! - [`movie`]: what an MP4 or MOV file contains, whether its samples are
//!   described in the sample tables or in movie fragments.
//! - [`mux`]: writing samples of such files into a new file, and checking the
//!   written file against them, used by `remux`, `cut`, `extract` and `join`.
//! - [`presentation`]: which samples of a decoded audio track an MP4 file
//!   presents, used by `decode` and `analyze`.
//! - [`sample_entry`]: what the sample entry of an audio track states, used by
//!   every component that reads MP4 or MOV files.
//!
//! `usage.rs` stays out of this crate on purpose.

use std::fmt::Write as _;

pub mod h264;
pub mod measure;
pub mod movie;
pub mod mux;
pub mod presentation;
pub mod sample_entry;
#[cfg(test)]
mod test_files;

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


use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

fn io_e(e: std::io::Error) -> PErr {
    PErr::new("io_error", "io_error", format!("io error: {}", e))
}

/// A loaded input: every top-level box's bytes verbatim, except `mdat`
/// boxes which are reduced to a size-rewritten header only (their payload
/// is never read into memory). Sample payload bytes are instead fetched
/// on demand via [`LoadedMedia::read_range`] from the kept-open file.
pub struct LoadedMedia {
    pub data: Vec<u8>,
    pub file_len: u64,
    file: RefCell<File>,
}

impl LoadedMedia {
    pub fn read_range(&self, offset: u64, len: usize) -> R<Vec<u8>> {
        let mut f = self.file.borrow_mut();
        f.seek(SeekFrom::Start(offset)).map_err(io_e)?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf).map_err(io_e)?;
        Ok(buf)
    }
}

pub fn load_media(path: &str) -> R<LoadedMedia> {
    let mut file = File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            PErr::new(
                "io_error",
                "file_not_found",
                format!("file not found: {}", path),
            )
        } else {
            PErr::new("io_error", "io_error", format!("io error: {}", e))
        }
    })?;
    let file_len = file
        .metadata()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                PErr::new(
                    "io_error",
                    "file_not_found",
                    format!("file not found: {}", path),
                )
            } else {
                PErr::new("io_error", "io_error", format!("io error: {}", e))
            }
        })?
        .len();

    if !probe_looks_like_mp4(&mut file, file_len)? {
        return Ok(LoadedMedia {
            data: Vec::new(),
            file_len,
            file: RefCell::new(file),
        });
    }

    let mut data: Vec<u8> = Vec::new();
    let mut pos: u64 = 0;
    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos)).map_err(io_e)?;
        let mut hdr8 = [0u8; 8];
        file.read_exact(&mut hdr8).map_err(io_e)?;
        let size32 = u32::from_be_bytes([hdr8[0], hdr8[1], hdr8[2], hdr8[3]]);
        let typ = [hdr8[4], hdr8[5], hdr8[6], hdr8[7]];

        let (hdr, bs): (u64, u64) = if size32 == 1 {
            if pos + 16 > file_len {
                return Err(corrupt("truncated", "box64 header truncated"));
            }
            let mut ext = [0u8; 8];
            file.read_exact(&mut ext).map_err(io_e)?;
            let largesize = u64::from_be_bytes(ext);
            (16, largesize)
        } else if size32 == 0 {
            (8, file_len - pos)
        } else {
            (8, size32 as u64)
        };

        if bs < hdr {
            return Err(corrupt("invalid_header", "invalid box size"));
        }
        let box_end = pos + bs;
        if box_end > file_len {
            return Err(corrupt("truncated", "box runs past end of range"));
        }

        if &typ == b"mdat" {
            if size32 == 1 {
                data.extend_from_slice(&1u32.to_be_bytes());
                data.extend_from_slice(&typ);
                data.extend_from_slice(&16u64.to_be_bytes());
            } else {
                data.extend_from_slice(&8u32.to_be_bytes());
                data.extend_from_slice(&typ);
            }
        } else {
            file.seek(SeekFrom::Start(pos)).map_err(io_e)?;
            let mut buf = vec![0u8; bs as usize];
            file.read_exact(&mut buf).map_err(io_e)?;
            data.extend_from_slice(&buf);
        }

        pos = box_end;
    }

    Ok(LoadedMedia {
        data,
        file_len,
        file: RefCell::new(file),
    })
}

fn probe_looks_like_mp4(file: &mut File, file_len: u64) -> R<bool> {
    const KNOWN: [&[u8; 4]; 9] = [
        b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid", b"meta",
    ];

    let mut pos: u64 = 0;
    let mut count: u32 = 0;
    while pos + 8 <= file_len && count < 8 {
        file.seek(SeekFrom::Start(pos)).map_err(io_e)?;
        let mut hdr8 = [0u8; 8];
        file.read_exact(&mut hdr8).map_err(io_e)?;
        let size32 = u32::from_be_bytes([hdr8[0], hdr8[1], hdr8[2], hdr8[3]]);
        let typ = [hdr8[4], hdr8[5], hdr8[6], hdr8[7]];

        if KNOWN.iter().any(|k| k.as_slice() == typ) {
            return Ok(true);
        }

        let (hdr, bs): (u64, u64) = if size32 == 1 {
            if pos + 16 > file_len {
                return Ok(false);
            }
            let mut ext = [0u8; 8];
            file.seek(SeekFrom::Start(pos + 8)).map_err(io_e)?;
            file.read_exact(&mut ext).map_err(io_e)?;
            let largesize = u64::from_be_bytes(ext);
            (16, largesize)
        } else if size32 == 0 {
            break;
        } else {
            (8, size32 as u64)
        };

        if bs < hdr {
            return Ok(false);
        }

        pos += bs;
        count += 1;
    }

    Ok(false)
}
