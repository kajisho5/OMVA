//! Pictures in other formats than H.264: those that lose nothing, those without compression,
//! Motion JPEG, Hap and VP8. Convert specification §5.9.

use crate::digest::Digest;
use crate::h264::ColorInfo;
use crate::mux::boxes::boxed;
use crate::mux::new_entries::esds;
use crate::raw_video::{Format as Packing, HapCompression, HapFormat, HapFrame};
use crate::video::{self, Config, Native};
use crate::vp8_encoder::{self, LoopFilter, Rate};
use crate::{ffv1, images, jpeg, plain_pictures, png, unsupported, PErr, R};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    H264,
    Ffv1,
    Mjpeg,
    Png,
    Hap(HapFormat),
    /// 4:2:2 with 10 bits.
    V210,
    /// R, G and B with 10 bits. The two differ in where the two unused bits are.
    R210,
    R10k,
    /// 4:4:4 with 8 bits, the same with opacity, and with 10 bits.
    V308,
    V408,
    V410,
    /// 8 bits: 4:2:2, or R, G and B if the pictures are so.
    Raw,
    Vp8,
}

/// The names of `probe`, and those of the kinds of Hap.
pub const CODECS: [(&str, Codec); 15] = [
    ("h264", Codec::H264),
    ("vp8", Codec::Vp8),
    ("ffv1", Codec::Ffv1),
    ("png", Codec::Png),
    ("mjpeg", Codec::Mjpeg),
    ("hap", Codec::Hap(HapFormat::Hap)),
    ("hap_alpha", Codec::Hap(HapFormat::Alpha)),
    ("hap_q", Codec::Hap(HapFormat::Q)),
    ("rawvideo", Codec::Raw),
    ("v210", Codec::V210),
    ("v308", Codec::V308),
    ("v408", Codec::V408),
    ("v410", Codec::V410),
    ("r210", Codec::R210),
    ("r10k", Codec::R10k),
];

impl Codec {
    pub fn of(name: &str) -> Option<Codec> {
        CODECS.iter().find(|codec| codec.0 == name).map(|codec| codec.1)
    }

    /// The name that `probe` reports.
    pub fn name(self) -> &'static str {
        match self {
            Codec::Hap(_) => "hap",
            _ => CODECS.iter().find(|codec| codec.1 == self).map_or("", |codec| codec.0),
        }
    }

    /// Whether MP4 files have no name for it, and QuickTime files do.
    pub fn needs_quicktime(self) -> bool {
        !matches!(self, Codec::H264 | Codec::Vp8 | Codec::Mjpeg | Codec::Png)
    }

    /// Whether a decoder gives back the samples that it got.
    fn is_exact(self) -> bool {
        !matches!(self, Codec::H264 | Codec::Vp8 | Codec::Mjpeg | Codec::Hap(_))
    }

    /// Whether each picture stands for itself.
    pub fn is_intra(self) -> bool {
        !matches!(self, Codec::H264 | Codec::Vp8)
    }

    /// The packed formats of Apple's TN2162. They reserve some values of the samples.
    fn is_packed(self) -> bool {
        matches!(self, Codec::V210 | Codec::V308 | Codec::V408 | Codec::V410 | Codec::Raw)
    }
}

// ===================== What the samples are =====================

/// What the samples of the new pictures are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Form {
    /// The number of H.264 for where there are samples of colour.
    pub chroma_format: u32,
    pub depth: u32,
    pub color: ColorInfo,
    pub has_opacity: bool,
}

fn is_rgb(color: &ColorInfo) -> bool {
    color.matrix_coefficients == Some(0)
}

/// The share of R and of B in Y.
fn weights(color: &ColorInfo, is_709_if_unstated: bool) -> R<(f64, f64)> {
    Ok(match color.matrix_coefficients {
        Some(1) => (0.2126, 0.0722),
        Some(5 | 6) => (0.299, 0.114),
        Some(9) => (0.2627, 0.0593),
        None | Some(2) if is_709_if_unstated => (0.2126, 0.0722),
        None | Some(2) => (0.299, 0.114),
        Some(other) => {
            let message = format!("the pictures have the matrix {other} of Rec. ITU-T H.273, from which no other colours can be made");
            return Err(PErr::new("unsupported_format", "unsupported_color_matrix", message));
        }
    })
}

impl Form {
    fn of(frame: &Native) -> R<Form> {
        if frame.depths[0] != frame.depths[1] {
            return Err(unsupported("unsupported_bit_depth", "the samples of colour have another number of bits than those of luma"));
        }
        if is_rgb(&frame.color) && frame.chroma_format != 3 {
            return Err(unsupported("unsupported_color_matrix", "the pictures are R, G and B, but have not all of them for each pixel"));
        }
        Ok(Form { chroma_format: frame.chroma_format, depth: frame.depths[0], color: frame.color, has_opacity: frame.planes.len() == 4 })
    }

    /// What `codec` makes of pictures like `frame`.
    pub fn for_codec(codec: Codec, frame: &Native) -> R<Form> {
        let old = Form::of(frame)?;
        let was_rgb = is_rgb(&old.color);
        if matches!(old.color.transfer_characteristics, Some(16 | 18)) && matches!(codec, Codec::Png | Codec::Mjpeg | Codec::Hap(_) | Codec::Vp8) {
            return Err(unsupported("unsupported_format", "the pictures have a high dynamic range (PQ or HLG), which programs do not expect in this codec"));
        }
        let rgb = ColorInfo { matrix_coefficients: Some(0), full_range: true, chroma_location: None, ..old.color };
        // The range of television, as all programs expect it.
        let ycc = |chroma_format| {
            let chroma_location = Some(0).filter(|_| chroma_format != 3);
            let matrix_coefficients = match codec {
                // RFC 6386, §9.2: VP8 knows no colours but those of BT.601.
                Codec::Vp8 => Some(6),
                _ if was_rgb => Some(1),
                _ => old.color.matrix_coefficients,
            };
            ColorInfo { matrix_coefficients, full_range: false, chroma_location, ..old.color }
        };
        let (chroma_format, depth, color, can_be_transparent) = match codec {
            Codec::H264 | Codec::Vp8 => (1, 8, ycc(1), false),
            // Readers take gray pictures for those that use all values.
            Codec::Ffv1 if old.chroma_format == 0 => (0, old.depth, ColorInfo { full_range: true, ..old.color }, true),
            Codec::Ffv1 => (old.chroma_format, old.depth, old.color, true),
            Codec::Png => (3, if old.depth > 8 { 16 } else { 8 }, rgb, true),
            // ITU-T T.871: BT.601 with all values, and the colours in the middle of the pixels.
            Codec::Mjpeg => (old.chroma_format, 8, ColorInfo { matrix_coefficients: Some(6), full_range: true, chroma_location: Some(1), ..old.color }, false),
            Codec::Hap(format) => (3, 8, rgb, format == HapFormat::Alpha),
            Codec::R210 | Codec::R10k => (3, 10, rgb, false),
            Codec::Raw if was_rgb => (3, 8, rgb, true),
            Codec::Raw => (2, 8, ycc(2), false),
            Codec::V210 => (2, 10, ycc(2), false),
            Codec::V308 => (3, 8, ycc(3), false),
            Codec::V408 => (3, 8, ycc(3), true),
            Codec::V410 => (3, 10, ycc(3), false),
        };
        if old.has_opacity && !can_be_transparent {
            return Err(images::transparent());
        }
        Ok(Form { chroma_format, depth, color, has_opacity: old.has_opacity })
    }

    fn levels(&self) -> Levels {
        Levels::of(self.depth, self.color.full_range)
    }

    /// The fields of a report.
    pub fn chroma(&self) -> &'static str {
        match self.chroma_format {
            0 => "gray",
            1 => "4:2:0",
            2 => "4:2:2",
            4 => "4:4:0",
            _ if is_rgb(&self.color) => "rgb",
            _ => "4:4:4",
        }
    }
}

/// The values of a sample: black, the distance to white, and how far those of a colour
/// difference reach. 0 of a difference lies at `middle`.
#[derive(Clone, Copy, PartialEq)]
struct Levels {
    black: f64,
    white: f64,
    span: f64,
    middle: f64,
    most: f64,
}

impl Levels {
    fn of(depth: u32, is_full: bool) -> Levels {
        let (unit, most) = ((1u32 << (depth - 8)) as f64, ((1u32 << depth) - 1) as f64);
        let middle = 128.0 * unit;
        match is_full {
            true => Levels { black: 0.0, white: most, span: most, middle, most },
            false => Levels { black: 16.0 * unit, white: 219.0 * unit, span: 224.0 * unit, middle, most },
        }
    }

    fn rounded(&self, value: f64) -> u16 {
        (value + 0.5).clamp(0.0, self.most) as u16
    }
}

/// How many times fewer samples of colour there are, across and down.
fn places(chroma_format: u32) -> (usize, usize) {
    match chroma_format {
        1 => (2, 2),
        2 => (2, 1),
        4 => (1, 2),
        _ => (1, 1),
    }
}

/// Where the first sample of colour lies, in halves of a pixel. It only matters in a direction
/// in which there are fewer of them.
fn place(color: &ColorInfo) -> (i64, i64) {
    let (x, y) = crate::scale::color_place(color);
    ((2.0 * x) as i64, (2.0 * y) as i64)
}

/// Samples along one direction at other places: `from` and `to` pixels lie between two of them,
/// and the first ones at `old` and `new` halves of a pixel. Each new one is the mean of those
/// around it, which count the less the farther away they are. The sum of these weights is the
/// same everywhere, and its logarithm to the base 2 comes second.
fn moved(length: usize, (from, old): (usize, i64), (to, new): (usize, i64)) -> (Vec<Vec<(usize, u32)>>, u32) {
    let count = length.div_ceil(from) as i64;
    // In quarters of the distance of two old samples, or of two new ones if that is longer.
    let (from, to) = (from as i64, to as i64);
    let reach = 4 * (to / from).max(1);
    let parts = (0..(length as i64 + to - 1) / to)
        .map(|i| {
            let at = (2 * to * i + new - old) * 4 / (2 * from);
            let near = at.div_euclid(4) - reach / 4..=at.div_euclid(4) + reach / 4 + 1;
            let weight = |k: i64| reach - (4 * k - at).abs();
            near.filter(|&k| weight(k) > 0).map(|k| (k.clamp(0, count - 1) as usize, weight(k) as u32)).collect()
        })
        .collect();
    // The distance is 4, so the sum is the square of the reach divided by 4.
    (parts, 2 * reach.ilog2() - 2)
}

/// A plane of colour for another number of samples, in a picture with this size.
fn resampled(plane: Vec<u16>, (width, height): (usize, usize), old: (u32, &ColorInfo), new: (u32, &ColorInfo)) -> Vec<u16> {
    let (from, to) = (places(old.0), places(new.0));
    let ((old_x, old_y), (new_x, new_y)) = (place(old.1), place(new.1));
    let first = |step: usize, place: i64| if step == 1 { 0 } else { place };
    let across = ((from.0, first(from.0, old_x)), (to.0, first(to.0, new_x)));
    let down = ((from.1, first(from.1, old_y)), (to.1, first(to.1, new_y)));
    let (mut plane, mut row) = (plane, width.div_ceil(from.0));
    if across.0 != across.1 {
        let (parts, shift) = moved(width, across.0, across.1);
        let half = 1 << shift >> 1;
        let mean = |row: &[u16], parts: &[(usize, u32)]| {
            (parts.iter().fold(half, |sum, &(at, weight)| sum + weight * row[at] as u32) >> shift) as u16
        };
        let mut moved = Vec::with_capacity(plane.len() / row * parts.len());
        plane.chunks_exact(row).for_each(|row| moved.extend(parts.iter().map(|parts| mean(row, parts))));
        plane = moved;
        row = parts.len();
    }
    if down.0 != down.1 {
        let (parts, shift) = moved(height, down.0, down.1);
        let (mut moved, mut sums) = (Vec::with_capacity(parts.len() * row), vec![0; row]);
        for parts in &parts {
            sums.fill(1 << shift >> 1);
            for &(at, weight) in parts {
                sums.iter_mut().zip(&plane[at * row..]).for_each(|(sum, &value)| *sum += weight * value as u32);
            }
            moved.extend(sums.iter().map(|sum| (sum >> shift) as u16));
        }
        plane = moved;
    }
    plane
}

/// A picture as the encoder gets it.
pub struct Fitted {
    pub frame: Native,
    /// Whether no sample has changed.
    pub is_same: bool,
}

/// The picture with the samples that `form` demands.
pub fn fitted(frame: Native, codec: Codec, form: &Form, is_709_if_unstated: bool) -> R<Fitted> {
    let old = Form::of(&frame)?;
    // A picture of which nothing is transparent comes without the plane that says so.
    let needed = Form { has_opacity: old.has_opacity && form.has_opacity, ..*form };
    if Form::for_codec(codec, &frame)? != needed {
        return Err(unsupported("unsupported_format", "the pictures differ in their number of bits, their colours or their opacity"));
    }
    let size = (frame.width as usize, frame.height as usize);
    let count = |plane: usize, format: u32| {
        let (across, down) = if matches!(plane, 1 | 2) { places(format) } else { (1, 1) };
        size.0.div_ceil(across) * size.1.div_ceil(down)
    };
    let needed = if old.chroma_format == 0 { 1 } else { 3 } + old.has_opacity as usize;
    if frame.planes.len() != needed || frame.planes.iter().enumerate().any(|(plane, data)| data.len() != count(plane, old.chroma_format)) {
        return Err(PErr::new("verification_failed", "internal_error", "a picture without all of its samples".to_string()));
    }
    let mut is_same = old.chroma_format == form.chroma_format && old.depth == form.depth && old.levels() == form.levels();
    let mut planes = frame.planes;
    let opacity = (planes.len() == 4).then(|| planes.pop()).flatten();
    let (was_rgb, will_be_rgb) = (is_rgb(&old.color), is_rgb(&form.color));
    let has_color = old.chroma_format != 0;
    let changes_matrix = match (was_rgb, will_be_rgb) {
        (false, false) => has_color && weights(&old.color, is_709_if_unstated)? != weights(&form.color, is_709_if_unstated)?,
        (was, will) => was != will,
    };
    if changes_matrix {
        planes = with_matrix(planes, size, &old, form, is_709_if_unstated)?;
        is_same = false;
    } else {
        let chroma = |planes: &mut Vec<Vec<u16>>| {
            for plane in planes.iter_mut().skip(1) {
                *plane = resampled(std::mem::take(plane), size, (old.chroma_format, &old.color), (form.chroma_format, &form.color));
            }
        };
        let is_moved = has_color && places(form.chroma_format) != (1, 1) && place(&old.color) != place(&form.color);
        is_same &= !is_moved;
        // With as many bits as possible on the way.
        if form.depth < old.depth {
            chroma(&mut planes);
        }
        let (from, to) = (old.levels(), form.levels());
        if from != to {
            for (number, plane) in planes.iter_mut().enumerate() {
                let (zero, step, new_zero, new_step) = match number > 0 && !was_rgb {
                    true => (from.middle, from.span, to.middle, to.span),
                    false => (from.black, from.white, to.black, to.white),
                };
                let table: Vec<u16> = (0..1u32 << old.depth).map(|value| to.rounded((value as f64 - zero) * new_step / step + new_zero)).collect();
                plane.iter_mut().for_each(|value| *value = table[*value as usize]);
            }
        }
        if form.depth >= old.depth {
            chroma(&mut planes);
        }
        if !has_color && form.chroma_format != 0 {
            let middle = 1 << (form.depth - 1);
            planes.extend([1, 2].map(|plane| vec![middle; count(plane, form.chroma_format)]));
        }
    }
    if codec.is_packed() && !will_be_rgb {
        // TN2162: values that would be taken for synchronisation must not appear.
        let (least, most) = if form.depth == 8 { (1, 254) } else { (4, 1019) };
        for value in planes.iter_mut().flatten() {
            let allowed = (*value).clamp(least, most);
            is_same &= allowed == *value;
            *value = allowed;
        }
    }
    if let Some(mut opacity) = opacity {
        let (from, to) = (Levels::of(old.depth, true), Levels::of(form.depth, true));
        if from != to {
            opacity.iter_mut().for_each(|value| *value = to.rounded(*value as f64 * to.most / from.most));
        }
        // It is stored with fewer steps.
        is_same &= codec != Codec::V408;
        planes.push(opacity);
    } else if form.has_opacity {
        planes.push(vec![((1u32 << form.depth) - 1) as u16; size.0 * size.1]);
    }
    let frame = Native { planes, depths: [form.depth; 2], chroma_format: form.chroma_format, color: form.color, ..frame };
    Ok(Fitted { frame, is_same })
}

/// The planes with other colours, from one matrix to another or from or to R, G and B.
fn with_matrix(planes: Vec<Vec<u16>>, size: (usize, usize), old: &Form, new: &Form, is_709_if_unstated: bool) -> R<Vec<Vec<u16>>> {
    let (from, wide, to) = (old.levels(), Levels::of(16, new.color.full_range), new.levels());
    let mut planes = planes.into_iter();
    let luma = planes.next().unwrap_or_default();
    // 16 bits for all samples on their way, which are exact for those with fewer.
    let up = 16 - old.depth;
    let middle = (1u32 << (old.depth - 1)) as u16;
    let mut color = || match planes.next() {
        Some(plane) if old.chroma_format != 3 => {
            resampled(plane.into_iter().map(|value| value << up).collect(), size, (old.chroma_format, &old.color), (3, &old.color))
        }
        Some(plane) => plane.into_iter().map(|value| value << up).collect(),
        None => vec![middle << up; luma.len()],
    };
    let (second, third) = (color(), color());
    let scale = (1u32 << up) as f64;
    let to_rgb: Box<dyn Fn(f64, f64, f64) -> [f64; 3]> = match is_rgb(&old.color) {
        true => Box::new(|g, b, r| [r, g, b].map(|value| (value - from.black) / from.white)),
        false => {
            let (kr, kb) = weights(&old.color, is_709_if_unstated)?;
            Box::new(move |y, cb, cr| {
                let (y, cb, cr) = ((y - from.black) / from.white, (cb - from.middle) / from.span, (cr - from.middle) / from.span);
                let (r, b) = (y + 2.0 * (1.0 - kr) * cr, y + 2.0 * (1.0 - kb) * cb);
                [r, (y - kr * r - kb * b) / (1.0 - kr - kb), b]
            })
        }
    };
    let pixels = luma.iter().zip(&second).zip(&third).map(|((&a, &b), &c)| to_rgb(a as f64, b as f64 / scale, c as f64 / scale).map(|value| value.clamp(0.0, 1.0)));
    let mut all = [(); 3].map(|_| Vec::with_capacity(luma.len()));
    if is_rgb(&new.color) {
        for [r, g, b] in pixels {
            for (plane, value) in all.iter_mut().zip([g, b, r]) {
                plane.push(to.rounded(value * to.white + to.black));
            }
        }
        return Ok(all.into());
    }
    let (kr, kb) = weights(&new.color, is_709_if_unstated)?;
    for [r, g, b] in pixels {
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        all[0].push(to.rounded(y * to.white + to.black));
        all[1].push(wide.rounded((b - y) / (2.0 * (1.0 - kb)) * wide.span + wide.middle));
        all[2].push(wide.rounded((r - y) / (2.0 * (1.0 - kr)) * wide.span + wide.middle));
    }
    let [luma, blue, red] = all;
    let color = |plane| {
        let plane = resampled(plane, size, (3, &new.color), (new.chroma_format, &new.color));
        plane.into_iter().map(|value: u16| to.rounded((value as f64 - wide.middle) * to.span / wide.span + to.middle)).collect()
    };
    Ok(if new.chroma_format == 0 { vec![luma] } else { vec![luma, color(blue), color(red)] })
}

/// The digest of the samples of a picture. That all of it is opaque is no difference.
pub fn digest(frame: &Native) -> String {
    let mut digest = Digest::new();
    let most = ((1u32 << frame.depths[0]) - 1) as u16;
    digest.update(&[frame.width, frame.height, frame.chroma_format, frame.depths[0], frame.depths[1]].map(u32::to_be_bytes).concat());
    for (number, plane) in frame.planes.iter().enumerate() {
        if number < 3 || plane.iter().any(|&value| value != most) {
            let mut bytes = vec![0; 2 * plane.len()];
            bytes.chunks_exact_mut(2).zip(plane).for_each(|(to, value)| to.copy_from_slice(&value.to_le_bytes()));
            digest.update(&bytes);
        }
    }
    digest.finish()
}

// ===================== The encoder =====================

/// What is asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wish {
    pub codec: Codec,
    /// Of JPEG, from 1 to 100.
    pub quality: u8,
    /// Of VP8, from 0 to 127.
    pub quantizer: u8,
}

/// An encoded picture.
pub struct Coded {
    pub data: Vec<u8>,
    /// Of the picture that a decoder shows.
    pub digest: String,
    /// The sum of the squared differences of the luma samples, or a third of it for R, G and
    /// B. All codecs that lose something have 8 bits.
    pub squared_error: u64,
    pub is_key: bool,
    /// What a decoder shows, if it is something else than the encoder got.
    pub shown: Option<Native>,
}

pub struct Encoder {
    wish: Wish,
    pub form: Form,
    size: (usize, usize),
    ffv1: Option<ffv1::Encoder>,
    /// For a codec that loses something and has nothing but pictures that stand alone.
    config: Option<Config>,
}

/// An encoder whose pictures depend on those before.
pub struct InOrder {
    encoder: vp8_encoder::Encoder,
    size: (usize, usize),
    form: Form,
}

fn squared_error(a: &Native, b: &Native) -> u64 {
    let sum = |a: &[u16], b: &[u16]| a.iter().zip(b).map(|(&a, &b)| (a.abs_diff(b) as u64).pow(2)).sum::<u64>();
    let planes = if is_rgb(&a.color) { 3 } else { 1 };
    a.planes.iter().zip(&b.planes).take(planes).map(|(a, b)| sum(a, b)).sum::<u64>() / planes as u64
}

impl Encoder {
    pub fn new(wish: Wish, form: Form, size: (u32, u32)) -> R<Encoder> {
        let size = (size.0 as usize, size.1 as usize);
        let is_wide = matches!(wish.codec, Codec::V210 | Codec::Raw) && !is_rgb(&form.color);
        if is_wide && size.0 % 2 != 0 {
            let message = format!("pictures with {}x{} pixels have no samples of colour for the last column in 4:2:2; --size gives them another size", size.0, size.1);
            return Err(unsupported("unsupported_format", &message));
        }
        let (across, down) = places(form.chroma_format);
        let ffv1 = (wish.codec == Codec::Ffv1).then(|| {
            let format = ffv1::Format {
                width: size.0,
                height: size.1,
                depth: form.depth as u8,
                rgb: is_rgb(&form.color),
                chroma: form.chroma_format != 0,
                hsub: (across - 1) as u8,
                vsub: (down - 1) as u8,
                alpha: form.has_opacity,
            };
            ffv1::Encoder::new(format, false)
        });
        let config = match wish.codec {
            Codec::Mjpeg => Some(Config::Single(images::Coding::Jpeg(ColorInfo::default(), 0))),
            Codec::Hap(_) | Codec::V408 if matches!(wish.codec, Codec::Hap(_)) || form.has_opacity => {
                let coding = plain_pictures::Coding::of_entry(&Self::code(wish.codec, &form, true), size, 24, None, form.color)?;
                coding.map(Config::Plain)
            }
            _ => None,
        };
        Ok(Encoder { wish, form, size, ffv1: ffv1.transpose()?, config })
    }

    pub fn in_order(&self) -> R<Option<InOrder>> {
        if self.wish.codec != Codec::Vp8 {
            return Ok(None);
        }
        let encoder = vp8_encoder::Encoder::new(self.size.0, self.size.1, Rate::Quality(self.wish.quantizer), LoopFilter::Auto)?;
        Ok(Some(InOrder { encoder, size: self.size, form: self.form }))
    }

    /// A picture that is `fitted`.
    pub fn encode(&self, frame: &Native) -> R<Coded> {
        let (w, h) = self.size;
        let planes = &frame.planes;
        let bytes = |plane: &[u16]| -> Vec<u8> { plane.iter().map(|&value| value as u8).collect() };
        // R, G, B and maybe the opacity of each pixel.
        let pixels = |count: usize| -> Vec<u8> { (0..w * h).flat_map(|at| [2, 0, 1, 3].into_iter().take(count).map(move |plane| planes[plane][at] as u8)).collect() };
        let missing = || PErr::new("verification_failed", "internal_error", "the codec has no encoder".to_string());
        let packed = |packing: Packing, order: [usize; 3]| packing.pack(w, h, order.map(|plane| &planes[plane][..]));
        let data = match self.wish.codec {
            Codec::H264 | Codec::Vp8 => return Err(missing()),
            Codec::Ffv1 => {
                let encoder = self.ffv1.as_ref().ok_or_else(missing)?;
                match is_rgb(&self.form.color) {
                    true => {
                        let mut planes = planes.clone();
                        planes[..3].rotate_right(1);
                        encoder.encode(&planes)?
                    }
                    false => encoder.encode(planes)?,
                }
            }
            Codec::Png if self.form.depth == 8 => png::encode_pixels(w, h, planes.len(), &pixels(planes.len())),
            Codec::Png => png::encode_wide(w, h, planes.len(), &(0..w * h).flat_map(|at| [2, 0, 1, 3].into_iter().take(planes.len()).flat_map(move |plane| planes[plane][at].to_be_bytes())).collect::<Vec<u8>>()),
            Codec::Mjpeg => {
                let (across, down) = places(self.form.chroma_format);
                let planes = planes.iter().enumerate().map(|(number, plane)| {
                    let (h, v) = if number == 0 { (across, down) } else { (1, 1) };
                    jpeg::Plane { h, v, data: bytes(plane) }
                });
                jpeg::encode(&jpeg::Image { width: w, height: h, planes: planes.collect() }, self.wish.quality, false)?
            }
            Codec::Hap(format) => {
                let mut pixels = pixels(planes.len());
                if planes.len() == 3 {
                    pixels = pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
                }
                HapFrame::from_rgba(w, h, format, &pixels)?.write(HapCompression::Snappy)?
            }
            Codec::V210 => packed(Packing::V210, [0, 1, 2])?,
            // Programs expect rows whose length is a multiple of 64 pixels, and only for this one.
            Codec::R210 => {
                let rows = packed(Packing::R210, [2, 0, 1])?;
                let rest = 4 * (w.next_multiple_of(64) - w);
                rows.chunks_exact(4 * w).flat_map(|row| row.iter().copied().chain(std::iter::repeat_n(0, rest))).collect()
            }
            Codec::R10k => packed(Packing::R10k, [2, 0, 1])?,
            Codec::Raw if !is_rgb(&self.form.color) => packed(Packing::Uyvy, [0, 1, 2])?,
            Codec::Raw if planes.len() == 4 => pixels(4).as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [a, r, g, b]).collect(),
            // The number of bytes of a row is even.
            Codec::Raw => pixels(3).chunks_exact(3 * w).flat_map(|row| row.iter().copied().chain((w % 2 != 0).then_some(0))).collect(),
            Codec::V308 => (0..w * h).flat_map(|at| [2, 0, 1].map(|plane| planes[plane][at] as u8)).collect(),
            Codec::V408 => {
                let opacity = |at: usize| planes.get(3).map_or(235, |plane| ((plane[at] as u32 * 2 * 219 + 255) / 510 + 16) as u8);
                (0..w * h).flat_map(|at| [planes[1][at] as u8, planes[0][at] as u8, planes[2][at] as u8, opacity(at)]).collect()
            }
            Codec::V410 => {
                let pixel = |at: usize| (planes[2][at] as u32) << 22 | (planes[0][at] as u32) << 12 | (planes[1][at] as u32) << 2;
                (0..w * h).flat_map(|at| pixel(at).to_le_bytes()).collect()
            }
        };
        // That the others show what they got is seen when the whole movie is read back.
        let shown = self.config.as_ref().map(|config| video::decode_alone(config, data.clone())).transpose()?;
        let squared_error = shown.as_ref().map_or(0, |shown| squared_error(frame, shown));
        Ok(Coded { data, digest: digest(shown.as_ref().unwrap_or(frame)), squared_error, is_key: true, shown })
    }

    pub fn is_exact(&self) -> bool {
        self.wish.codec.is_exact()
    }

    /// Whether nothing in the file tells where the samples of colour lie, and programs take
    /// the usual place for it.
    pub fn leaves_places_open(&self) -> bool {
        self.wish.codec == Codec::Ffv1
    }

    fn code(codec: Codec, form: &Form, is_quicktime: bool) -> [u8; 4] {
        match codec {
            Codec::H264 => *b"avc1",
            Codec::Vp8 => *b"vp08",
            Codec::Ffv1 => *b"FFV1",
            Codec::Mjpeg if is_quicktime => *b"jpeg",
            Codec::Png if is_quicktime => *b"png ",
            Codec::Mjpeg | Codec::Png => *b"mp4v",
            Codec::Hap(format) => format.fourcc(),
            Codec::V210 => *b"v210",
            Codec::R210 => *b"r210",
            Codec::R10k => *b"R10k",
            Codec::V308 => *b"v308",
            Codec::V408 => *b"v408",
            Codec::V410 => *b"v410",
            Codec::Raw if is_rgb(&form.color) => *b"raw ",
            Codec::Raw => *b"2vuy",
        }
    }

    /// The name of the sample entry, how many bits it states for a pixel, and the boxes that
    /// belong to the codec.
    pub fn entry(&self, is_quicktime: bool) -> R<([u8; 4], u16, Vec<u8>)> {
        let codec = self.wish.codec;
        let boxes = match codec {
            Codec::Ffv1 => boxed(b"glbl", self.ffv1.as_ref().map_or(&[], |encoder| encoder.configuration()))?,
            Codec::Mjpeg if !is_quicktime => esds(0x6C, false, &[])?,
            // mp4ra.org has this number for PNG.
            Codec::Png if !is_quicktime => esds(0x6D, false, &[])?,
            Codec::Vp8 => {
                let color = &self.form.color;
                let [a, b, c] = [color.colour_primaries, color.transfer_characteristics, color.matrix_coefficients].map(|value| value.unwrap_or(2));
                // Profile 1, no level, 8 bits, 4:2:0 and where its samples of colour lie. No
                // configuration follows.
                let location = (color.chroma_location == Some(2)) as u8;
                boxed(b"vpcC", &[1, 0, 0, 0, 1, 0, 8 << 4 | location << 1 | color.full_range as u8, a, b, c, 0, 0])?
            }
            // TN2162: one picture, and not two fields.
            _ if codec.is_packed() && !is_rgb(&self.form.color) => boxed(b"fiel", &[1, 0])?,
            _ => Vec::new(),
        };
        let depth = if self.form.has_opacity || codec == Codec::V408 { 32 } else { 24 };
        Ok((Self::code(codec, &self.form, is_quicktime), depth, boxes))
    }
}

impl InOrder {
    pub fn encode(&mut self, frame: &Native, is_key: bool) -> R<Coded> {
        let planes: Vec<Vec<u8>> = frame.planes.iter().map(|plane| plane.iter().map(|&value| value as u8).collect()).collect();
        let [luma, blue, red] = &planes[..] else {
            return Err(PErr::new("verification_failed", "internal_error", "a picture without all of its samples".to_string()));
        };
        let data = self.encoder.encode([luma, blue, red], is_key)?;
        let shown = self.encoder.reconstruction().unwrap_or_default();
        let (luma, color) = shown.split_at((self.size.0 * self.size.1).min(shown.len()));
        let planes = [luma, &color[..color.len() / 2], &color[color.len() / 2..]].map(|plane| plane.iter().map(|&value| value.into()).collect());
        let shown = Native { planes: planes.into(), sample_aspect: None, color: self.form.color, ..*frame };
        let is_key = self.encoder.info().is_some_and(|info| info.key);
        Ok(Coded { digest: digest(&shown), squared_error: squared_error(frame, &shown), data, is_key, shown: Some(shown) })
    }
}

/// The luma of a picture in 8 bits as pictures with the colours `color` have it. A text that
/// was drawn into one of those is judged by it.
pub fn luma(frame: &Native, color: &ColorInfo, is_709_if_unstated: bool) -> R<Vec<u8>> {
    let form = Form::of(frame)?;
    let is_like = |a: &ColorInfo, b: &ColorInfo| a.matrix_coefficients == b.matrix_coefficients && a.full_range == b.full_range;
    if form.depth == 8 && is_like(&form.color, color) {
        return Ok(frame.planes[0].iter().map(|&value| value as u8).collect());
    }
    let planes = frame.planes.iter().take(3).cloned().collect();
    let (height, width) = (frame.height, frame.width);
    let frame = Native { planes, width, height, ..*frame };
    let form = Form { chroma_format: 0, depth: 8, color: *color, has_opacity: false };
    let old = Form::of(&frame)?;
    let planes = with_matrix(frame.planes, (width as usize, height as usize), &old, &form, is_709_if_unstated)?;
    Ok(planes.into_iter().next().unwrap_or_default().into_iter().map(|value| value as u8).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::Ffv1Config;

    fn picture((width, height): (usize, usize), chroma_format: u32, depth: u32, color: ColorInfo, has_opacity: bool) -> Native {
        let (across, down) = places(chroma_format);
        let small = width.div_ceil(across) * height.div_ceil(down);
        let sizes = [width * height, small, small].into_iter().take(if chroma_format == 0 { 1 } else { 3 }).chain(has_opacity.then_some(width * height));
        let mut seed = 7u32;
        let planes = sizes.map(|size| {
            (0..size).map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16 & ((1 << depth) - 1)) as u16
            }).collect()
        });
        Native {
            source_index: 0,
            random_access: true,
            width: width as u32,
            height: height as u32,
            depths: [depth; 2],
            chroma_format,
            planes: planes.collect(),
            color,
            sample_aspect: None,
            is_interlaced: false,
        }
    }

    const RGB: ColorInfo = ColorInfo { colour_primaries: None, transfer_characteristics: None, matrix_coefficients: Some(0), full_range: true, chroma_location: None };

    fn ycc(matrix: u8, full_range: bool) -> ColorInfo {
        ColorInfo { matrix_coefficients: Some(matrix), full_range, ..ColorInfo::default() }
    }

    fn wish(codec: Codec) -> Wish {
        Wish { codec, quality: 90, quantizer: 10 }
    }

    /// Of a colour difference that rises evenly, each new sample is what it is at its place.
    #[test]
    fn samples_of_colour_keep_their_places() {
        let size = (24, 20);
        for (old, new) in [(1, 3), (2, 3), (4, 3), (3, 1), (3, 2), (1, 2), (2, 1), (1, 1)] {
            for (from, to) in (0..6).flat_map(|from| (0..6).map(move |to| (from, to))) {
                let colors = [from, to].map(|location| ColorInfo { chroma_location: Some(location), ..ycc(1, false) });
                let value = |format: u32, color: &ColorInfo, x: usize, y: usize| {
                    let ((across, down), (left, top)) = (places(format), place(color));
                    let left = if across == 1 { 0 } else { left };
                    let top = if down == 1 { 0 } else { top };
                    (1000 + 80 * (2 * across * x) as i64 + 80 * left + 56 * (2 * down * y) as i64 + 56 * top) as u16
                };
                let plane = |format: u32, color: &ColorInfo| -> Vec<u16> {
                    let (across, down) = places(format);
                    (0..size.1 / down).flat_map(|y| (0..size.0 / across).map(move |x| (x, y))).map(|(x, y)| value(format, color, x, y)).collect()
                };
                let found = resampled(plane(old, &colors[0]), size, (old, &colors[0]), (new, &colors[1]));
                let expected = plane(new, &colors[1]);
                assert_eq!(found.len(), expected.len());
                // At the edges there is nothing beyond the last sample.
                let (across, down) = places(new);
                let (w, h) = (size.0 / across, size.1 / down);
                for (x, y) in (2..h - 2).flat_map(|y| (2..w - 2).map(move |x| (x, y))) {
                    assert_eq!(found[y * w + x], expected[y * w + x], "{old} to {new}, {from} to {to}, at {x}, {y}");
                }
            }
        }
    }

    /// Rec. ITU-R BT.601 and BT.709: what pure colours are.
    #[test]
    fn colors_have_the_values_of_the_recommendations() {
        let pixel = |[r, g, b]: [u16; 3]| Native { planes: vec![vec![g], vec![b], vec![r]], ..picture((1, 1), 3, 8, RGB, false) };
        let cases = [
            ([255, 255, 255], [235, 128, 128], [235, 128, 128]),
            ([0, 0, 0], [16, 128, 128], [16, 128, 128]),
            ([255, 0, 0], [63, 102, 240], [81, 90, 240]),
            ([0, 255, 0], [173, 42, 26], [145, 54, 34]),
            ([0, 0, 255], [32, 240, 118], [41, 240, 110]),
        ];
        for (rgb, hd, sd) in cases {
            for (matrix, expected) in [(1, hd), (6, sd)] {
                let form = Form { chroma_format: 3, depth: 8, color: ycc(matrix, false), has_opacity: false };
                let old = Form::of(&pixel(rgb)).unwrap();
                let found = with_matrix(pixel(rgb).planes, (1, 1), &old, &form, false).unwrap().concat();
                assert_eq!(found, expected, "{rgb:?} with {matrix}");
                let back = with_matrix(expected.map(|value| vec![value]).into(), (1, 1), &form, &old, false).unwrap().concat();
                let near = [rgb[1], rgb[2], rgb[0]].iter().zip(&back).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(near, "{expected:?} gives {back:?}");
            }
        }
    }

    #[test]
    fn a_range_is_changed_without_a_shift() {
        let frame = |values: [u16; 3]| Native { planes: values.map(|value| vec![value]).into(), ..picture((1, 1), 3, 8, ycc(6, false), false) };
        // 224 steps become 255, so the last ones lie at 0.5 and 255.5.
        for (from, to) in [([16, 128, 16], [0, 128, 1]), ([235, 240, 128], [255, 255, 128])] {
            let form = Form::for_codec(Codec::Mjpeg, &frame(from)).unwrap();
            let fitted = fitted(frame(from), Codec::Mjpeg, &form, false).unwrap();
            assert_eq!(fitted.frame.planes.concat(), to);
            assert!(!fitted.is_same);
        }
    }

    /// Y, Cb and Cr with as many bits cannot hold all colours of R, G and B.
    #[test]
    fn another_matrix_is_not_called_the_same() {
        let frame = || picture((16, 16), 3, 8, RGB, false);
        for codec in [Codec::V308, Codec::V410, Codec::Mjpeg] {
            let form = Form::for_codec(codec, &frame()).unwrap();
            assert!(!fitted(frame(), codec, &form, false).unwrap().is_same, "{codec:?}");
        }
        let form = Form::for_codec(Codec::Png, &frame()).unwrap();
        assert!(fitted(frame(), Codec::Png, &form, false).unwrap().is_same);
    }

    /// What a decoder shows is what the digest says, and the same as what was given if the
    /// codec loses nothing.
    #[test]
    fn each_codec_gives_back_what_it_says() {
        let sources = [
            picture((70, 34), 1, 8, ycc(1, false), false),
            picture((70, 34), 2, 10, ycc(1, false), false),
            picture((70, 34), 3, 12, ycc(6, true), false),
            picture((70, 34), 0, 8, ycc(1, true), false),
            picture((34, 17), 3, 8, RGB, false),
            picture((34, 17), 3, 8, RGB, true),
            picture((34, 17), 3, 16, RGB, true),
        ];
        let mut count = 0;
        for (source, &(name, codec)) in sources.iter().flat_map(|source| CODECS.iter().map(move |codec| (source, codec))) {
            if matches!(codec, Codec::H264 | Codec::Vp8) {
                continue;
            }
            let copy = || Native { planes: source.planes.clone(), ..*source };
            let Ok(form) = Form::for_codec(codec, source) else {
                assert!(source.planes.len() == 4 && !matches!(codec, Codec::Ffv1 | Codec::Png | Codec::Raw | Codec::V408 | Codec::Hap(HapFormat::Alpha)), "{name}");
                continue;
            };
            let size = (source.width, source.height);
            let encoder = match Encoder::new(wish(codec), form, size) {
                Ok(encoder) => encoder,
                Err(e) => panic!("{name}: {}", e.message),
            };
            let given = fitted(copy(), codec, &form, true).unwrap();
            let coded = encoder.encode(&given.frame).unwrap();
            let (width, height) = (size.0 as usize, size.1 as usize);
            let (code, depth, boxes) = encoder.entry(true).unwrap();
            let config = match codec {
                Codec::Ffv1 => Config::Ffv1(Ffv1Config { width, height, record: boxes[8..].to_vec(), color: form.color }),
                Codec::Mjpeg => Config::Single(images::Coding::Jpeg(ColorInfo::default(), 0)),
                Codec::Png => Config::Single(images::Coding::Png(ColorInfo::default())),
                _ => Config::Plain(plain_pictures::Coding::of_entry(&code, (width, height), depth, None, form.color).unwrap().unwrap()),
            };
            let shown = video::decode_alone(&config, coded.data.clone()).unwrap();
            assert_eq!(digest(&shown), coded.digest, "{name}");
            if encoder.is_exact() && codec != Codec::V408 {
                assert_eq!(digest(&shown), digest(&given.frame), "{name}");
            }
            if given.is_same && codec.is_exact() {
                assert_eq!(digest(&shown), digest(source), "{name}");
                count += 1;
            }
            count += 100;
        }
        assert_eq!(count, 7500 + 12, "the number of cases, and of those in which nothing changes");
    }

    #[test]
    fn values_for_synchronisation_are_avoided() {
        let mut frame = picture((4, 2), 2, 10, ycc(1, false), false);
        frame.planes[0][0] = 1023;
        frame.planes[1][0] = 0;
        let form = Form::for_codec(Codec::V210, &frame).unwrap();
        let fitted = fitted(frame, Codec::V210, &form, true).unwrap();
        assert_eq!((fitted.frame.planes[0][0], fitted.frame.planes[1][0], fitted.is_same), (1019, 4, false));
    }

    /// A track is transparent if one of its pictures is, and the others come without a plane.
    #[test]
    fn an_opaque_picture_of_a_transparent_track_is_opaque() {
        let form = Form::for_codec(Codec::Ffv1, &picture((8, 4), 3, 8, RGB, true)).unwrap();
        let opaque = picture((8, 4), 3, 8, RGB, false);
        let before = digest(&opaque);
        let given = fitted(opaque, Codec::Ffv1, &form, true).unwrap();
        assert_eq!(given.frame.planes[3], [255; 32]);
        assert!(given.is_same && digest(&given.frame) == before);
        let other = Form { has_opacity: false, ..form };
        assert!(fitted(picture((8, 4), 3, 8, RGB, true), Codec::Ffv1, &other, true).is_err());
        assert!(fitted(picture((8, 4), 3, 10, RGB, false), Codec::Ffv1, &form, true).is_err());
    }

    #[test]
    fn luma_is_that_of_the_other_colors() {
        let white = Native { planes: vec![vec![255]; 3], ..picture((1, 1), 3, 8, RGB, false) };
        assert_eq!(luma(&white, &ycc(1, false), true).unwrap(), [235]);
        assert_eq!(luma(&white, &ycc(1, true), true).unwrap(), [255]);
        let gray = Native { planes: vec![vec![512], vec![512], vec![512]], ..picture((1, 1), 3, 10, ycc(1, false), false) };
        assert_eq!(luma(&gray, &ycc(1, false), true).unwrap(), [128]);
    }

    #[test]
    fn what_cannot_be_kept_is_refused() {
        let fails = |codec, frame: Native| Form::for_codec(codec, &frame).unwrap_err().code;
        let hdr = ColorInfo { transfer_characteristics: Some(16), ..ycc(9, false) };
        for codec in [Codec::Mjpeg, Codec::Png, Codec::Hap(HapFormat::Q), Codec::Vp8] {
            assert_eq!(fails(codec, picture((8, 4), 1, 10, hdr, false)), "unsupported_format");
        }
        assert!(Form::for_codec(Codec::V210, &picture((8, 4), 1, 10, hdr, false)).is_ok());
        assert_eq!(fails(Codec::Ffv1, picture((8, 4), 1, 8, RGB, false)), "unsupported_color_matrix");
        let frame = picture((8, 4), 1, 8, ycc(10, false), false);
        let form = Form::for_codec(Codec::Png, &frame).unwrap();
        assert!(fitted(frame, Codec::Png, &form, true).is_err_and(|e| e.code == "unsupported_color_matrix"));
        let frame = picture((7, 4), 1, 8, ycc(1, false), false);
        assert!(Encoder::new(wish(Codec::V210), Form::for_codec(Codec::V210, &frame).unwrap(), (7, 4)).is_err());
    }
}
