use omva::decimal::{fixed6, parse_dec, Dec};
use omva::input::Input;
use omva::movie::Movie;
use omva::mux::compose;
use omva::output::{differs_from, is_free, Temporary};
use omva::probe::picture::{shown as shown_as, Turn};
use omva::probe::Value;
use omva::reshape::Orientation;
use omva::{csv_escape, h264, jpeg, jpeg2000, json_escape, picture, png, unsupported, video, webp, xml_escape, PErr, R};

#[path = "component.rs"]
mod component;

fn mismatch(message: &str) -> PErr {
    PErr::new("verification_failed", "mismatch", message)
}

struct Args {
    format: String,
    time: Dec,
    track: u64,
    overwrite: bool,
    quality: Option<u8>,
    input: String,
    output: String,
}

fn parse_args(args: &[String]) -> Result<Args, ()> {
    let mut format = "json".to_string();
    let mut time = Dec::whole(0);
    let mut track: u64 = 1;
    let mut overwrite = false;
    let mut quality = None;
    let mut output: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--overwrite" {
            overwrite = true;
            i += 1;
            continue;
        }
        if let Some(rest) = a.strip_prefix("--overwrite=") {
            let _ = rest;
            overwrite = true;
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            let (name, inline_val) = match a.find('=') {
                Some(p) => (&a[..p], Some(a[p+1..].to_string())),
                None => (a.as_str(), None),
            };
            let value = if let Some(v) = inline_val {
                Some(v)
            } else {
                if i + 1 >= args.len() { return Err(()); }
                i += 1;
                Some(args[i].clone())
            };
            let value = value.unwrap();
            match name {
                "--format" => {
                    if value != "json" && value != "xml" && value != "csv" { return Err(()); }
                    format = value;
                }
                "--time" => {
                    time = parse_dec(&value).ok_or(())?;
                }
                "--track" => {
                    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return Err(()); }
                    let v: u64 = value.parse().map_err(|_| ())?;
                    if v == 0 { return Err(()); }
                    track = v;
                }
                "--quality" => {
                    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return Err(()); }
                    quality = Some(value.parse().ok().filter(|q| (1..=100).contains(q)).ok_or(())?);
                }
                "--output" => {
                    output = Some(value);
                }
                _ => return Err(()),
            }
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(());
        } else {
            positional.push(a.clone());
            i += 1;
        }
    }
    if positional.len() != 1 { return Err(()); }
    let output = match output { Some(o) => o, None => return Err(()) };
    Ok(Args {
        format,
        time,
        track,
        overwrite,
        quality,
        input: positional[0].clone(),
        output,
    })
}

fn run(args: &Args) -> R<String> {
    if args.time.is_negative() {
        return Err(PErr::new("invalid_argument", "invalid_range", "the time is negative"));
    }
    let input = Input::open(&args.input)?;
    differs_from(&args.output, &[&args.input])?;
    let format = Format::of(&args.output)?;
    if args.quality.is_some() && format != Format::Jpeg {
        let message = format!("a {} picture that is written here loses nothing, and has no quality to choose", format.names().1);
        return Err(PErr::new("invalid_argument", "invalid_range", message));
    }
    if !args.overwrite {
        is_free(&args.output)?;
    }

    // The picture that the movie shows at the requested time (spec §3, §4).
    let (movie, index) = picture::open_any(input, args.track)?;
    let track = &movie.tracks[index];
    let line = picture::timeline(&movie, index)?;
    let shown = line.picture_at(&args.time).ok_or_else(picture::nothing_shown)?;
    let config = picture::configuration(&movie, track, shown.sample)?;
    let samples = picture::samples_for(&movie, track, shown.sample, picture::Units::of(&config)?)?;
    let units = samples.iter().map(|(_, sample)| picture::access_unit(&movie, sample));
    let (backend_id, frame) = video::decode_last(&config, units, track.timescale)?;
    let wanted = track.samples.range(shown.sample..shown.sample + 1).next().map_or(0, |sample| sample.composition());
    if frame.source_index as usize != samples.len() - 1 || frame.pts != wanted {
        return Err(mismatch("the backend returned another picture than the requested one"));
    }

    let w = frame.width as usize;
    let h = frame.height as usize;

    let colors = Colors::of(&frame.color)?;
    if colors.is_rgb && frame.places != (1, 1) {
        return Err(unsupported("unsupported_color_matrix", "the pictures are R, G and B, but have not all of them for each pixel"));
    }
    let stated = movie.describe(index, track.samples.range(shown.sample..shown.sample + 1).next().map_or(0, |sample| sample.entry as usize))?;
    let (display, turn) = shown_as((frame.width, frame.height), stated.pixel, movie.display(index));
    let orientation = orientation(&movie, index, turn)?;
    let (pixels, channels) = pixels_of(&frame, &colors);
    let ((w, h), pixels) = upright(pixels, channels, (w, h), orientation);
    let content = match format {
        Format::Jpeg | Format::Jp2 if channels > 3 => {
            let message = format!("the picture is transparent in parts, which {} has no place for here; write a PNG or a WebP", format.names().1);
            return Err(unsupported("unsupported_output", &message));
        }
        Format::Jpeg => {
            let places = orientation.size(frame.places);
            Content::Jpeg { planes: jpeg_planes(&pixels, (w, h), (places.0 as usize, places.1 as usize)), quality: args.quality.unwrap_or(90) }
        }
        _ => Content::Lossless { format, size: (w, h), channels, pixels },
    };
    let bytes = content.encoded()?;

    // The output path is not touched until the file has been checked (spec 0.2
    // §2.4 / §9).
    let temporary = Temporary::containing(&args.output, &bytes)?;
    let (size, rows) = content.verify(&temporary.path, &bytes).ok_or_else(|| mismatch("output verification failed"))?;
    temporary.put_in_place(&args.output, args.overwrite)?;

    let rate = line.clock().rate;
    let report = Report {
        track_index: index,
        codec_name: config.codec_name().to_string(),
        backend_id,
        requested_time: args.time.fixed6(),
        actual_time: fixed6(shown.start, rate),
        sample_index: shown.sample,
        width: w,
        height: h,
        output_size: bytes.len(),
        // A file with a single picture shows it without an end.
        end_time: (!movie.is_still()).then(|| fixed6(shown.end, rate)),
        is_interlaced: frame.is_interlaced,
        output_format: format.names().0,
        turn: turn.unwrap_or(Turn { rotation: 0.0, mirrored: false }),
        display,
        is_transparent: channels > 3,
        left_out: movie.foreign.as_ref().map_or_else(Vec::new, |foreign| foreign.lost()),
        // Each of them failed above if it is not right.
        checks: [
            ("picture_composition_time", wanted, frame.pts),
            ("output_size", bytes.len() as i64, size as i64),
            ("output_rows", h as i64, rows as i64),
        ],
    };

    Ok(match args.format.as_str() {
        "json" => report.to_json(),
        "xml" => report.to_xml(),
        _ => report.to_csv(),
    })
}

struct Report {
    track_index: usize,
    codec_name: String,
    backend_id: String,
    requested_time: String,
    actual_time: String,
    sample_index: usize,
    width: usize,
    height: usize,
    output_size: usize,
    end_time: Option<String>,
    is_interlaced: bool,
    output_format: &'static str,
    /// What was done with the stored picture.
    turn: Turn,
    /// The size in square pixels.
    display: (u32, u32),
    is_transparent: bool,
    /// What the file states and the written picture does not show.
    left_out: Vec<String>,
    /// The name, what was expected, and what was found.
    checks: [(&'static str, i64, i64); 3],
}

impl Report {
    /// The fields in the order of every format (spec §8). Texts pass through
    /// `text` and lists through `list`; numbers are written as they are.
    fn fields(&self, text: fn(&str) -> String, list: fn(&Value) -> String) -> [(&'static str, Option<String>); 18] {
        [
            ("track_index", Some(self.track_index.to_string())),
            ("codec_name", Some(text(&self.codec_name))),
            ("backend_id", Some(text(&self.backend_id))),
            ("requested_time", Some(self.requested_time.clone())),
            ("actual_time", Some(self.actual_time.clone())),
            ("sample_index", Some(self.sample_index.to_string())),
            ("width", Some(self.width.to_string())),
            ("height", Some(self.height.to_string())),
            ("output_size", Some(self.output_size.to_string())),
            ("end_time", self.end_time.clone()),
            ("is_interlaced", Some(self.is_interlaced.to_string())),
            ("output_format", Some(text(self.output_format))),
            ("rotation", Some(self.turn.rotation.to_string())),
            ("mirrored", Some(self.turn.mirrored.to_string())),
            ("display_width", Some(self.display.0.to_string())),
            ("display_height", Some(self.display.1.to_string())),
            ("is_transparent", Some(self.is_transparent.to_string())),
            ("left_out", (!self.left_out.is_empty()).then(|| list(&Value::List(self.left_out.clone())))),
        ]
    }

    fn to_json(&self) -> String {
        let fields = self.fields(|s| format!("\"{}\"", json_escape(s)), Value::json);
        let lines: Vec<String> = fields.into_iter().filter_map(|(name, value)| Some(format!("    \"{name}\": {}", value?))).collect();
        let checks = self.checks.map(|(name, expected, actual)| {
            format!("    {{ \"name\": \"{name}\", \"expected\": \"{expected}\", \"actual\": \"{actual}\", \"ok\": true }}")
        });
        let checks = format!("\"verified\": true,\n  \"checks\": [\n{}\n  ]", checks.join(",\n"));
        format!("{{\n  \"frame\": {{\n{}\n  }},\n  {checks}\n}}\n", lines.join(",\n"))
    }

    fn to_xml(&self) -> String {
        let attributes: Vec<String> = self.fields(xml_escape, |list| xml_escape(&list.plain())).into_iter().filter_map(|(name, value)| Some(format!("{name}=\"{}\"", value?))).collect();
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        let checks = self.checks.map(|(name, expected, actual)| {
            format!("<check name=\"{name}\" expected=\"{expected}\" actual=\"{actual}\" ok=\"true\"/>")
        });
        format!("{head}<omva verified=\"true\"><frame {} /><checks>{}</checks></omva>\n", attributes.join(" "), checks.concat())
    }

    fn to_csv(&self) -> String {
        let checks = self.checks.map(|(name, expected, actual)| format!("check,{name},{expected},{actual},true\n"));
        format!("frame,{}\n{}verified,true\n", self.fields(csv_escape, |list| csv_escape(&list.plain())).map(|(_, value)| value.unwrap_or_default()).join(","), checks.concat())
    }
}

/// How the samples of a picture become R, G and B (spec §6), in 256ths.
struct Colors {
    black: i32,
    luma: i32,
    /// Cr in R, Cb and Cr in G, and Cb in B.
    chroma: [i32; 4],
    /// The planes are G, B and R (matrix 0 of Rec. ITU-T H.273).
    is_rgb: bool,
}

impl Colors {
    fn of(color: &h264::ColorInfo) -> R<Colors> {
        // PQ and HLG of Rec. ITU-R BT.2100. Nothing in the written file would say so, and it
        // would be shown with wrong colours.
        if matches!(color.transfer_characteristics, Some(16 | 18)) {
            return Err(unsupported("unsupported_format", "the picture has a high dynamic range (PQ or HLG), which is not converted yet"));
        }
        let is_709 = match color.matrix_coefficients {
            Some(0 | 1) => true,
            None | Some(2) | Some(5) | Some(6) => false,
            _ => return Err(PErr::new("unsupported_format", "unsupported_color_matrix", "unsupported matrix")),
        };
        let (black, luma) = if color.full_range { (0, 256) } else { (16, 298) };
        let chroma = match (color.full_range, is_709) {
            (false, false) => [409, -100, -208, 516],
            (false, true) => [459, -55, -136, 541],
            (true, false) => [359, -88, -183, 454],
            (true, true) => [403, -48, -120, 475],
        };
        Ok(Colors { black, luma, chroma, is_rgb: color.matrix_coefficients == Some(0) })
    }

    /// 16 pixels next to each other. No product exceeds 541 * 255, so that
    /// nothing wraps around; written this way, the compiler works on several
    /// pixels at once. There are 8 or 16 samples of each colour for them.
    #[inline(always)]
    fn pixels<const N: usize>(&self, y: &[u8; 16], cb: &[u8; N], cr: &[u8; N]) -> [u8; 48] {
        let [cr_in_r, cb_in_g, cr_in_g, cb_in_b] = self.chroma;
        let mut rgb = [[0u8; 16]; 3];
        let mut added = [[0i32; 16]; 3];
        for i in 0..N {
            let (cb, cr) = ((cb[i] as i32).wrapping_sub(128), (cr[i] as i32).wrapping_sub(128));
            let r = cr_in_r.wrapping_mul(cr).wrapping_add(128);
            let g = cb_in_g.wrapping_mul(cb).wrapping_add(cr_in_g.wrapping_mul(cr)).wrapping_add(128);
            let b = cb_in_b.wrapping_mul(cb).wrapping_add(128);
            for (row, value) in added.iter_mut().zip([r, g, b]) {
                row[16 / N * i..][..16 / N].fill(value);
            }
        }
        for (row, added) in rgb.iter_mut().zip(&added) {
            for i in 0..16 {
                let luma = self.luma.wrapping_mul((y[i] as i32).wrapping_sub(self.black));
                row[i] = (luma.wrapping_add(added[i]) >> 8).clamp(0, 255) as u8;
            }
        }
        let mut out = [0u8; 48];
        for (i, pixel) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *pixel = [rgb[0][i & 15], rgb[1][i & 15], rgb[2][i & 15]];
        }
        out
    }
}

/// R, G and B of each pixel, and how opaque it is if the picture is transparent in parts. With
/// the number of values for a pixel.
fn pixels_of(frame: &h264::DecodedFrame, colors: &Colors) -> (Vec<u8>, usize) {
    let rgb = rows_of(frame, colors);
    let Some(alpha) = &frame.alpha else { return (rgb, 3) };
    let pixels = rgb.as_chunks::<3>().0.iter().zip(alpha).flat_map(|(&[r, g, b], &a)| [r, g, b, a]);
    (pixels.collect(), 4)
}

/// R, G and B of each pixel, row by row.
fn rows_of(frame: &h264::DecodedFrame, colors: &Colors) -> Vec<u8> {
    /// The samples from `at` on. Behind the end, zeros follow.
    fn some<const N: usize>(row: &[u8], at: usize) -> [u8; N] {
        let rest = &row[at.min(row.len())..];
        rest.first_chunk().copied().unwrap_or_else(|| {
            let mut samples = [0; N];
            samples[..rest.len()].copy_from_slice(rest);
            samples
        })
    }
    let (width, height) = (frame.width as usize, frame.height as usize);
    let (across, down) = (frame.places.0 as usize, frame.places.1 as usize);
    let row_of = |plane: usize, y: usize, width: usize| {
        let plane = &frame.planes[plane];
        let begin = y * plane.stride as usize;
        &plane.data[begin..begin + width]
    };
    let mut rows = vec![0u8; height * width * 3];
    for (y, row) in rows.chunks_exact_mut(width * 3).enumerate() {
        let luma = row_of(0, y, width);
        // The rows of colour belong to the two fields in turn, like those of luma.
        let of_field = 2 * (y / 4) + y % 2;
        let at = match frame.is_interlaced {
            _ if down == 1 => y,
            true if of_field < height.div_ceil(2) => of_field,
            true => of_field.saturating_sub(2).min(height.div_ceil(2) - 1),
            false => y / 2,
        };
        let (cb, cr) = (row_of(1, at, width.div_ceil(across)), row_of(2, at, width.div_ceil(across)));
        if colors.is_rgb {
            let value = |sample: u8| ((colors.luma * (sample as i32 - colors.black) + 128) >> 8).clamp(0, 255) as u8;
            for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *pixel = [value(cr[x / across]), value(luma[x]), value(cb[x / across])];
            }
            continue;
        }
        for (i, pixels) in row.chunks_mut(48).enumerate() {
            let rgb = match across {
                1 => colors.pixels::<16>(&some(luma, 16 * i), &some(cb, 16 * i), &some(cr, 16 * i)),
                _ => colors.pixels::<8>(&some(luma, 16 * i), &some(cb, 8 * i), &some(cr, 8 * i)),
            };
            pixels.copy_from_slice(&rgb[..pixels.len()]);
        }
    }
    rows
}

/// The size and the pixels as they are shown.
fn upright(pixels: Vec<u8>, channels: usize, size: (usize, usize), orientation: Orientation) -> ((usize, usize), Vec<u8>) {
    fn turned<const N: usize>(pixels: &[u8], width: usize, orientation: Orientation) -> Vec<u8> {
        orientation.apply(pixels.as_chunks::<N>().0.to_vec(), width).into_flattened()
    }
    let pixels = match channels {
        _ if orientation == Orientation::UPRIGHT => pixels,
        3 => turned::<3>(&pixels, size.0, orientation),
        _ => turned::<4>(&pixels, size.0, orientation),
    };
    (orientation.size(size), pixels)
}

/// The planes of a JPEG picture from R, G and B (ITU-T T.871, §7), with one sample of each
/// colour for `places` pixels, which is their mean.
fn jpeg_planes(rgb: &[u8], (width, height): (usize, usize), (across, down): (usize, usize)) -> jpeg::Image {
    let (rows, size) = (rgb.as_chunks::<3>().0, (width.div_ceil(across), height.div_ceil(down)));
    let weighed = |weights: [i64; 3], [r, g, b]: [i64; 3]| weights[0] * r + weights[1] * g + weights[2] * b;
    // In 65536ths.
    let luma = rows.iter().map(|pixel| ((weighed([19595, 38470, 7471], pixel.map(i64::from)) + (1 << 15)) >> 16) as u8).collect();
    let mut blue = Vec::with_capacity(size.0 * size.1);
    let mut red = Vec::with_capacity(size.0 * size.1);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (mut sums, mut count) = ([0; 3], 0);
            for row in rows[y * down * width..].chunks(width).take(down) {
                for pixel in row[x * across..].iter().take(across) {
                    for (sum, &value) in sums.iter_mut().zip(pixel) {
                        *sum += value as i64;
                    }
                    count += 1;
                }
            }
            let value = |weights| ((weighed(weights, sums) + count * ((128 << 16) + (1 << 15))).div_euclid(count << 16)).clamp(0, 255) as u8;
            blue.push(value([-11059, -21709, 32768]));
            red.push(value([32768, -27439, -5329]));
        }
    }
    let plane = |h, v, data| jpeg::Plane { h, v, data };
    jpeg::Image { width, height, planes: vec![plane(across, down, luma), plane(1, 1, blue), plane(1, 1, red)] }
}

/// Whether the samples of `found` are as close to those of `wanted` as this quality promises.
fn is_close(found: &jpeg::Image, wanted: &jpeg::Image, quality: u8) -> bool {
    let (width, height, places) = (wanted.width, wanted.height, (wanted.planes[0].h, wanted.planes[0].v));
    let limits = jpeg::largest_error(quality);
    (found.width, found.height, found.planes.len()) == (width, height, 3)
        && found.planes.iter().zip(&wanted.planes).enumerate().all(|(i, (found, wanted))| {
            let (across, down) = if i == 0 { (1, 1) } else { places };
            // The promise is one about whole blocks.
            let samples = width.div_ceil(across).next_multiple_of(8) * height.div_ceil(down).next_multiple_of(8);
            let error: u64 = found.data.iter().zip(&wanted.data).map(|(&a, &b)| (a.abs_diff(b) as u64).pow(2)).sum();
            found.data.len() == wanted.data.len() && error as f64 <= limits[i.min(1)] * samples as f64
        })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    Png,
    Jpeg,
    Webp,
    Jp2,
}

/// What a file is made of.
enum Content {
    /// Pixels with the channels R, G and B, or R, G, B and A.
    Lossless { format: Format, size: (usize, usize), channels: usize, pixels: Vec<u8> },
    Jpeg { planes: jpeg::Image, quality: u8 },
}

impl Content {
    fn encoded(&self) -> R<Vec<u8>> {
        match self {
            Content::Lossless { format: Format::Webp, size, channels, pixels } => {
                let frames = vec![webp::Frame { rgba: with_alpha(pixels, *channels), duration_ms: 0 }];
                webp::encode(&webp::Image { width: size.0, height: size.1, frames, background: [0; 4], loops: None })
            }
            Content::Lossless { format: Format::Jp2, size, pixels, .. } => {
                let plane = |channel: usize| pixels.iter().skip(channel).step_by(3).map(|&value| value as u16).collect();
                jpeg2000::encode(&jpeg2000::Image { width: size.0, height: size.1, depth: 8, planes: vec![plane(0), plane(1), plane(2)] }, true)
            }
            Content::Lossless { size, channels, pixels, .. } => Ok(png::encode_pixels(size.0, size.1, *channels, pixels)),
            Content::Jpeg { planes, quality } => jpeg::encode(planes, *quality, false),
        }
    }

    /// Reads the file at `path` again, decodes it, and checks that it has these pixels.
    /// `bytes` is what was written. Returns its size and the number of rows.
    fn verify(&self, path: &str, bytes: &[u8]) -> Option<(usize, usize)> {
        let file = std::fs::read(path).ok().filter(|file| file == bytes)?;
        let rows = match self {
            Content::Lossless { format: Format::Webp, size, channels, pixels } => {
                let found = webp::decode(&file).ok()?;
                let [frame] = &found.frames[..] else { return None };
                ((found.width, found.height) == *size && frame.rgba == with_alpha(pixels, *channels)).then_some(found.height)?
            }
            Content::Lossless { format: Format::Jp2, size, pixels, .. } => {
                let found = jpeg2000::decode(&file).ok()?;
                let [red, green, blue] = &found.planes[..] else { return None };
                let has_pixels = red.len() * 3 == pixels.len()
                    && pixels.as_chunks::<3>().0.iter().enumerate().all(|(i, pixel)| pixel.map(u16::from) == [red[i], green[i], blue[i]]);
                ((found.width, found.height, found.depth) == (size.0, size.1, 8) && has_pixels).then_some(found.height)?
            }
            Content::Lossless { size, channels, pixels, .. } => {
                let found = png::decode(&file).ok()?;
                let [frame] = &found.frames[..] else { return None };
                ((found.width, found.height, found.depth) == (size.0, size.1, 8) && frame.pixels == with_alpha(pixels, *channels)).then_some(found.height)?
            }
            Content::Jpeg { planes, quality } => {
                let found = jpeg::decode(&file).ok()?;
                is_close(&found, planes, *quality).then_some(found.height)?
            }
        };
        Some((file.len(), rows))
    }
}

fn with_alpha(pixels: &[u8], channels: usize) -> Vec<u8> {
    match channels {
        3 => pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
        _ => pixels.to_vec(),
    }
}

/// Pictures of other formats. A file with an unknown ending, or none, is a PNG, but under one
/// of these names it would be taken for something else.
const OTHER_FORMATS: [&str; 28] = [
    "gif", "bmp", "tif", "tiff", "avif", "heic", "heif", "jxl", "j2k", "tga", "ppm", "pgm", "pnm", "pam", "exr", "dpx", "qoi",
    "apng", "ico", "svg", "pdf", "psd", "mp4", "mov", "mkv", "webm", "yuv", "rgb",
];

impl Format {
    /// The name in the report, and the one for people.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Format::Png => ("png", "PNG"),
            Format::Jpeg => ("jpeg", "JPEG"),
            Format::Webp => ("webp", "WebP"),
            Format::Jp2 => ("jpeg2000", "JPEG 2000"),
        }
    }

    /// The format that the name `output` asks for.
    fn of(output: &str) -> R<Format> {
        let name = output.rsplit(['/', '\\']).next().unwrap_or_default();
        let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).unwrap_or_default();
        if OTHER_FORMATS.contains(&&*ending) {
            let message = format!("files of the kind .{ending} are not written; what is written is PNG (.png), JPEG (.jpg, .jpeg), WebP (.webp) and JPEG 2000 (.jp2)");
            return Err(PErr::new("unsupported_format", "unsupported_output", message));
        }
        Ok(match &*ending {
            "jpg" | "jpeg" => Format::Jpeg,
            "webp" => Format::Webp,
            "jp2" => Format::Jp2,
            _ => Format::Png,
        })
    }
}

/// How the pictures of the track `index` have to be turned to be seen as they are meant.
fn orientation(movie: &Movie, index: usize, turn: Option<Turn>) -> R<Orientation> {
    // A matrix that leaves nothing of the pictures says nothing, as in convert.
    if compose::area_of(movie, index).is_none() {
        return Ok(Orientation::UPRIGHT);
    }
    let quarters = turn.map(|turn| (turn, (turn.rotation / 90.0).round())).filter(|(turn, quarters)| (turn.rotation - 90.0 * quarters).abs() < 1e-3);
    let Some((turn, quarters)) = quarters else {
        return Err(unsupported("unsupported_format", "the file turns the pictures by another angle than 90, 180 or 270 degrees"));
    };
    let mirrored = if turn.mirrored { Orientation::MIRRORED } else { Orientation::UPRIGHT };
    Ok(mirrored.then(Orientation::quarters(quarters as u32)))
}

fn main() {
    let component = component::Component {
        name: "frame",
        options: &["--format", "--time", "--track", "--quality", "--overwrite", "--output"],
        arguments: "[--format json|xml|csv] [--time <seconds>] [--track <n>] [--quality 1-100] [--overwrite] <input> --output <path>",
    };
    component::main(component, |args| parse_args(args).ok(), |args| vec![&args.input, &args.output], run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omva::h264::{decode, AccessUnitIn, Config};

    #[test]
    fn the_report_has_the_same_fields_in_every_format() {
        let report = Report {
            track_index: 1,
            codec_name: "h264".to_string(),
            backend_id: "a,b".to_string(),
            requested_time: "0.140000".to_string(),
            actual_time: "0.100000".to_string(),
            sample_index: 3,
            width: 128,
            height: 96,
            output_size: 37_000,
            end_time: Some("0.200000".to_string()),
            is_interlaced: false,
            output_format: "png",
            turn: Turn { rotation: 90.0, mirrored: false },
            display: (128, 96),
            is_transparent: false,
            left_out: vec!["Exif".to_string(), "a, b".to_string()],
            checks: [("picture_composition_time", 3, 3), ("output_size", 37_000, 37_000), ("output_rows", 96, 96)],
        };
        let json = "{\n  \"frame\": {\n    \"track_index\": 1,\n    \"codec_name\": \"h264\",\n    \
                    \"backend_id\": \"a,b\",\n    \"requested_time\": 0.140000,\n    \"actual_time\": 0.100000,\n    \
                    \"sample_index\": 3,\n    \"width\": 128,\n    \"height\": 96,\n    \"output_size\": 37000,\n    \
                    \"end_time\": 0.200000,\n    \"is_interlaced\": false,\n    \"output_format\": \"png\",\n    \"rotation\": 90,\n    \
                    \"mirrored\": false,\n    \"display_width\": 128,\n    \"display_height\": 96,\n    \"is_transparent\": false,\n    \"left_out\": [\"Exif\", \"a, b\"]\n  },\n  \"verified\": true,\n  \"checks\": [\n    \
                    { \"name\": \"picture_composition_time\", \"expected\": \"3\", \"actual\": \"3\", \"ok\": true },\n    \
                    { \"name\": \"output_size\", \"expected\": \"37000\", \"actual\": \"37000\", \"ok\": true },\n    \
                    { \"name\": \"output_rows\", \"expected\": \"96\", \"actual\": \"96\", \"ok\": true }\n  ]\n}\n";
        assert_eq!(report.to_json(), json);
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva verified=\"true\"><frame track_index=\"1\" codec_name=\"h264\" \
                   backend_id=\"a,b\" requested_time=\"0.140000\" actual_time=\"0.100000\" sample_index=\"3\" \
                   width=\"128\" height=\"96\" output_size=\"37000\" end_time=\"0.200000\" is_interlaced=\"false\" output_format=\"png\" rotation=\"90\" mirrored=\"false\" \
                   display_width=\"128\" display_height=\"96\" is_transparent=\"false\" left_out=\"Exif; a, b\" /><checks>\
                   <check name=\"picture_composition_time\" expected=\"3\" actual=\"3\" ok=\"true\"/>\
                   <check name=\"output_size\" expected=\"37000\" actual=\"37000\" ok=\"true\"/>\
                   <check name=\"output_rows\" expected=\"96\" actual=\"96\" ok=\"true\"/></checks></omva>\n";
        assert_eq!(report.to_xml(), xml);
        let csv = "frame,1,h264,\"a,b\",0.140000,0.100000,3,128,96,37000,0.200000,false,png,90,false,128,96,false,\"Exif; a, b\"\ncheck,picture_composition_time,3,3,true\n\
                   check,output_size,37000,37000,true\ncheck,output_rows,96,96,true\nverified,true\n";
        assert_eq!(report.to_csv(), csv);
    }

    fn picture(width: u32, height: u32, sample: impl Fn(usize, usize) -> u8) -> h264::DecodedFrame {
        // The rows are longer than the picture is wide.
        let plane = |number: usize, width: u32, height: u32| {
            let stride = width + 5;
            let data = (0..(stride * height) as usize).map(|i| sample(number, i)).collect();
            h264::Plane { data, stride }
        };
        h264::DecodedFrame {
            source_index: 0,
            pts: 0,
            random_access: true,
            width,
            height,
            planes: [plane(0, width, height), plane(1, width / 2, height / 2), plane(2, width / 2, height / 2)],
            alpha: None,
            places: (2, 2),
            color: h264::ColorInfo { matrix_coefficients: Some(1), ..Default::default() },
            sample_aspect: None,
            is_interlaced: false,
        }
    }

    /// The formulas of the specification (§6), for one pixel.
    fn pixel(y: u8, cb: u8, cr: u8, is_709: bool, full: bool) -> [u8; 3] {
        let (y, u, v) = (y as i32, cb as i32 - 128, cr as i32 - 128);
        let (r, g, b) = match (full, is_709) {
            (false, false) => (298 * (y - 16) + 409 * v, 298 * (y - 16) - 100 * u - 208 * v, 298 * (y - 16) + 516 * u),
            (false, true) => (298 * (y - 16) + 459 * v, 298 * (y - 16) - 55 * u - 136 * v, 298 * (y - 16) + 541 * u),
            (true, false) => (256 * y + 359 * v, 256 * y - 88 * u - 183 * v, 256 * y + 454 * u),
            (true, true) => (256 * y + 403 * v, 256 * y - 48 * u - 120 * v, 256 * y + 475 * u),
        };
        [r, g, b].map(|value| ((value + 128) >> 8).clamp(0, 255) as u8)
    }

    #[test]
    fn every_pixel_follows_the_formulas() {
        for (matrix, is_709) in [(None, false), (Some(1), true), (Some(2), false), (Some(5), false), (Some(6), false)] {
            for full in [false, true] {
                let color = |matrix| h264::ColorInfo { matrix_coefficients: matrix, full_range: full, ..Default::default() };
                let colors = Colors::of(&color(matrix)).ok().expect("a known matrix");
                // All pairs of chroma samples, each with 32 of the luma samples.
                for pair in 0..=u16::MAX {
                    let [cb, cr] = pair.to_le_bytes();
                    let y = std::array::from_fn(|i| (i as u8 * 16).wrapping_add(cb ^ cr.rotate_left(3)));
                    let rgb = colors.pixels(&y, &[cb; 8], &[cr; 8]);
                    for (i, found) in rgb.as_chunks::<3>().0.iter().enumerate() {
                        assert_eq!(*found, pixel(y[i], cb, cr, is_709, full), "{matrix:?} {full} {} {cb} {cr}", y[i]);
                    }
                }
                assert!(Colors::of(&color(Some(9))).is_err());
            }
        }
    }

    #[test]
    fn each_pixel_takes_the_samples_of_its_place() {
        for width in (2..=100).step_by(2) {
            let picture = picture(width, 6, |plane, i| (i * [7, 11, 13][plane] % 251) as u8);
            let rows = rows_of(&picture, &Colors::of(&picture.color).ok().expect("a known matrix"));
            let sample = |plane: usize, x: usize, y: usize| {
                let plane = &picture.planes[plane];
                plane.data[y * plane.stride as usize + x]
            };
            let mut expected = Vec::new();
            for y in 0..6 {
                for x in 0..width as usize {
                    let (cb, cr) = (sample(1, x / 2, y / 2), sample(2, x / 2, y / 2));
                    expected.extend(pixel(sample(0, x, y), cb, cr, true, false));
                }
            }
            assert_eq!(rows, expected, "{width}");
        }
    }

    #[test]
    fn a_file_with_a_wrong_byte_is_refused() {
        let path = std::env::temp_dir().join(format!("omva-frame-{}.png", std::process::id()));
        let path = path.to_str().expect("a name in UTF-8");
        let pixels: Vec<u8> = (0..3 * 4 * 3).map(|i| (i * 91) as u8).collect();
        let lossless = |format, size, channels, pixels: &[u8]| Content::Lossless { format, size, channels, pixels: pixels.to_vec() };
        let png = |size, channels, pixels: &[u8]| lossless(Format::Png, size, channels, pixels);
        let jpeg = |pixels: &[u8], quality| Content::Jpeg { planes: jpeg_planes(pixels, (4, 3), (1, 1)), quality };
        let webp = [lossless(Format::Webp, (4, 3), 3, &pixels), lossless(Format::Webp, (3, 3), 4, &pixels)];
        let jp2 = lossless(Format::Jp2, (4, 3), 3, &pixels);
        for content in [png((4, 3), 3, &pixels), png((3, 3), 4, &pixels), jpeg(&pixels, 90), jp2].into_iter().chain(webp) {
            let file = content.encoded().expect("encoded");
            let check = |found: &[u8]| {
                std::fs::write(path, found).expect("written");
                content.verify(path, &file)
            };
            assert_eq!(check(&file), Some((file.len(), 3)));
            for at in 0..file.len() {
                let mut damaged = file.clone();
                damaged[at] ^= 1;
                assert_eq!(check(&damaged), None, "byte {at}");
                assert_eq!(check(&file[..at]), None, "{at} bytes");
            }
            assert_eq!(check(&[&file[..], &[0]].concat()), None);
        }
        // Right files with other pictures in them.
        let mut other = pixels.clone();
        other[7] ^= 1;
        let all = [png((4, 3), 3, &pixels), png((3, 4), 3, &pixels), png((4, 3), 3, &other), png((3, 3), 4, &pixels), jpeg(&pixels, 100), jpeg(&[200; 36], 100)];
        let others = [Format::Webp, Format::Jp2].into_iter().flat_map(|format| {
            [((4, 3), &pixels), ((3, 4), &pixels), ((4, 3), &other)].map(|(size, pixels)| lossless(format, size, 3, pixels))
        });
        let all: Vec<Content> = all.into_iter().chain(others).collect();
        for (i, one) in all.iter().enumerate() {
            let file = one.encoded().expect("encoded");
            std::fs::write(path, &file).expect("written");
            for (j, two) in all.iter().enumerate() {
                assert_eq!(two.verify(path, &file).is_some(), i == j, "{i} {j}");
            }
        }
        std::fs::remove_file(path).expect("removed");
    }

    #[test]
    fn jpeg_gets_the_colours_of_its_standard() {
        // ITU-T T.871 for R, G, B, white, and a gray of 64.
        let known = [([255, 0, 0], [76, 85, 255]), ([0, 255, 0], [150, 44, 21]), ([0, 0, 255], [29, 255, 107]), ([255; 3], [255, 128, 128]), ([64; 3], [64, 128, 128])];
        for (rgb, wanted) in known {
            for places in [(1, 1), (2, 1), (1, 2), (2, 2)] {
                // An odd size, so that the last samples of colour stand for fewer pixels.
                let image = jpeg_planes(&rgb.repeat(15), (5, 3), places);
                assert_eq!((image.planes[0].h, image.planes[0].v, image.planes[1].data.len()), (places.0, places.1, 5usize.div_ceil(places.0) * 3usize.div_ceil(places.1)));
                for (plane, value) in image.planes.iter().zip(wanted) {
                    assert!(plane.data.iter().all(|&found| found == value), "{rgb:?} {places:?} {:?}", plane.data);
                }
            }
        }
        // The mean of four pixels: 128 - 0.168736 * 63.75 + 191.25 / 2.
        let image = jpeg_planes(&[[255, 0, 0], [0, 0, 255], [0, 0, 255], [0, 0, 255]].concat(), (2, 2), (2, 2));
        assert_eq!(image.planes[1].data, [213]);
    }

    #[test]
    fn the_name_says_what_is_written() {
        for (name, wanted) in [("a.png", Format::Png), ("a.JPG", Format::Jpeg), ("b.c/a.jpeg", Format::Jpeg), ("a", Format::Png), ("b.jpg/a", Format::Png), ("a.picture", Format::Png), ("x/a.WebP", Format::Webp), ("a.jp2", Format::Jp2)] {
            assert_eq!(Format::of(name).ok(), Some(wanted), "{name}");
        }
        assert_eq!(Format::of("x/a.Gif").unwrap_err().code, "unsupported_output");
    }

    #[test]
    fn h264_non_idr_nal_is_rejected() {
        const SPS: [u8; 25] = [
            0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xa0, 0x3d, 0xb0, 0x11, 0x00, 0x00, 0x03,
            0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x16, 0x2d, 0x96,
        ];
        const PPS: [u8; 6] = [0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];
        let non_idr_nal: [u8; 2] = [0x41, 0xE0];

        let mut au_data = Vec::new();
        au_data.extend_from_slice(&(non_idr_nal.len() as u32).to_be_bytes());
        au_data.extend_from_slice(&non_idr_nal);

        let config = Config {
            sps: vec![SPS.to_vec()],
            pps: vec![PPS.to_vec()],
            nal_length_size: 4,
        };
        let au = AccessUnitIn {
            data: au_data,
            pts: 0,
            dts: 0,
        };

        let result = decode("h264", &config, &[au], 90000, None);

        // The request starts at a non-IDR access unit: there is no
        // decoding start point (backend contract 0.3 §7.7).
        match result {
            Err(e) => {
                assert_eq!(e.category, "unsupported_format");
                assert_eq!(e.code, "non_idr_start_not_supported");
            }
            Ok(_) => panic!("expected non_idr_start_not_supported error"),
        }
    }
}
