//! What the marker segments of a JPEG picture state, and where it ends, without decoding it
//! (ITU-T T.81, Annex B).

use crate::{corrupt, PErr, R};

#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub width: usize,
    pub height: usize,
    /// It has the marker of ITU-T T.871, which says what the samples mean.
    pub is_jfif: bool,
    /// The components are R, G and B, not luma and two differences.
    pub is_rgb: bool,
    /// How the picture has to be turned to be upright, from 1 to 8 (Exif, CIPA DC-008, tag
    /// 0112). 1 if nothing is stated.
    pub orientation: u16,
    /// How wide a pixel is for how high, if it is not square.
    pub pixel: Option<(u32, u32)>,
    /// Behind it, the file has further pictures that belong to it (CIPA DC-007).
    pub has_others: bool,
    /// What the file states besides the samples.
    pub left_out: Vec<String>,
    /// Where the picture ends.
    pub end: usize,
}

fn bad(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("JPEG {message}"))
}

fn short() -> PErr {
    corrupt("truncated", "the JPEG picture ends before its marker EOI")
}

/// The orientation that the directory of a TIFF file states. `None` if there is none, or if
/// the file is damaged: a picture can be seen without it.
pub fn orientation(tiff: &[u8]) -> Option<u16> {
    let is_little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let number = |at: usize, size: usize| {
        let bytes = tiff.get(at..at.checked_add(size)?)?;
        let add = |all: u32, &byte: &u8| all << 8 | byte as u32;
        Some(if is_little { bytes.iter().rev().fold(0, add) } else { bytes.iter().fold(0, add) })
    };
    let directory = number(4, 4)? as usize;
    (0..number(directory, 2)? as usize).find_map(|i| {
        let entry = directory + 2 + 12 * i;
        // The type is SHORT, and there is one of them.
        let is_it = number(entry, 2)? == 0x112 && number(entry + 2, 2)? == 3 && number(entry + 4, 4)? == 1;
        is_it.then(|| number(entry + 8, 2)).flatten().filter(|value| (1..=8).contains(value)).map(|value| value as u16)
    })
}

impl Head {
    pub fn read(data: &[u8]) -> R<Head> {
        if !data.starts_with(&[0xFF, 0xD8]) {
            return Err(bad("missing SOI"));
        }
        let mut head = Head { width: 0, height: 0, is_jfif: false, is_rgb: false, orientation: 1, pixel: None, has_others: false, left_out: Vec::new(), end: 0 };
        let (mut names, mut adobe) = (Vec::new(), None);
        let mut at = 2;
        loop {
            match data.get(at) {
                None => return Err(short()),
                Some(0xFF) => {}
                Some(_) => return Err(bad(&format!("expected a marker at byte {at}"))),
            }
            // Any number of fill bytes may precede a marker.
            let marker = loop {
                at += 1;
                match data.get(at) {
                    None => return Err(short()),
                    Some(0xFF) => {}
                    Some(&marker) => break marker,
                }
            };
            at += 1;
            if marker == 0xD9 {
                break;
            }
            let length = data.get(at..at + 2).map(|d| u16::from_be_bytes([d[0], d[1]]) as usize).ok_or_else(short)?;
            if length < 2 {
                return Err(bad("short marker length"));
            }
            let part = data.get(at + 2..at + length).ok_or_else(short)?;
            at += length;
            let mut leave_out = |what: &str| {
                if !head.left_out.iter().any(|known| known == what) {
                    head.left_out.push(what.to_string());
                }
            };
            match marker {
                // Every kind of frame but not DHT, JPG and DAC.
                0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                    let &[_, a, b, c, d, count, ref components @ ..] = part else { return Err(bad("SOF length")) };
                    (head.height, head.width) = (u16::from_be_bytes([a, b]) as usize, u16::from_be_bytes([c, d]) as usize);
                    // T.81 B.2.2, table B.2. Do not infer a colour space
                    // from a partial component list or duplicate labels.
                    if count == 0 || components.len() != 3 * usize::from(count) {
                        return Err(bad("SOF component count"));
                    }
                    let mut used = [false; 256];
                    names.clear();
                    for component in components.chunks_exact(3) {
                        let id = usize::from(component[0]);
                        let factors = component[1];
                        if used[id] || !(1..=4).contains(&(factors >> 4)) || !(1..=4).contains(&(factors & 15))
                            || component[2] > 3
                        {
                            return Err(bad("SOF component identifier, sampling factors or table selector"));
                        }
                        used[id] = true;
                        names.push(component[0]);
                    }
                }
                0xDA => at = behind_scan(data, at).ok_or_else(short)?,
                0xE0 if part.starts_with(b"JFIF\0") => {
                    head.is_jfif = true;
                    // Pixels per length. The more of them there are, the smaller they are.
                    if let Some(&[a, b, c, d]) = part.get(8..12) {
                        head.pixel = crate::images::pixel(u16::from_be_bytes([a, b]) as u32, u16::from_be_bytes([c, d]) as u32);
                    }
                }
                0xE1 if part.starts_with(b"Exif\0") => {
                    head.orientation = orientation(part.get(6..).unwrap_or_default()).unwrap_or(1);
                    leave_out("Exif");
                }
                0xE1 if part.starts_with(b"http://ns.adobe.com/") => leave_out("XMP"),
                0xE2 if part.starts_with(b"ICC_PROFILE\0") => leave_out("ICC profile"),
                0xE2 if part.starts_with(b"MPF\0") => head.has_others = true,
                // ITU-T T.872, §6.5.3.
                0xEE if part.starts_with(b"Adobe") => adobe = part.get(11).copied(),
                0xFE => leave_out("comment"),
                _ => {}
            }
        }
        if head.width == 0 || head.height == 0 {
            return Err(bad("states no size"));
        }
        head.end = at;
        // Without a marker, programs that write R, G and B give them these names.
        head.is_rgb = names.len() == 3 && !head.is_jfif && adobe.map_or(names == *b"RGB", |transform| transform == 0);
        Ok(head)
    }
}

/// Where the next marker stands that is none of the restart markers within a scan.
fn behind_scan(data: &[u8], mut at: usize) -> Option<usize> {
    loop {
        at += data.get(at..)?.iter().position(|&byte| byte == 0xFF)?;
        match data.get(at + 1)? {
            0 | 0xD0..=0xD7 => at += 2,
            0xFF => at += 1,
            _ => return Some(at),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{encode, Image, Plane};
    use super::*;

    /// Without the marker of T.871.
    fn picture(components: usize) -> Vec<u8> {
        let plane = Plane { h: 1, v: 1, data: (0..17 * 9).map(|i| (i * 37) as u8).collect() };
        let whole = encode(&Image { width: 17, height: 9, planes: vec![plane; components] }, 90, false).unwrap();
        let head = Head::read(&whole).unwrap();
        assert!(head.is_jfif && head.end == whole.len() && head.left_out.is_empty());
        [&whole[..2], &whole[20..]].concat()
    }

    fn with(picture: &[u8], marker: u8, content: &[u8]) -> Vec<u8> {
        let length = (content.len() as u16 + 2).to_be_bytes();
        [&picture[..2], &[0xFF, 0xFF, marker], &length, content, &picture[2..]].concat()
    }

    fn exif(is_little: bool, value: u16) -> Vec<u8> {
        let short = |v: u16| if is_little { v.to_le_bytes() } else { v.to_be_bytes() };
        let long = |v: u32| if is_little { v.to_le_bytes() } else { v.to_be_bytes() };
        let start: &[u8] = if is_little { b"Exif\0\0II*\0" } else { b"Exif\0\0MM\0*" };
        let other = [&short(0x10F)[..], &short(2), &long(4), b"abc\0"].concat();
        let entry = [&short(0x112)[..], &short(3), &long(1), &short(value), &[0; 2]].concat();
        [start, &long(8), &short(2), &other, &entry, &long(0)].concat()
    }

    #[test]
    fn the_segments_say_how_the_picture_is_meant() {
        let plain = picture(3);
        let head = Head::read(&plain).unwrap();
        assert_eq!((head.width, head.height, head.orientation, head.is_rgb, head.end), (17, 9, 1, false, plain.len()));
        assert!(head.left_out.is_empty() && !head.has_others);
        for is_little in [true, false] {
            for (stated, expected) in [(1, 1), (6, 6), (8, 8), (0, 1), (9, 1)] {
                let head = Head::read(&with(&plain, 0xE1, &exif(is_little, stated))).unwrap();
                assert_eq!((head.orientation, head.left_out), (expected, vec!["Exif".to_string()]));
            }
        }
        let pixel = |densities: [u8; 4]| Head::read(&with(&plain, 0xE0, &[&b"JFIF\0\x01\x02\x01"[..], &densities, &[0; 2]].concat())).unwrap().pixel;
        assert_eq!([pixel([0, 72, 0, 72]), pixel([1, 0, 0, 128]), pixel([0, 0, 0, 1])], [None, Some((1, 2)), None]);
        // A directory that is not where it is stated.
        assert_eq!(Head::read(&with(&plain, 0xE1, b"Exif\0\0II*\0\xFF\xFF\xFF\xFF")).unwrap().orientation, 1);
        let rgb = |d: &[u8]| Head::read(d).unwrap().is_rgb;
        let adobe = |transform: u8| with(&plain, 0xEE, &[b"Adobe\0\x64\0\0\0\0", &[transform][..]].concat());
        assert!(rgb(&adobe(0)) && !rgb(&adobe(1)));
        assert!(!rgb(&with(&adobe(0), 0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0")));
        assert!(!rgb(&with(&picture(1), 0xEE, b"Adobe\0\x64\0\0\0\0\0")));
        let frame = plain.windows(2).position(|d| d == [0xFF, 0xC0]).unwrap();
        let mut named = plain.clone();
        for (i, name) in b"RGB".iter().enumerate() {
            named[frame + 10 + 3 * i] = *name;
        }
        assert!(rgb(&named));
        let all = with(&with(&with(&plain, 0xFE, b"words"), 0xE2, b"ICC_PROFILE\0\x01\x01"), 0xE2, b"MPF\0");
        let head = Head::read(&all).unwrap();
        assert!(head.has_others);
        assert_eq!(head.left_out, ["ICC profile", "comment"]);
    }

    #[test]
    fn frame_component_list_is_complete_and_unique() {
        let jpeg = picture(3);
        let at = jpeg.windows(2).position(|m| m == [255,192]).unwrap();
        for (index,value) in [(9,0),(9,2),(9,4),(13,jpeg[at+10]),(11,0x01),(11,0x15),(12,4)] {
            let mut bad = jpeg.clone();
            bad[at+index] = value;
            assert!(Head::read(&bad).is_err(),"{index} {value}");
        }
    }

    #[test]
    fn the_end_is_that_of_the_picture() {
        let plain = picture(1);
        let longer = [&plain[..], b"\0\0more\xFF\xD9"].concat();
        assert_eq!(Head::read(&longer).unwrap().end, plain.len());
        for end in 0..plain.len() {
            assert!(Head::read(&plain[..end]).is_err(), "{end}");
        }
        assert_eq!(Head::read(&plain[..plain.len() - 1]).unwrap_err().code, "truncated");
        assert_eq!(behind_scan(&[1, 0xFF, 0, 0xFF, 0xD3, 7, 0xFF, 0xFF, 0xC4], 0), Some(7));
    }
}
