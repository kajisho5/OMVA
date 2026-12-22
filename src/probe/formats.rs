//! Formats that probe can name but not read (probe specification, §3).
//! MPEG audio has no signature of its own, and many of these can contain runs
//! of its frames. They are therefore ruled out first.

use crate::input::Source;
use crate::mpeg_audio::behind_tags;
use crate::R;

/// The name of a format, its signature, and where that lies.
type Signature = (&'static str, usize, &'static [u8]);

const SIGNATURES: [Signature; 25] = [
    ("matroska", 0, b"\x1A\x45\xDF\xA3"),
    ("rifx", 0, b"RIFX"),
    ("wave64", 0, b"riff\x2E\x91\xCF\x11"),
    ("flv", 0, b"FLV\x01"),
    ("mpegps", 0, b"\x00\x00\x01\xBA"),
    ("mxf", 0, b"\x06\x0E\x2B\x34\x02\x05\x01\x01\x0D\x01\x02"),
    ("asf", 0, b"\x30\x26\xB2\x75\x8E\x66\xCF\x11"),
    ("ogg", 0, b"OggS"),
    ("flac", 0, b"fLaC"),
    ("ac3", 0, b"\x0B\x77"),
    ("dts", 0, b"\x7F\xFE\x80\x01"),
    ("caf", 0, b"caff"),
    ("au", 0, b".snd"),
    ("wavpack", 0, b"wvpk"),
    ("png", 0, b"\x89PNG\r\n\x1A\n"),
    ("jpeg", 0, b"\xFF\xD8\xFF"),
    ("gif", 0, b"GIF8"),
    ("tiff", 0, b"II\x2A\x00"),
    ("tiff", 0, b"MM\x00\x2A"),
    ("pdf", 0, b"%PDF"),
    ("zip", 0, b"PK\x03\x04"),
    ("gzip", 0, b"\x1F\x8B\x08"),
    ("tar", 257, b"ustar"),
    ("avi", 8, b"AVI "),
    ("webp", 8, b"WEBP"),
];

/// Whether transport stream packets of 188 bytes follow each other, alone,
/// with 4 bytes of time in front, or with 16 bytes of parity behind them.
fn is_mpegts(d: &[u8]) -> bool {
    [(0, 188), (4, 192), (0, 204)].iter().any(|&(first, size)| (0..5).all(|i| d.get(first + i * size) == Some(&0x47)))
}

/// Whether three frames of AAC with ADTS headers follow each other.
fn is_adts(d: &[u8]) -> bool {
    let mut at = 0;
    (0..3).all(|_| match d.get(at..at + 6) {
        Some(&[0xFF, b, _, d, e, f]) if b & 0xF6 == 0xF0 => {
            let length = (d as usize & 3) << 11 | (e as usize) << 3 | f as usize >> 5;
            at += length;
            length >= 7
        }
        _ => false,
    })
}

/// The name of the format of `source` if it is none that probe reads.
pub fn unsupported<S: Source + ?Sized>(source: &S) -> R<Option<&'static str>> {
    // FLAC and AAC files can start with the tags of MP3 files.
    let d = source.bytes(behind_tags(source)?, 3 * 8192)?;
    let riff = |name: &str| matches!(name, "avi" | "webp");
    let known = SIGNATURES.iter().find(|&&(name, at, signature)| {
        d.get(at..at + signature.len()) == Some(signature) && (!riff(name) || d.starts_with(b"RIFF"))
    });
    Ok(match known {
        Some(&(name, ..)) => Some(name),
        None if d.starts_with(b"FORM") && matches!(d.get(8..12), Some(b"AIFF" | b"AIFC")) => Some("aiff"),
        None if is_mpegts(&d) => Some("mpegts"),
        None if is_adts(&d) => Some("adts"),
        None => None,
    })
}
