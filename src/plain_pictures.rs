//! Pictures without compression, and those of Hap, whose blocks stand for themselves: every
//! sample is a whole picture, and the sample entry says how its bytes are arranged.
//!
//! The arrangements come from Apple's Technical Note TN2162 (`2vuy`, `yuv2`, `v308`, `v408`,
//! `v216`, `v410`, `v210`), the QuickTime File Format (`raw `), the constants of Core Video
//! (`yuvs`, `b16g`, `b48r`, `b64a`), Microsoft's descriptions of BITMAPINFOHEADER and of the
//! YUV formats with 8 bits, and the header of YUV4MPEG2.

use crate::h264::ColorInfo;
use crate::hevc::{self, NativeFrame};
use crate::raw_video::{Format, HapFormat, HapFrame, Interlace, Y4mReader};
use crate::{corrupt, images, unsupported, R};

/// What the entry says about the size, the colours and the bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Coding {
    pub width: usize,
    pub height: usize,
    pub color: ColorInfo,
    layout: Layout,
    is_interlaced: bool,
    aspect: Option<(u16, u16)>,
    /// The code of the format, as it stands in files.
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Layout {
    Packed(Format),
    /// A plane for each kind of sample. So many samples of luma have one of each colour,
    /// across and down. Above 8 bits, the low byte of a sample is in front.
    Planar { across: usize, down: usize, planes: usize, depth: u32, red_first: bool },
    /// The places of Y, Cb, Cr and opacity in the bytes of a pixel.
    Bytes { size: usize, places: [usize; 3], opacity: Option<usize> },
    /// Two pixels with Y, Cb, Y and Cr, where the colours are numbers with a sign.
    SignedColors,
    /// 16 bits for each of Cb, Y, Cr and Y, of which so many count.
    Words(u32),
    /// Ten bits for each of Cr, Y and Cb above two of zero.
    Tens,
    /// R, G and B. Their places in the bytes of a pixel, and that of the opacity.
    Colors { size: usize, places: [usize; 3], opacity: Option<usize>, is_bottom_up: bool },
    /// The same in words of 16 bits, the high byte in front.
    WideColors { size: usize, places: [usize; 3], opacity: Option<usize> },
    /// Five bits for each of R, G and B in a word, which has its low byte in front or not.
    Fifteen { is_little: bool, is_bottom_up: bool },
    /// Gray with 16 bits, the high byte in front.
    WideGray,
    /// Eight bits of light for each pixel, as cameras deliver them.
    Gray,
    Hap(HapFormat),
}

const MOST: usize = 16384;

impl Coding {
    fn new(name: &[u8], layout: Layout, (width, height): (usize, usize), color: ColorInfo) -> R<Coding> {
        if width == 0 || height == 0 {
            return Err(corrupt("invalid_header", "pictures without compression, but with a side of 0"));
        }
        if width > MOST || height > MOST {
            return Err(unsupported("unsupported_format", &format!("pictures without compression with {width}x{height} pixels; each side may have {MOST}")));
        }
        let name = String::from_utf8_lossy(name).trim_end().to_string();
        Ok(Coding { width, height, color, layout, is_interlaced: false, aspect: None, name })
    }

    /// The pictures of a sample entry of QuickTime with the code `code`, if they are plain.
    /// `depth` is the field of the entry, and `bits` the content of its `sgbt`.
    pub fn of_entry(code: &[u8; 4], size: (usize, usize), depth: u16, bits: Option<u8>, color: ColorInfo) -> R<Option<Coding>> {
        let layout = match code {
            b"2vuy" | b"2Vuy" | b"UYVY" => Layout::Packed(Format::Uyvy),
            b"yuvs" | b"YUY2" => Layout::Packed(Format::Yuy2),
            b"yuv2" => Layout::SignedColors,
            b"v210" => Layout::Packed(Format::V210),
            b"v308" => Layout::Bytes { size: 3, places: [1, 2, 0], opacity: None },
            b"v408" => Layout::Bytes { size: 4, places: [1, 0, 2], opacity: Some(3) },
            b"v216" => match bits {
                Some(bits @ (10 | 12 | 14 | 16)) => Layout::Words(bits.into()),
                None => Layout::Words(16),
                Some(bits) => return Err(corrupt("invalid_header", &format!("v216 with {bits} significant bits"))),
            },
            b"v410" => Layout::Tens,
            b"r210" => Layout::Packed(Format::R210),
            b"R10k" => Layout::Packed(Format::R10k),
            b"b16g" => Layout::WideGray,
            b"b48r" => Layout::WideColors { size: 6, places: [0, 2, 4], opacity: None },
            b"b64a" => Layout::WideColors { size: 8, places: [2, 4, 6], opacity: Some(0) },
            b"24BG" => Layout::Colors { size: 3, places: [2, 1, 0], opacity: None, is_bottom_up: false },
            b"BGRA" => Layout::Colors { size: 4, places: [2, 1, 0], opacity: Some(3), is_bottom_up: false },
            b"RGBA" => Layout::Colors { size: 4, places: [0, 1, 2], opacity: Some(3), is_bottom_up: false },
            b"L555" => Layout::Fifteen { is_little: true, is_bottom_up: false },
            b"raw " => match depth {
                16 => Layout::Fifteen { is_little: false, is_bottom_up: false },
                24 => Layout::Colors { size: 3, places: [0, 1, 2], opacity: None, is_bottom_up: false },
                32 => Layout::Colors { size: 4, places: [1, 2, 3], opacity: Some(0), is_bottom_up: false },
                _ => return Err(unsupported("unsupported_bit_depth", &format!("pictures without compression with {depth} bits for each pixel, which need a table of colours"))),
            },
            _ => match HAP.iter().find(|format| &format.fourcc() == code) {
                Some(&format) => Layout::Hap(format),
                None => return Ok(None),
            },
        };
        Self::new(code, layout, size, color).map(Some)
    }

    /// The pictures of Windows, whose format a BITMAPINFOHEADER states.
    pub fn of_windows(header: &[u8], color: ColorInfo) -> R<Option<Coding>> {
        let Some(d) = header.get(..40) else {
            return Err(corrupt("truncated", "the description of the pictures ends inside a field"));
        };
        let long = |at: usize| u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
        let (code, height, depth) = ([d[16], d[17], d[18], d[19]], long(8) as i32, u16::from_le_bytes([d[14], d[15]]));
        let size = (long(4) as usize, height.unsigned_abs() as usize);
        // Only those of R, G and B begin with their last row, unless the height is negative.
        let is_bottom_up = height > 0;
        let layout = match (&code, depth) {
            ([0, 0, 0, 0], 16) => Layout::Fifteen { is_little: true, is_bottom_up },
            ([0, 0, 0, 0], 24) => Layout::Colors { size: 3, places: [2, 1, 0], opacity: None, is_bottom_up },
            ([0, 0, 0, 0], 32) => Layout::Colors { size: 4, places: [2, 1, 0], opacity: None, is_bottom_up },
            ([0, 0, 0, 0], _) => {
                return Err(unsupported("unsupported_bit_depth", &format!("pictures of Windows with {depth} bits for each pixel, which need a table of colours")));
            }
            _ => match Self::of_code(&code) {
                Some(layout) => layout,
                None => return Self::of_entry(&code, size, depth, None, color),
            },
        };
        let name: &[u8] = if code == [0; 4] { b"bgr" } else { &code };
        Self::new(name, layout, size, color).map(Some)
    }

    /// The names of Windows for planes.
    fn of_code(code: &[u8; 4]) -> Option<Layout> {
        let planar = |red_first| Layout::Planar { across: 2, down: 2, planes: 3, depth: 8, red_first };
        Some(match code {
            b"I420" | b"IYUV" => planar(false),
            b"YV12" => planar(true),
            b"NV12" => Layout::Packed(Format::Nv12),
            b"P010" => Layout::Packed(Format::P010),
            b"Y42B" => Layout::Planar { across: 2, down: 1, planes: 3, depth: 8, red_first: false },
            b"Y800" | b"GREY" => Layout::Gray,
            _ => return None,
        })
    }

    /// The pictures of Matroska with the code `UncompressedFourCC`.
    pub fn of_matroska(code: &[u8; 4], size: (usize, usize), color: ColorInfo) -> R<Option<Coding>> {
        match Self::of_code(code) {
            Some(layout) => Self::new(code, layout, size, color).map(Some),
            None => Self::of_entry(code, size, 0, None, color),
        }
    }

    /// The pictures behind a header of YUV4MPEG2, which ends with a line feed.
    pub fn of_y4m(header: &[u8]) -> R<Coding> {
        // The reader wants to see that something follows.
        let text = [header, b"F"].concat();
        let header = Y4mReader::read(&text)?.header().clone();
        let (name, depth) = match header.chroma.strip_prefix("mono") {
            Some(depth) => ("mono", depth),
            None => header.chroma.split_once('p').filter(|(_, depth)| depth.bytes().all(|byte| byte.is_ascii_digit())).unwrap_or((header.chroma, "")),
        };
        let depth = if depth.is_empty() { 8 } else { depth.parse().map_err(|_| corrupt("invalid_header", "YUV4MPEG2 with a strange number of bits"))? };
        let (across, down, planes) = match name {
            "mono" => (1, 1, 1),
            "444" => (1, 1, 3),
            "444alpha" => (1, 1, 4),
            "422" => (2, 1, 3),
            "411" => return Err(unsupported("unsupported_chroma_format", "YUV4MPEG2 with 1 sample of colour for 4x1 samples of luma")),
            _ => (2, 2, 3),
        };
        let layout = Layout::Planar { across, down, planes, depth, red_first: false };
        // X is for what the programs of mjpegtools do not know. ffmpeg states the range so.
        let full_range = header.extensions.contains(&"XCOLORRANGE=FULL");
        let chroma_location = match name {
            "420" | "420jpeg" => Some(1),
            "420mpeg2" => Some(0),
            "420paldv" => Some(2),
            _ => None,
        };
        let color = ColorInfo { full_range, chroma_location, ..ColorInfo::default() };
        let mut coding = Self::new(b"yuv4mpeg", layout, (header.width, header.height), color)?;
        coding.is_interlaced = matches!(header.interlace, Interlace::TopFirst | Interlace::BottomFirst | Interlace::Mixed);
        coding.aspect = u16::try_from(header.aspect.0).ok().zip(u16::try_from(header.aspect.1).ok()).filter(|shape| shape.0 > 0 && shape.1 > 0);
        Ok(coding)
    }

    /// Which kind of Hap the pictures have.
    pub fn hap(&self) -> Option<HapFormat> {
        match self.layout {
            Layout::Hap(format) => Some(format),
            _ => None,
        }
    }

    pub fn codec_name(&self) -> &'static str {
        match self.layout {
            Layout::Hap(_) => "hap",
            Layout::Packed(Format::V210) => "v210",
            Layout::Packed(Format::R210) => "r210",
            Layout::Packed(Format::R10k) => "r10k",
            Layout::Bytes { opacity: None, .. } => "v308",
            Layout::Bytes { .. } => "v408",
            Layout::Tens => "v410",
            _ => "rawvideo",
        }
    }

    /// The colours of the samples: those of R, G and B are not a matter of the file.
    fn shown(&self) -> ColorInfo {
        match self.layout {
            Layout::Packed(Format::R210 | Format::R10k) | Layout::Colors { .. } | Layout::WideColors { .. } | Layout::Fifteen { .. } | Layout::Hap(_) => {
                ColorInfo {
                    colour_primaries: self.color.colour_primaries.or(images::RGB.colour_primaries),
                    transfer_characteristics: self.color.transfer_characteristics.or(images::RGB.transfer_characteristics),
                    ..images::RGB
                }
            }
            Layout::WideGray | Layout::Gray => ColorInfo { full_range: true, ..self.color },
            _ => self.color,
        }
    }

    pub fn stated(&self) -> crate::h264::Stated {
        crate::h264::Stated { width: self.width as u32, height: self.height as u32, color: self.shown(), sample_aspect: self.aspect }
    }

    /// The bytes of a row, if the picture `data` has `least` of them for its pixels and no
    /// more than a few behind them.
    fn rows<'a>(&self, data: &'a [u8], least: usize) -> R<std::slice::ChunksExact<'a, u8>> {
        let row = data.len() / self.height;
        if data.len() % self.height != 0 || row < least || row > least.next_multiple_of(256) {
            return Err(self.wrong_size(data.len(), least * self.height));
        }
        Ok(data.chunks_exact(row))
    }

    fn wrong_size(&self, found: usize, needed: usize) -> crate::PErr {
        corrupt("invalid_bitstream", &format!("a picture of {}x{} pixels in {} has {found} bytes, and not {needed}", self.width, self.height, self.name))
    }

    pub fn decode(&self, number: u32, data: &[u8]) -> R<NativeFrame> {
        let (w, h) = (self.width, self.height);
        let words = |low: u8, high: u8| u16::from_le_bytes([low, high]);
        let (format, depth, planes): (u32, u32, Vec<Vec<u16>>) = match self.layout {
            Layout::Packed(format) => {
                let depth = if matches!(format, Format::Uyvy | Format::Yuy2 | Format::Nv12) { 8 } else { 10 };
                // Four bytes for each pixel, and often a few more behind each row.
                let is_wide = matches!(format, Format::R210 | Format::R10k);
                let tight = is_wide.then(|| R::Ok(self.rows(data, w * 4)?.flat_map(|row| &row[..w * 4]).copied().collect::<Vec<u8>>())).transpose()?;
                let [a, b, c] = format.unpack(w, h, tight.as_deref().unwrap_or(data))?;
                match format {
                    Format::R210 | Format::R10k => (3, depth, vec![b, c, a]),
                    Format::Nv12 | Format::P010 => (1, depth, vec![a, b, c]),
                    _ => (2, depth, vec![a, b, c]),
                }
            }
            Layout::Planar { across, down, planes, depth, red_first } => {
                let chroma = w.div_ceil(across) * h.div_ceil(down);
                let needed = (w * h + chroma * (planes - 1)) * if depth > 8 { 2 } else { 1 };
                if data.len() != needed {
                    return Err(self.wrong_size(data.len(), needed));
                }
                let samples: Vec<u16> = if depth > 8 { data.chunks_exact(2).map(|d| words(d[0], d[1])).collect() } else { data.iter().map(|&byte| byte.into()).collect() };
                if depth < 16 && samples.iter().any(|&sample| sample >> depth > 0) {
                    return Err(corrupt("invalid_bitstream", &format!("a sample needs more than the {depth} bits that the header states")));
                }
                let (luma, rest) = samples.split_at(w * h);
                let mut all = vec![luma.to_vec()];
                all.extend(rest.chunks_exact(chroma).map(<[u16]>::to_vec));
                if red_first {
                    all.swap(1, 2);
                }
                let format = match (planes, across, down) {
                    (1, ..) => 0,
                    (_, 2, 2) => 1,
                    (_, 2, 1) => 2,
                    _ => 3,
                };
                (format, depth, all)
            }
            Layout::Bytes { size, places, opacity } => {
                let rows = self.rows(data, w * size)?;
                let plane = |place: usize| rows.clone().flat_map(|row| row[..w * size].chunks_exact(size)).map(|pixel| pixel[place].into()).collect();
                let mut planes: Vec<Vec<u16>> = places.map(plane).into();
                // 16 is transparent and 235 opaque, as for luma.
                planes.extend(opacity.map(|place| plane(place).into_iter().map(|a| (a.clamp(16, 235) - 16) * 255 / 219).collect()));
                (3, 8, planes)
            }
            Layout::SignedColors => {
                if w % 2 > 0 {
                    return Err(self.wrong_size(data.len(), w.next_multiple_of(2) * 2 * h));
                }
                let rows = self.rows(data, w * 2)?;
                let pairs = || rows.clone().flat_map(|row| row[..w * 2].chunks_exact(4));
                let luma = pairs().flat_map(|d| [d[0].into(), d[2].into()]).collect();
                (2, 8, vec![luma, pairs().map(|d| (d[1] ^ 0x80).into()).collect(), pairs().map(|d| (d[3] ^ 0x80).into()).collect()])
            }
            Layout::Words(bits) => {
                if w % 2 > 0 {
                    return Err(self.wrong_size(data.len(), w.next_multiple_of(2) * 4 * h));
                }
                let rows = self.rows(data, w * 4)?;
                let pairs = || rows.clone().flat_map(|row| row[..w * 4].chunks_exact(8));
                let at = |d: &[u8], index: usize| words(d[2 * index], d[2 * index + 1]);
                if pairs().any(|d| (0..4).any(|index| at(d, index).trailing_zeros() < 16 - bits)) {
                    return Err(corrupt("invalid_bitstream", &format!("v216 with more than the {bits} bits that the entry states")));
                }
                let value = |d: &[u8], index: usize| at(d, index) >> (16 - bits);
                let luma = pairs().flat_map(|d| [value(d, 1), value(d, 3)]).collect();
                (2, bits, vec![luma, pairs().map(|d| value(d, 0)).collect(), pairs().map(|d| value(d, 2)).collect()])
            }
            Layout::Tens => {
                let rows = self.rows(data, w * 4)?;
                let pixels = || rows.clone().flat_map(|row| row[..w * 4].chunks_exact(4)).map(|d| u32::from_le_bytes([d[0], d[1], d[2], d[3]]));
                // The two lowest bits are for nothing. Apple has zeros there, others have not.
                (3, 10, [12, 2, 22].map(|shift| pixels().map(|pixel| (pixel >> shift & 1023) as u16).collect()).into())
            }
            Layout::Colors { size, places: [r, g, b], opacity, is_bottom_up } => {
                let rows = self.upright(self.rows(data, w * size)?, is_bottom_up);
                let plane = |place: usize| rows.iter().flat_map(|row| row[..w * size].chunks_exact(size)).map(|pixel| pixel[place].into()).collect();
                let mut planes: Vec<Vec<u16>> = [g, b, r].map(plane).into();
                planes.extend(opacity.map(plane));
                (3, 8, planes)
            }
            Layout::WideColors { size, places: [r, g, b], opacity } => {
                let rows = self.rows(data, w * size)?;
                let plane = |place: usize| rows.clone().flat_map(|row| row[..w * size].chunks_exact(size)).map(|pixel| words(pixel[place + 1], pixel[place])).collect();
                let mut planes: Vec<Vec<u16>> = [g, b, r].map(plane).into();
                planes.extend(opacity.map(plane));
                (3, 16, planes)
            }
            Layout::Fifteen { is_little, is_bottom_up } => {
                let rows = self.upright(self.rows(data, w * 2)?, is_bottom_up);
                let pixels = || rows.iter().flat_map(|row| row[..w * 2].chunks_exact(2)).map(|d| if is_little { words(d[0], d[1]) } else { words(d[1], d[0]) });
                (3, 8, [5, 0, 10].map(|shift| pixels().map(|pixel| ((pixel >> shift & 31) * 255 + 15) / 31).collect()).into())
            }
            Layout::Gray => (0, 8, vec![self.rows(data, w)?.flat_map(|row| row[..w].iter().map(|&byte| byte.into())).collect()]),
            Layout::WideGray => {
                let rows = self.rows(data, w * 2)?;
                (0, 16, vec![rows.flat_map(|row| row[..w * 2].chunks_exact(2)).map(|d| words(d[1], d[0])).collect()])
            }
            Layout::Hap(format) => {
                let frame = HapFrame::read(w, h, data)?;
                if frame.format() != format {
                    return Err(corrupt("invalid_bitstream", "the blocks of Hap are not of the kind that the entry states"));
                }
                if matches!(format, HapFormat::HdrSigned | HapFormat::HdrUnsigned) {
                    return Err(unsupported("unsupported_bit_depth", "Hap with real numbers for light"));
                }
                let pixels = frame.rgba()?;
                let has_opacity = matches!(format, HapFormat::Alpha | HapFormat::QAlpha | HapFormat::R);
                let places: &[usize] = match format {
                    // Only opacity: how it is used is a matter of the program that plays it.
                    HapFormat::AlphaOnly => return Err(unsupported("unsupported_format", "Hap with opacity alone, which has no picture to show")),
                    _ if has_opacity => &[1, 2, 0, 3],
                    _ => &[1, 2, 0],
                };
                (3, 8, places.iter().map(|&place| pixels.chunks_exact(4).map(|pixel| pixel[place].into()).collect()).collect())
            }
        };
        let mut planes = planes;
        // Nobody has to ask about the opacity of a picture that hides everything.
        if planes.len() == 4 && planes[3].iter().all(|&value| u32::from(value) == (1 << depth) - 1) {
            planes.pop();
        }
        let frame = hevc::Frame {
            source_index: number,
            random_access: true,
            width: w as u32,
            height: h as u32,
            depths: [depth; 2],
            chroma_format: format,
            planes,
            color: self.shown(),
            sample_aspect: self.aspect,
            is_interlaced: self.is_interlaced,
        };
        if depth > 8 {
            return Ok(NativeFrame::Words(frame));
        }
        let planes = frame.planes.iter().map(|plane| plane.iter().map(|&value| value as u8).collect()).collect();
        Ok(NativeFrame::Bytes(hevc::Frame {
            planes,
            source_index: number,
            random_access: true,
            width: frame.width,
            height: frame.height,
            depths: frame.depths,
            chroma_format: format,
            color: frame.color,
            sample_aspect: frame.sample_aspect,
            is_interlaced: frame.is_interlaced,
        }))
    }

    fn upright<'a>(&self, rows: std::slice::ChunksExact<'a, u8>, is_bottom_up: bool) -> Vec<&'a [u8]> {
        if is_bottom_up { rows.rev().collect() } else { rows.collect() }
    }
}

const HAP: [HapFormat; 8] = [
    HapFormat::Hap, HapFormat::Alpha, HapFormat::Q, HapFormat::QAlpha, HapFormat::AlphaOnly, HapFormat::R, HapFormat::HdrUnsigned, HapFormat::HdrSigned,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The planes of the picture `data` with 2x1 pixels, or as many as `size` says.
    fn planes(coding: Coding, data: &[u8]) -> Vec<Vec<u16>> {
        match coding.decode(0, data).unwrap() {
            NativeFrame::Bytes(frame) => frame.planes.iter().map(|plane| plane.iter().map(|&value| value.into()).collect()).collect(),
            NativeFrame::Words(frame) => frame.planes,
        }
    }

    fn entry(code: &[u8; 4], depth: u16, bits: Option<u8>) -> Coding {
        Coding::of_entry(code, (2, 1), depth, bits, ColorInfo::default()).unwrap().unwrap()
    }

    #[test]
    fn samples_of_luma_and_colour_lie_where_apple_puts_them() {
        // TN2162: Cb Y0 Cr Y1, and for `yuvs` Y0 Cb Y1 Cr.
        assert_eq!(planes(entry(b"2vuy", 24, None), &[1, 2, 3, 4]), [vec![2, 4], vec![1], vec![3]]);
        assert_eq!(planes(entry(b"yuvs", 24, None), &[1, 2, 3, 4]), [vec![1, 3], vec![2], vec![4]]);
        // The colours of `yuv2` have a sign.
        assert_eq!(planes(entry(b"yuv2", 24, None), &[1, 0x80, 3, 0x7F]), [vec![1, 3], vec![0], vec![255]]);
        assert_eq!(planes(entry(b"v308", 24, None), &[1, 2, 3, 4, 5, 6]), [vec![2, 5], vec![3, 6], vec![1, 4]]);
        // 16 is transparent and 235 opaque.
        assert_eq!(planes(entry(b"v408", 32, None), &[1, 2, 3, 16, 4, 5, 6, 235]), [vec![2, 5], vec![1, 4], vec![3, 6], vec![0, 255]]);
        assert_eq!(planes(entry(b"v408", 32, None), &[1, 2, 3, 235, 4, 5, 6, 235]).len(), 3);
        let words = |values: &[u16]| values.iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(planes(entry(b"v216", 24, Some(10)), &words(&[1 << 6, 2 << 6, 3 << 6, 1023 << 6])), [vec![2, 1023], vec![1], vec![3]]);
        assert_eq!(planes(entry(b"v216", 24, None), &words(&[1, 2, 3, 65535])), [vec![2, 65535], vec![1], vec![3]]);
        assert!(entry(b"v216", 24, Some(10)).decode(0, &words(&[1 << 6, 2 << 6, 3 << 6, 1])).is_err());
        let pixel = |cr: u32, y: u32, cb: u32, rest: u32| (cr << 22 | y << 12 | cb << 2 | rest).to_le_bytes();
        assert_eq!(planes(entry(b"v410", 30, None), &[pixel(1, 2, 3, 0), pixel(1023, 5, 6, 3)].concat()), [vec![2, 5], vec![3, 6], vec![1, 1023]]);
    }

    #[test]
    fn red_green_and_blue_come_out_as_green_blue_and_red() {
        let all = |coding, data: &[u8]| planes(coding, data);
        assert_eq!(all(entry(b"raw ", 24, None), &[1, 2, 3, 4, 5, 6]), [vec![2, 5], vec![3, 6], vec![1, 4]]);
        assert_eq!(all(entry(b"raw ", 32, None), &[9, 1, 2, 3, 255, 4, 5, 6]), [vec![2, 5], vec![3, 6], vec![1, 4], vec![9, 255]]);
        assert_eq!(all(entry(b"b64a", 64, None), &[0, 9, 0, 1, 0, 2, 1, 3, 0, 8, 0, 4, 0, 5, 0, 6]), [vec![2, 5], vec![259, 6], vec![1, 4], vec![9, 8]]);
        assert_eq!(all(entry(b"b48r", 48, None), &[0, 1, 0, 2, 1, 3, 0, 4, 0, 5, 0, 6]), [vec![2, 5], vec![259, 6], vec![1, 4]]);
        assert_eq!(all(entry(b"b16g", 16, None), &[1, 2, 0, 3]), [vec![258, 3]]);
        assert!(entry(b"b16g", 16, None).stated().color.full_range);
        // R 31, G 0, B 1, and the same in the order of Windows. 31 is white.
        assert_eq!(all(entry(b"raw ", 16, None), &[0x7C, 1, 0, 0]), [vec![0, 0], vec![8, 0], vec![255, 0]]);
        assert_eq!(all(entry(b"L555", 16, None), &[1, 0x7C, 0, 0]), [vec![0, 0], vec![8, 0], vec![255, 0]]);
        // Ten bits for each, and rows that end at a multiple of 256 bytes.
        let mut wide = (1023u32 << 20 | 2 << 10 | 3).to_be_bytes().to_vec();
        wide.resize(256, 0);
        assert_eq!(all(entry(b"r210", 30, None), &wide), [vec![2, 0], vec![3, 0], vec![1023, 0]]);
        assert!(entry(b"r210", 30, None).decode(0, &[0; 7]).is_err());
        assert!(entry(b"r210", 30, None).decode(0, &[0; 257]).is_err());
        assert!(Coding::of_entry(b"raw ", (2, 1), 8, None, ColorInfo::default()).is_err());
    }

    #[test]
    fn pictures_of_windows_begin_with_the_last_row() {
        let header = |height: i32, depth: u16, code: &[u8; 4]| {
            let mut d = [40u32.to_le_bytes(), 1u32.to_le_bytes(), height.to_le_bytes(), (1 | (depth as u32) << 16).to_le_bytes(), *code].concat();
            d.resize(40, 0);
            Coding::of_windows(&d, ColorInfo::default()).unwrap().unwrap()
        };
        // B, G and R, and a byte that fills up each row.
        let data = [3, 2, 1, 0, 6, 5, 4, 0];
        assert_eq!(planes(header(2, 24, &[0; 4]), &data), [vec![5, 2], vec![6, 3], vec![4, 1]]);
        assert_eq!(planes(header(-2, 24, &[0; 4]), &data), [vec![2, 5], vec![3, 6], vec![1, 4]]);
        // The fourth byte has no meaning.
        assert_eq!(planes(header(2, 32, &[0; 4]), &data), [vec![5, 2], vec![6, 3], vec![4, 1]]);
        assert_eq!(planes(header(2, 12, b"YV12"), &[1, 2, 3, 4]), [vec![1, 2], vec![4], vec![3]]);
        assert_eq!(planes(header(2, 12, b"I420"), &[1, 2, 3, 4]), [vec![1, 2], vec![3], vec![4]]);
        assert!(header(2, 12, b"I420").decode(0, &[1, 2, 3]).is_err());
    }

    #[test]
    fn the_header_of_yuv4mpeg2_states_range_shape_and_fields() {
        let read = |text: &str| Coding::of_y4m(text.as_bytes());
        let coding = read("YUV4MPEG2 W2 H1 F25:1 It A4:3 C422p10 XCOLORRANGE=FULL\n").unwrap();
        let NativeFrame::Words(frame) = coding.decode(0, &[1, 0, 2, 0, 3, 0, 0, 1]).unwrap() else { panic!("10 bits") };
        assert_eq!(frame.planes, [vec![1, 2], vec![3], vec![256]]);
        assert_eq!((frame.sample_aspect, frame.is_interlaced, frame.color.full_range, frame.chroma_format), (Some((4, 3)), true, true, 2));
        // A sample with more bits than the header states.
        assert!(coding.decode(0, &[1, 4, 2, 0, 3, 0, 0, 1]).is_err());
        let plain = read("YUV4MPEG2 W2 H2 F25:1 Ip C420mpeg2\n").unwrap();
        assert_eq!((plain.stated().color.chroma_location, plain.stated().color.full_range, plain.stated().sample_aspect), (Some(0), false, None));
        assert!(read("YUV4MPEG2 W2 H2 F25:1 Ip C411\n").is_err());
    }
}
