//! Where the pictures of an animated PNG lie in the file, and how each of them is decoded
//! alone (W3C PNG, Third Edition, §4.9, §5.7 and §11.3.6).

use super::read::{chunk, palette, render, sequence, start, transparency, word, Canvas, Control};
use super::{bad, Frame, Image, SIGNATURE};
use crate::R;
use std::ops::Range;

/// A picture of an animation.
#[derive(Debug, PartialEq)]
pub struct Part {
    /// From its chunk fcTL up to the next one.
    pub place: Range<usize>,
    /// In seconds, as a fraction.
    pub delay: (u32, u32),
    /// Whether nothing of the pictures before it can be seen, neither now nor later.
    pub is_whole: bool,
}

pub struct Layout {
    /// What a decoder begins with: the signature and the chunks IHDR, PLTE and tRNS.
    pub header: Vec<u8>,
    pub parts: Vec<Part>,
    /// How often it is played. 0 is without end.
    pub plays: u32,
    /// The file has another picture for programs that show no animations.
    pub has_poster: bool,
}

/// Find the pictures of a file that [`super::Head`] has accepted, up to its end.
pub fn layout(data: &[u8]) -> R<Layout> {
    let mut rest = data.strip_prefix(SIGNATURE).ok_or_else(|| bad("invalid signature"))?;
    let mut layout = Layout { header: SIGNATURE.to_vec(), parts: Vec::new(), plays: 0, has_poster: false };
    let (mut count, mut next, mut is_behind, mut has_data) = (None, 0, false, false);
    let mut ahead = rest;
    let (image, _) = start(&mut ahead)?;
    loop {
        let at = data.len() - rest.len();
        let (kind, content) = chunk(&mut rest)?;
        let end = data.len() - rest.len();
        match kind {
            b"IHDR" | b"PLTE" | b"tRNS" if !is_behind => layout.header.extend_from_slice(&data[at..end]),
            b"acTL" => {
                if count.is_some() || is_behind || content.len() != 8 || word(content) == 0 {
                    return Err(bad("invalid acTL or animation order"));
                }
                count = Some(word(content) as usize);
                layout.plays = word(&content[4..]);
            }
            b"fcTL" => {
                if content.len() != 26 || !is_behind && !layout.parts.is_empty() {
                    return Err(bad("invalid or misplaced fcTL"));
                }
                sequence(content, &mut next)?;
                if !layout.parts.is_empty() && !std::mem::take(&mut has_data) {
                    return Err(bad("missing IDAT or fdAT data"));
                }
                let control = Control::parse(content, &image, !is_behind)?;
                let [above, below] = control.delay.map(u32::from);
                layout.parts.push(Part {
                    place: at..end,
                    delay: (above, if below == 0 { 100 } else { below }),
                    is_whole: layout.parts.is_empty() || control.replaces_all(&image),
                });
            }
            b"IDAT" => {
                layout.has_poster = layout.parts.is_empty();
                (is_behind, has_data) = (true, true);
            }
            b"fdAT" => {
                sequence(content, &mut next)?;
                has_data = true;
            }
            b"IEND" => break,
            _ => {}
        }
        if let Some(part) = layout.parts.last_mut() {
            part.place.end = end;
        }
    }
    if Some(layout.parts.len()) != count || !has_data {
        return Err(bad("acTL frame count mismatch"));
    }
    Ok(layout)
}

/// Decodes the pictures one after the other.
pub struct Decoder {
    header: Vec<u8>,
    image: Image,
    canvas: Canvas,
}

impl Decoder {
    /// `header` as [`Layout`] has it.
    pub fn new(header: &[u8]) -> R<Decoder> {
        let mut rest = header.strip_prefix(SIGNATURE).ok_or_else(|| bad("invalid signature"))?;
        let (mut image, _) = start(&mut rest)?;
        image.plays = Some(0);
        Ok(Decoder { header: header.to_vec(), image, canvas: Canvas::new() })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.image.width, self.image.height)
    }

    /// 8 or 16.
    pub fn depth(&self) -> u8 {
        self.image.depth
    }

    /// The whole picture that is shown with this part of the file.
    pub fn decode(&mut self, part: &[u8]) -> R<Frame> {
        let mut rest = &self.header[SIGNATURE.len()..];
        let (_, mut format) = start(&mut rest)?;
        while !rest.is_empty() {
            let (kind, content) = chunk(&mut rest)?;
            match kind {
                b"PLTE" => palette(&mut format, content, false)?,
                _ => transparency(&mut format, content, false)?,
            }
        }
        if format.color == 3 && format.palette.is_empty() {
            return Err(bad("missing PLTE"));
        }
        let (mut rest, mut control, mut compressed) = (part, None, Vec::new());
        while !rest.is_empty() {
            let (kind, content) = chunk(&mut rest)?;
            match kind {
                b"fcTL" if content.len() == 26 && control.is_none() => control = Some(Control::parse(content, &self.image, false)?),
                b"IDAT" => compressed.extend_from_slice(content),
                b"fdAT" => compressed.extend_from_slice(content.get(4..).ok_or_else(|| bad("fdAT without a sequence number"))?),
                _ => {}
            }
        }
        let control = control.ok_or_else(|| bad("a picture without fcTL"))?;
        render(&mut self.image, &mut self.canvas, Some(control), &format, &compressed)?;
        self.image.frames.pop().ok_or_else(|| bad("a picture without data"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation_writers::apng;

    fn animation(depth: u8, has_poster: bool) -> Image {
        let bytes = 13 * 9 * depth as usize / 2;
        let picture = |seed: usize| -> Vec<u8> {
            // Only a part differs, so that the parts are smaller than the picture.
            (0..bytes).map(|i| if i / 52 % 9 == seed { (i * 37 + seed * 91) as u8 } else { (i / 52 * 20) as u8 }).collect()
        };
        let delays = [[1, 10], [0, 7], [3, 0], [1001, 30000], [2, 1]];
        let frames = delays.into_iter().enumerate().map(|(number, delay)| Frame { pixels: picture(number), delay });
        Image { width: 13, height: 9, depth, plays: Some(3), poster: has_poster.then(|| picture(8)), frames: frames.collect() }
    }

    #[test]
    fn each_part_gives_the_picture_that_the_whole_file_gives() {
        for (depth, has_poster) in [(8, false), (8, true), (16, false), (16, true)] {
            let image = animation(depth, has_poster);
            let file = apng::encode(&image).unwrap();
            let layout = layout(&file).unwrap();
            assert_eq!((layout.plays, layout.has_poster, layout.parts.len()), (3, has_poster, 5));
            assert_eq!(layout.parts.iter().map(|part| part.delay).collect::<Vec<_>>(), [(1, 10), (0, 7), (3, 100), (1001, 30000), (2, 1)]);
            let mut decoder = Decoder::new(&layout.header).unwrap();
            for (part, frame) in layout.parts.iter().zip(&image.frames) {
                assert!(decoder.decode(&file[part.place.clone()]).unwrap() == *frame);
            }
            // From each part that needs nothing of those before it, the rest is the same.
            for first in (0..5).filter(|&first| layout.parts[first].is_whole) {
                let mut decoder = Decoder::new(&layout.header).unwrap();
                for (part, frame) in layout.parts.iter().zip(&image.frames).skip(first) {
                    assert!(decoder.decode(&file[part.place.clone()]).unwrap() == *frame, "{first}");
                }
            }
        }
    }

    #[test]
    fn a_file_that_ends_early_or_lacks_a_picture_is_refused() {
        let file = apng::encode(&animation(8, true)).unwrap();
        for end in 0..file.len() {
            assert!(layout(&file[..end]).is_err(), "{end}");
        }
        // acTL says that there are six pictures, and there are five.
        let at = file.windows(4).position(|d| d == b"acTL").unwrap();
        let mut more = file.clone();
        more[at + 7] += 1;
        let checksum = crate::png::crc(&more[at..at + 12]).to_be_bytes();
        more[at + 12..at + 16].copy_from_slice(&checksum);
        assert!(layout(&more).is_err());
    }
}
