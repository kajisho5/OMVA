//! What a file says about its picture apart from the pixels, and which of the formats a
//! file has.

use super::{bad, count, dpx, limit, read, Format, Image};
use crate::input::Source;
use crate::R;
use Format::*;

/// What is stated about a picture.
#[derive(Debug, Default, PartialEq)]
pub struct Facts {
    /// Whether the values are amounts of light, and not those of sRGB.
    pub is_light: bool,
    /// The width and the height of a pixel.
    pub pixel: Option<(u32, u32)>,
    /// What is not taken over.
    pub left_out: Vec<String>,
}

fn number(d: &[u8], at: usize, size: usize, little: bool) -> Option<usize> {
    let bytes = d.get(at..at.checked_add(size)?)?;
    let add = |sum: usize, byte: &u8| sum << 8 | *byte as usize;
    Some(if little { bytes.iter().rev().fold(0, add) } else { bytes.iter().fold(0, add) })
}

/// The fields of the first directory of a TIFF file: tag, type, count, and where the
/// value stands.
fn tiff_fields(d: &[u8]) -> Vec<(usize, usize, usize, usize)> {
    let little = d.starts_with(b"II");
    let get = |at, size| number(d, at, size, little).unwrap_or(0);
    let start = get(4, 4);
    let field = |at: usize| (get(at, 2), get(at + 2, 2), get(at + 4, 4), at + 8);
    (0..get(start, 2)).map(|i| field(start + 2 + 12 * i)).collect()
}

/// The attributes of an OpenEXR file: name, and where the value stands.
fn exr_attributes(d: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut found = Vec::new();
    let mut rest = d.get(8..).unwrap_or_default();
    let text = |rest: &mut &[u8]| -> Option<usize> {
        let length = rest.iter().position(|&byte| byte == 0)?;
        *rest = &rest[length + 1..];
        Some(length)
    };
    while !rest.starts_with(&[0]) {
        let whole = rest;
        let (Some(length), Some(_)) = (text(&mut rest), text(&mut rest)) else { break };
        let Some((value, behind)) = number(rest, 0, 4, true).and_then(|size| rest.get(4..)?.split_at_checked(size)) else { break };
        found.push((&whole[..length], value));
        rest = behind;
    }
    found
}

/// Two lengths with a small ratio, unless they are equal.
fn shape(across: f64, down: f64) -> Option<(u32, u32)> {
    let ratio = across / down;
    if !(0.01..=100.0).contains(&ratio) || (ratio - 1.0).abs() < 0.001 {
        return None;
    }
    let (mut best, mut error) = ((1, 1), f64::INFINITY);
    for down in 1..=1000 {
        let across = (ratio * down as f64).round().max(1.0);
        let off = (across / down as f64 - ratio).abs();
        if off < error * 0.999 {
            (best, error) = ((across as u32, down), off);
        }
    }
    Some(best)
}

fn real(d: &[u8], at: usize, little: bool) -> Option<f32> {
    Some(f32::from_bits(number(d, at, 4, little)? as u32)).filter(|value| value.is_finite() && *value > 0.0)
}

/// The picture in the file `d` as it is shown, with colours that are not multiplied by
/// their opacity, and what the file says about it.
pub fn open(format: Format, d: &[u8]) -> R<(Image, Facts)> {
    let mut image = read(format, d)?;
    let mut missing = Vec::new();
    if format == Exr {
        exr_as_shown(d, &mut image, &mut missing)?;
    }
    let mut facts = Facts::of(format, d, &image)?;
    facts.left_out.append(&mut missing);
    Ok((image, facts))
}

/// Technical Introduction to OpenEXR: colours are multiplied by the opacity, and the display
/// window is what is to be seen, wherever the samples are.
fn exr_as_shown(d: &[u8], image: &mut Image, missing: &mut Vec<String>) -> R<()> {
    let attributes = exr_attributes(d);
    let value = |name: &[u8]| attributes.iter().find(|attribute| attribute.0 == name).map(|attribute| attribute.1);
    let mut has_light = false;
    for pixel in image.pixels.iter_mut().filter(|pixel| pixel[3] != 1.0) {
        match pixel[3] {
            opacity if opacity > 0.0 => pixel[..3].iter_mut().for_each(|value| *value /= opacity),
            _ => has_light |= pixel[..3] != [0.0; 3],
        }
    }
    if has_light {
        missing.push("light of pixels that are fully transparent".to_string());
    }
    let window = |name: &[u8]| {
        let side = |at: usize| value(name).and_then(|d| number(d, at, 4, true)).map(|side| i64::from(side as u32 as i32));
        Some([side(0)?, side(4)?, side(8)?, side(12)?])
    };
    let (Some(data), Some(shown)) = (window(b"dataWindow"), window(b"displayWindow")) else { return Err(bad("an OpenEXR picture without its windows")) };
    if data == shown {
        return Ok(());
    }
    let (width, height) = ((shown[2] - shown[0] + 1) as usize, (shown[3] - shown[1] + 1) as usize);
    // A list of names, each with 16 bytes behind it.
    let mut channels = value(b"channels").unwrap_or_default();
    let mut has_opacity = false;
    while let Some(end) = channels.iter().position(|&byte| byte == 0).filter(|&end| end > 0) {
        has_opacity |= &channels[..end] == b"A";
        channels = channels.get(end + 17..).unwrap_or_default();
    }
    let empty = [0.0, 0.0, 0.0, if has_opacity { 0.0 } else { 1.0 }];
    let mut pixels = vec![empty; count(width, height)?];
    for (row, samples) in (data[1]..).zip(image.pixels.chunks_exact(image.width)) {
        for (column, &pixel) in (data[0]..).zip(samples) {
            if (shown[0]..=shown[2]).contains(&column) && (shown[1]..=shown[3]).contains(&row) {
                pixels[(row - shown[1]) as usize * width + (column - shown[0]) as usize] = pixel;
            }
        }
    }
    if data[0] < shown[0] || data[1] < shown[1] || data[2] > shown[2] || data[3] > shown[3] {
        missing.push("pixels outside of the display window".to_string());
    }
    *image = Image { width, height, pixels };
    Ok(())
}

impl Facts {
    /// What the file `d` says, whose picture is `image`.
    fn of(format: Format, d: &[u8], image: &Image) -> R<Facts> {
        let mut facts = Facts::default();
        let mut without = |what: &str| facts.left_out.push(what.to_string());
        let is_float = match format {
            Tiff => tiff_fields(d).iter().filter(|field| field.0 == 339).any(|&(_, _, count, at)| {
                let little = d.starts_with(b"II");
                // More than two numbers stand elsewhere.
                let at = if count > 2 { number(d, at, 4, little) } else { Some(at) };
                at.and_then(|at| number(d, at, 2, little)) == Some(3)
            }),
            // DXGI_FORMAT_R32G32B32A32_FLOAT
            Dds => d.get(84..88) == Some(b"DX10") && number(d, 128, 4, true) == Some(2),
            Dpx => d.get(803) == Some(&32) && !dpx::is_magick(d) && d.get(801) != Some(&2),
            Psd => number(d, 22, 2, false) == Some(32),
            Pfm => true,
            _ => false,
        };
        if is_float {
            without("whether the real numbers of the picture are amounts of light, which the file does not say; they are taken for values of sRGB");
        }
        match format {
            // Technical Introduction to OpenEXR, "Scene-Referred Images".
            Exr => {
                facts.is_light = true;
                for (name, value) in exr_attributes(d) {
                    match name {
                        b"pixelAspectRatio" => facts.pixel = real(value, 0, true).and_then(|ratio| shape(ratio as f64, 1.0)),
                        b"chromaticities" => facts.left_out.push("chromaticities".to_string()),
                        _ => {}
                    }
                }
            }
            // "Radiance File Formats": the header ends with an empty line.
            Hdr => {
                facts.is_light = true;
                let end = d.windows(2).position(|two| two == b"\n\n").unwrap_or(0);
                for line in d[..end].split(|&byte| byte == b'\n') {
                    let Some((name, value)) = std::str::from_utf8(line).ok().and_then(|line| line.split_once('=')) else { continue };
                    let numbers: Vec<f64> = value.split_whitespace().filter_map(|number| number.parse().ok()).collect();
                    let is_usual = match name.trim() {
                        "EXPOSURE" | "COLORCORR" => numbers.iter().all(|&number| number == 1.0),
                        "PRIMARIES" => numbers.iter().zip([0.64, 0.33, 0.3, 0.6, 0.15, 0.06, 0.3127, 0.329]).all(|(number, usual)| (number - usual).abs() < 0.001),
                        // The height of a pixel for a width of 1.
                        "PIXASPECT" => {
                            facts.pixel = numbers.first().and_then(|&down| shape(1.0, down));
                            true
                        }
                        _ => true,
                    };
                    if !is_usual {
                        facts.left_out.push(name.trim().to_string());
                    }
                }
            }
            // SMPTE 268M: the transfer characteristic of the first element.
            Dpx => {
                match d.get(801) {
                    Some(1 | 3) => return Err(limit("the values of the DPX picture are logarithms of light (printing density or film), which are not converted")),
                    Some(11 | 12) => return Err(limit("the DPX picture states depths and no colours")),
                    Some(2) => facts.is_light = true,
                    _ => {}
                }
                if d.get(803) == Some(&32) && dpx::is_magick(d) {
                    facts.left_out.push("whether the samples are real numbers; they are taken for whole ones, which ImageMagick writes unless it is told otherwise".to_string());
                }
                let little = d.starts_with(b"XPDS");
                let side = |at| number(d, at, 4, little).filter(|&size| size > 0 && size < 1 << 24);
                facts.pixel = side(1628).zip(side(1632)).and_then(|(across, down)| shape(across as f64, down as f64));
            }
            // "The Quite OK Image Format", colorspace: 1 says that all channels are linear.
            Qoi => facts.is_light = d.get(13) == Some(&1),
            Tga if d.get(17).is_some_and(|flags| flags & 15 == 0) && (d.get(16) == Some(&32) || d.get(1) == Some(&1) && d.get(7) == Some(&32)) => {
                facts.left_out.push("the fourth byte of the colours, which the header does not call an opacity".to_string());
            }
            Tiff => {
                let little = d.starts_with(b"II");
                let mut density = [None; 2];
                for (tag, _, _, at) in tiff_fields(d) {
                    match tag {
                        282 | 283 => {
                            let parts = number(d, at, 4, little).and_then(|at| Some((number(d, at, 4, little)?, number(d, at + 4, 4, little)?)));
                            density[tag - 282] = parts.filter(|&(above, below)| above > 0 && below > 0).map(|(above, below)| above as f64 / below as f64);
                        }
                        34675 => facts.left_out.push("ICC profile".to_string()),
                        _ => {}
                    }
                }
                // More pixels for the same length are narrower ones.
                facts.pixel = density[0].zip(density[1]).and_then(|(across, down)| shape(down, across));
            }
            Bmp if d.get(70..74).is_some_and(|kind| matches!(kind, b"DEBM" | b"KNIL")) && number(d, 14, 4, true) == Some(124) => {
                facts.left_out.push("ICC profile".to_string());
            }
            Psd => {
                let colors = number(d, 26, 4, false).unwrap_or(0) + 30;
                let resources = number(d, colors, 4, false).unwrap_or(0) + colors + 4;
                if number(d, resources, 4, false).is_some_and(|size| size > 0) {
                    facts.left_out.push("layers (the picture that they make together is taken)".to_string());
                }
                let used = if number(d, 24, 2, false) == Some(3) { 3 } else { 1 };
                if number(d, 12, 2, false).is_some_and(|channels| channels > used) {
                    let is_opacity = number(d, resources, 4, false) != Some(0) && d.get(resources + 8).is_some_and(|byte| byte >> 7 == 1);
                    if !is_opacity {
                        facts.left_out.push("a further channel, such as a saved selection".to_string());
                    } else if image.pixels.iter().any(|pixel| pixel[3] > 0.0 && pixel[3] < 1.0) {
                        facts.left_out.push("whether the colours of half transparent pixels are mixed with white already, which the file does not say; they are taken as they are".to_string());
                    }
                }
                let block = d.get(colors + 4..resources).unwrap_or_default();
                if block.windows(6).any(|six| six == b"8BIM\x04\x0F") {
                    facts.left_out.push("ICC profile".to_string());
                }
            }
            Dds if number(d, 28, 4, true).is_some_and(|count| count > 1) => {
                facts.left_out.push("smaller copies of the picture".to_string());
            }
            Ico if number(d, 4, 2, true).is_some_and(|count| count > 1) => {
                facts.left_out.push("the smaller pictures of the icon".to_string());
            }
            _ => {}
        }
        let outside = |value: f32| !(0.0..=1.0).contains(&value);
        if image.pixels.iter().any(|pixel| pixel[..3].iter().any(|&value| outside(value))) {
            let most = image.pixels.iter().flat_map(|pixel| &pixel[..3]).fold(0f32, |most, &value| most.max(value));
            facts.left_out.push(format!("values outside of those of a screen, 0 to 1, for which these count; the largest is {most:.3}"));
        }
        Ok(facts)
    }
}

/// Whether the markers of a JPEG file lead to one of JPEG-LS (ITU-T T.87, C.2.2).
fn is_jpegls<S: Source + ?Sized>(source: &S) -> R<bool> {
    let mut at = 2;
    for _ in 0..100 {
        let d = source.bytes(at, 4)?;
        match d[..] {
            [0xFF, 0xF7, ..] => return Ok(true),
            [0xFF, 0xFF, ..] => at += 1,
            // Tables, comments and the data of applications.
            [0xFF, 0xC4 | 0xDB | 0xDD | 0xE0..=0xEF | 0xF8 | 0xFE, high, low] => at += 2 + u64::from(u16::from_be_bytes([high, low])),
            _ => return Ok(false),
        }
    }
    Ok(false)
}

/// Whether this is the header of a TGA file. They need not have a signature, so every
/// field has to make sense, and a picture that is not compressed has to end where the
/// file does, or where the areas that only newer files have begin.
fn is_tga<S: Source + ?Sized>(source: &S, h: &[u8]) -> R<bool> {
    let Some(h) = h.get(..18) else { return Ok(false) };
    let short = |at: usize| u64::from(u16::from_le_bytes([h[at], h[at + 1]]));
    let has_colors = h[1] == 1;
    let fits = match h[2] {
        1 | 9 => has_colors && matches!(h[16], 8 | 16) && matches!(h[7], 15 | 16 | 24 | 32),
        2 | 10 => !has_colors && matches!(h[16], 15 | 16 | 24 | 32),
        3 | 11 => !has_colors && matches!(h[16], 8 | 16),
        _ => false,
    };
    if !fits || h[1] > 1 || h[17] & 0xC0 != 0 || short(12) == 0 || short(14) == 0 || !has_colors && h[3..8] != [0; 5] {
        return Ok(false);
    }
    let length = source.length();
    if length >= 44 && source.bytes(length - 18, 18)? == b"TRUEVISION-XFILE.\0" {
        return Ok(true);
    }
    let colors = if has_colors { short(5) * u64::from(h[7]).div_ceil(8) } else { 0 };
    let pixels = short(12) * short(14);
    let start = 18 + u64::from(h[0]) + colors;
    Ok(match h[2] {
        1..=3 => length == start + pixels * u64::from(h[16]).div_ceil(8),
        // A packet has at most 128 pixels, and no pixel more than five bytes.
        _ => length > start + pixels / 128 && length <= start + pixels * 5,
    })
}

/// The format of `source`, if it is one of these.
pub fn recognize<S: Source + ?Sized>(source: &S) -> R<Option<Format>> {
    let d = source.bytes(0, 1024)?;
    let length = source.length();
    let starts = |signature: &[u8]| d.starts_with(signature);
    let is_separated = d.get(2).is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'#');
    let text = || d.iter().all(|&byte| byte.is_ascii_graphic() || byte.is_ascii_whitespace() || byte >= 128);
    let has = |words: &[u8]| d.windows(words.len()).any(|some| some == words);
    Ok(Some(match &d[..] {
        [b'B', b'M', ..] if matches!(number(&d, 14, 4, true), Some(12 | 40 | 52 | 56 | 64 | 108 | 124)) => Bmp,
        _ if starts(b"II\x2A\0") || starts(b"MM\0\x2A") => Tiff,
        [b'P', b'1' | b'4', ..] if is_separated => Pbm,
        [b'P', b'2' | b'5', ..] if is_separated => Pgm,
        [b'P', b'3' | b'6', ..] if is_separated => Ppm,
        _ if starts(b"P7\n") => Pam,
        [b'P', b'F' | b'f', ..] if is_separated => Pfm,
        _ if starts(b"qoif") => Qoi,
        _ if starts(b"#?RADIANCE\n") || starts(b"#?RGBE\n") => Hdr,
        _ if starts(b"SDPX") || starts(b"XPDS") => Dpx,
        _ if starts(&[0x76, 0x2F, 0x31, 0x01]) => Exr,
        _ if starts(b"DDS \x7C\0\0\0") => Dds,
        [10, 0 | 2..=5, 0 | 1, 1 | 2 | 4 | 8, ..] if d.get(64) == Some(&0) => Pcx,
        _ if starts(&[1, 0xDA]) && matches!(d.get(2..4), Some([0 | 1, 1 | 2])) => Sgi,
        _ if starts(b"8BPS\0\x01") => Psd,
        _ if starts(&[0xFF, 0xD8, 0xFF]) && is_jpegls(source)? => JpegLs,
        [0, 0, 1, 0, count, high, ..] if (*count, *high) != (0, 0) && d.get(9) == Some(&0) && {
            let end = number(&d, 18, 4, true).unwrap_or(0) + number(&d, 14, 4, true).unwrap_or(0);
            end > 22 && end as u64 <= length
        } => Ico,
        _ if starts(b"/* XPM */") => Xpm,
        _ if text() && has(b"#define ") && has(b"_width ") && has(b"_height ") => Xbm,
        _ if is_tga(source, &d)? => Tga,
        _ => return Ok(None),
    }))
}

impl Format {
    /// The name of the codec and of the format, and the one for people.
    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Bmp => ("bmp", "BMP"),
            Tiff => ("tiff", "TIFF"),
            Tga => ("targa", "TGA"),
            Pbm => ("pbm", "PBM"),
            Pgm => ("pgm", "PGM"),
            Ppm => ("ppm", "PPM"),
            Pam => ("pam", "PAM"),
            Pfm => ("pfm", "PFM"),
            Qoi => ("qoi", "QOI"),
            Hdr => ("hdr", "Radiance HDR"),
            Dpx => ("dpx", "DPX"),
            Exr => ("exr", "OpenEXR"),
            Dds => ("dds", "DDS"),
            Pcx => ("pcx", "PCX"),
            Sgi => ("sgi", "SGI"),
            Psd => ("psd", "PSD"),
            JpegLs => ("jpegls", "JPEG-LS"),
            Ico => ("ico", "ICO"),
            Xbm => ("xbm", "XBM"),
            Xpm => ("xpm", "XPM"),
        }
    }

    pub const ALL: [Format; 20] = [Bmp, Tiff, Tga, Pbm, Pgm, Ppm, Pam, Pfm, Qoi, Hdr, Dpx, Exr, Dds, Pcx, Sgi, Psd, JpegLs, Ico, Xbm, Xpm];

    pub fn named(name: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|format| format.names().0 == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;

    fn format_of(d: &[u8]) -> Option<Format> {
        recognize(&Input::from(d.to_vec())).unwrap()
    }

    #[test]
    fn headers_decide() {
        let mut tga = [&[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 0, 24, 0][..], &[7; 6]].concat();
        assert_eq!(format_of(&tga), Some(Tga));
        // Without a signature, a byte too many is a file of something else.
        tga.push(0);
        assert_eq!(format_of(&tga), None);
        assert_eq!(format_of(&[0xFF, 0xD8, 0xFF, 0xFE, 0, 3, 65, 0xFF, 0xF7, 0, 11]), Some(JpegLs));
        assert_eq!(format_of(&[0xFF, 0xD8, 0xFF, 0xFE, 0, 3, 65, 0xFF, 0xC0, 0, 11]), None);
        assert_eq!(format_of(b"BMW is a name"), None);
        assert_eq!(format_of(b"P6 is a name, too"), Some(Ppm));
        assert_eq!(format_of(b"#define a_width 8\n#define a_height 1\nstatic char a_bits[] = { 1 };"), Some(Xbm));
        assert_eq!(format_of(b"#define a_width 8\nint main() {}"), None);
        for d in [&b""[..], b"P", b"BM", b"\0\0\x01\0", &[0; 18], &[0; 1000]] {
            assert_eq!(format_of(d), None, "{d:?}");
        }
    }

    #[test]
    fn shapes_of_pixels() {
        assert_eq!(shape(1.0, 1.0), None);
        assert_eq!(shape(72.0, 144.0), Some((1, 2)));
        assert_eq!(shape(1.0, 0.0), None);
        assert_eq!(shape(f64::NAN, 1.0), None);
    }
}
