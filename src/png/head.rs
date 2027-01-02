//! What the chunks of a PNG picture state, and where it ends, without decoding it
//! (W3C PNG, Third Edition, §4.3, §5 and §11).

use super::{bad, SIGNATURE};
use crate::{corrupt, R};

#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub width: usize,
    pub height: usize,
    pub is_animated: bool,
    /// The primaries and the transfer characteristics of Rec. ITU-T H.273, if they are stated.
    pub color: Option<(u8, u8)>,
    /// Black is 0 and white the largest value.
    pub full_range: bool,
    /// What the file states besides the samples.
    pub left_out: Vec<String>,
    /// Where the picture ends.
    pub end: usize,
}

impl Head {
    pub fn read(data: &[u8]) -> R<Head> {
        if !data.starts_with(SIGNATURE) {
            return Err(bad("invalid signature"));
        }
        let mut head = Head { width: 0, height: 0, is_animated: false, color: None, full_range: true, left_out: Vec::new(), end: 0 };
        let (mut at, mut is_srgb, mut has_profile) = (SIGNATURE.len(), false, false);
        loop {
            let short = || corrupt("truncated", "the PNG picture ends before its chunk IEND");
            let number = |at: usize| data.get(at..at + 4).map(|d| u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as usize);
            let length = number(at).ok_or_else(short)?;
            let kind = data.get(at + 4..at + 8).ok_or_else(short)?;
            let content = data.get(at + 8..).and_then(|rest| rest.get(..length)).ok_or_else(short)?;
            if at == SIGNATURE.len() && (kind != b"IHDR" || length != 13) {
                return Err(bad("missing or malformed IHDR"));
            }
            at += 12 + length;
            if at > data.len() {
                return Err(short());
            }
            let mut leave_out = |what: &str| {
                if !head.left_out.iter().any(|known| known == what) {
                    head.left_out.push(what.to_string());
                }
            };
            match (kind, content) {
                (b"IHDR", _) => (head.width, head.height) = (number(at - 4 - length).unwrap_or(0), number(at - length).unwrap_or(0)),
                (b"acTL", _) => head.is_animated = true,
                (b"cICP", &[primaries, transfer, 0, full @ (0 | 1)]) => {
                    head.color = Some((primaries, transfer));
                    head.full_range = full == 1;
                }
                // The matrix is always 0 (§11.3.2.6).
                (b"cICP", _) => return Err(bad("malformed cICP")),
                (b"sRGB", _) => is_srgb = true,
                (b"iCCP", _) => {
                    has_profile = true;
                    leave_out("ICC profile");
                }
                (b"eXIf", _) => leave_out("Exif"),
                (b"tEXt" | b"zTXt" | b"iTXt", _) => leave_out("texts"),
                (b"IEND", _) => break,
                _ => {}
            }
        }
        // cICP counts before iCCP, and that before sRGB (§4.3).
        if head.color.is_none() && is_srgb && !has_profile {
            head.color = Some((1, 13));
        }
        head.end = at;
        Ok(head)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{chunk, encode_pixels};
    use super::*;

    fn with(picture: &[u8], kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut out = picture[..33].to_vec();
        chunk(&mut out, kind, content);
        [&out[..], &picture[33..]].concat()
    }

    #[test]
    fn the_chunks_say_how_the_picture_is_meant() {
        let plain = encode_pixels(3, 2, 3, &[7; 18]);
        let head = Head::read(&plain).unwrap();
        assert_eq!(head, Head { width: 3, height: 2, is_animated: false, color: None, full_range: true, left_out: Vec::new(), end: plain.len() });
        let color = |d: &[u8]| Head::read(d).unwrap().color;
        let srgb = with(&plain, b"sRGB", &[0]);
        assert_eq!(color(&srgb), Some((1, 13)));
        for d in [with(&srgb, b"cICP", &[9, 16, 0, 1]), with(&with(&plain, b"cICP", &[9, 16, 0, 1]), b"sRGB", &[0])] {
            assert_eq!(color(&d), Some((9, 16)));
        }
        assert_eq!(color(&with(&srgb, b"iCCP", b"d")), None);
        assert!(Head::read(&with(&plain, b"cICP", &[1, 13, 0, 1])).unwrap().full_range);
        assert!(!Head::read(&with(&plain, b"cICP", &[1, 13, 0, 0])).unwrap().full_range);
        assert!(Head::read(&with(&plain, b"cICP", &[9, 16, 9, 1])).is_err());
        assert!(Head::read(&with(&plain, b"acTL", &[0; 8])).unwrap().is_animated);
        let many = with(&with(&with(&plain, b"tEXt", b"a\0b"), b"iTXt", b"c"), b"iCCP", b"d");
        assert_eq!(Head::read(&many).unwrap().left_out, ["ICC profile", "texts"]);
    }

    #[test]
    fn the_end_is_that_of_the_picture() {
        let plain = encode_pixels(3, 2, 4, &[7; 24]);
        assert_eq!(Head::read(&[&plain[..], b"more"].concat()).unwrap().end, plain.len());
        for end in 0..plain.len() {
            assert!(Head::read(&plain[..end]).is_err(), "{end}");
        }
        let mut huge = plain.clone();
        huge[33] = 0xFF;
        assert_eq!(Head::read(&huge).unwrap_err().code, "truncated");
    }
}
