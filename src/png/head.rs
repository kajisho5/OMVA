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
    /// How the picture has to be turned to be upright, from 1 to 8, as in Exif.
    pub orientation: u16,
    /// How wide a pixel is for how high, if it is not square.
    pub pixel: Option<(u32, u32)>,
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
        let mut head = Head { width: 0, height: 0, is_animated: false, color: None, full_range: true, orientation: 1, pixel: None, left_out: Vec::new(), end: 0 };
        let (mut at, mut is_srgb, mut has_profile) = (SIGNATURE.len(), false, false);
        let (mut has_gamma, mut has_primaries) = (false, false);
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
            // PNG §5.5. Protect metadata used to report dimensions,
            // orientation and colour even when pixels are never inflated.
            if number(at - 4) != Some(super::crc(&data[at - length - 8..at - 4]) as usize) {
                return Err(bad("chunk CRC mismatch"));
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
                // Those of sRGB say nothing new: 1 / 2.2, and the primaries of BT.709.
                (b"gAMA", _) => has_gamma = content != 45455u32.to_be_bytes(),
                (b"cHRM", _) => has_primaries = content != [31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000].map(u32::to_be_bytes).as_flattened(),
                (b"pHYs", &[a, b, c, d, e, f, g, h, _]) => {
                    head.pixel = crate::images::pixel(u32::from_be_bytes([a, b, c, d]), u32::from_be_bytes([e, f, g, h]));
                }
                (b"eXIf", _) => {
                    head.orientation = crate::jpeg::orientation(content).unwrap_or(1);
                    leave_out("Exif");
                }
                (b"tEXt" | b"zTXt" | b"iTXt", _) => leave_out("texts"),
                (b"IEND", _) => break,
                _ => {}
            }
        }
        // cICP counts before iCCP, and that before sRGB (§4.3).
        if head.color.is_none() && is_srgb && !has_profile {
            head.color = Some((1, 13));
        }
        // Both count only if none of the three is there.
        if head.color.is_none() && !has_profile {
            let stated = [(has_gamma, "gamma"), (has_primaries, "primaries")];
            head.left_out.extend(stated.into_iter().filter(|stated| stated.0).map(|stated| stated.1.to_string()));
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
        assert_eq!(head, Head { width: 3, height: 2, is_animated: false, color: None, full_range: true, orientation: 1, pixel: None, left_out: Vec::new(), end: plain.len() });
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
        let left_out = |d: &[u8]| Head::read(d).unwrap().left_out;
        let linear = with(&plain, b"gAMA", &100000u32.to_be_bytes());
        assert_eq!(left_out(&linear), ["gamma"]);
        assert!(left_out(&with(&linear, b"sRGB", &[0])).is_empty() && left_out(&with(&plain, b"gAMA", &45455u32.to_be_bytes())).is_empty());
        assert_eq!(left_out(&with(&plain, b"cHRM", &[1; 32])), ["primaries"]);
        // A pixel for each length across and two down.
        assert_eq!(Head::read(&with(&plain, b"pHYs", &[0, 0, 0, 100, 0, 0, 0, 200, 1])).unwrap().pixel, Some((2, 1)));
        assert_eq!(Head::read(&with(&plain, b"pHYs", &[0, 0, 0, 100, 0, 0, 0, 100, 1])).unwrap().pixel, None);
        let exif = with(&plain, b"eXIf", b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
        assert_eq!((Head::read(&exif).unwrap().orientation, left_out(&exif)), (6, vec!["Exif".to_string()]));
        let many = with(&with(&with(&plain, b"tEXt", b"a\0b"), b"iTXt", b"c"), b"iCCP", b"d");
        assert_eq!(Head::read(&many).unwrap().left_out, ["ICC profile", "texts"]);
    }

    #[test]
    fn do_not_report_a_damaged_header_as_verified() {
        let png = with(&encode_pixels(4, 2, 3, &[7; 24]), b"cICP", &[1,13,0,1]);
        for index in [19, 29, 41, 44, 45, png.len()-13, png.len()-1] {
            let mut damaged = png.clone();
            damaged[index] ^= 1;
            assert!(Head::read(&damaged).is_err(),"{index}");
        }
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
