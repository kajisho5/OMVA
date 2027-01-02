use omva::decimal::{fixed6, parse_dec, Dec};
use omva::input::Input;
use omva::output::{differs_from, is_free, Temporary};
use omva::{csv_escape, h264, json_escape, picture, unsupported, video, xml_escape, PErr, R};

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
    input: String,
    output: String,
}

fn parse_args(args: &[String]) -> Result<Args, ()> {
    let mut format = "json".to_string();
    let mut time = Dec::whole(0);
    let mut track: u64 = 1;
    let mut overwrite = false;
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
    if !args.overwrite {
        is_free(&args.output)?;
    }

    // The picture that the movie shows at the requested time (spec §3, §4).
    let (movie, index) = picture::open(input, args.track)?;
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
    let image_data = rows_of(&frame, &colors);
    let png_bytes = write_png(w as u32, h as u32, &image_data);

    // The output path is not touched until the file has been checked (spec 0.2
    // §2.4 / §9).
    let temporary = Temporary::containing(&args.output, &png_bytes)?;
    let (size, rows) = verify_png(&temporary.path, w as u32, h as u32, &image_data)
        .map_err(|()| mismatch("output verification failed"))?;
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
        output_size: png_bytes.len(),
        end_time: fixed6(shown.end, rate),
        is_interlaced: frame.is_interlaced,
        // Each of them failed above if it is not right.
        checks: [
            ("picture_composition_time", wanted, frame.pts),
            ("output_size", png_bytes.len() as i64, size as i64),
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
    end_time: String,
    is_interlaced: bool,
    /// The name, what was expected, and what was found.
    checks: [(&'static str, i64, i64); 3],
}

impl Report {
    /// The fields in the order of every format (spec §8). Texts pass through
    /// `text`; numbers are written as they are.
    fn fields(&self, text: fn(&str) -> String) -> [(&'static str, String); 11] {
        [
            ("track_index", self.track_index.to_string()),
            ("codec_name", text(&self.codec_name)),
            ("backend_id", text(&self.backend_id)),
            ("requested_time", self.requested_time.clone()),
            ("actual_time", self.actual_time.clone()),
            ("sample_index", self.sample_index.to_string()),
            ("width", self.width.to_string()),
            ("height", self.height.to_string()),
            ("output_size", self.output_size.to_string()),
            ("end_time", self.end_time.clone()),
            ("is_interlaced", self.is_interlaced.to_string()),
        ]
    }

    fn to_json(&self) -> String {
        let fields = self.fields(|s| format!("\"{}\"", json_escape(s)));
        let lines = fields.map(|(name, value)| format!("    \"{name}\": {value}"));
        let checks = self.checks.map(|(name, expected, actual)| {
            format!("    {{ \"name\": \"{name}\", \"expected\": \"{expected}\", \"actual\": \"{actual}\", \"ok\": true }}")
        });
        let checks = format!("\"verified\": true,\n  \"checks\": [\n{}\n  ]", checks.join(",\n"));
        format!("{{\n  \"frame\": {{\n{}\n  }},\n  {checks}\n}}\n", lines.join(",\n"))
    }

    fn to_xml(&self) -> String {
        let attributes = self.fields(xml_escape).map(|(name, value)| format!("{name}=\"{value}\""));
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        let checks = self.checks.map(|(name, expected, actual)| {
            format!("<check name=\"{name}\" expected=\"{expected}\" actual=\"{actual}\" ok=\"true\"/>")
        });
        format!("{head}<omva verified=\"true\"><frame {} /><checks>{}</checks></omva>\n", attributes.join(" "), checks.concat())
    }

    fn to_csv(&self) -> String {
        let checks = self.checks.map(|(name, expected, actual)| format!("check,{name},{expected},{actual},true\n"));
        format!("frame,{}\n{}verified,true\n", self.fields(csv_escape).map(|(_, value)| value).join(","), checks.concat())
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

/// The rows of the picture as a PNG holds them: a filter type (0: none), then
/// R, G and B of each pixel.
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
    let mut rows = vec![0u8; height * (1 + width * 3)];
    for (y, row) in rows.chunks_exact_mut(1 + width * 3).enumerate() {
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
            for (x, pixel) in row[1..].as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *pixel = [value(cr[x / across]), value(luma[x]), value(cb[x / across])];
            }
            continue;
        }
        for (i, pixels) in row[1..].chunks_mut(48).enumerate() {
            let rgb = match across {
                1 => colors.pixels::<16>(&some(luma, 16 * i), &some(cb, 16 * i), &some(cr, 16 * i)),
                _ => colors.pixels::<8>(&some(luma, 16 * i), &some(cb, 8 * i), &some(cr, 8 * i)),
            };
            pixels.copy_from_slice(&rgb[..pixels.len()]);
        }
    }
    rows
}

/// `CRC[0]` is the table of the PNG specification (annex D). `CRC[n]` states
/// what a byte contributes when `n` more bytes follow it.
static CRC: [[u32; 256]; 16] = crc_tables();

const fn crc_tables() -> [[u32; 256]; 16] {
    let mut tables = [[0u32; 256]; 16];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            bit += 1;
        }
        tables[0][n] = c;
        n += 1;
    }
    let mut table = 1;
    while table < 16 {
        let mut n = 0;
        while n < 256 {
            let c = tables[table - 1][n];
            tables[table][n] = tables[0][(c & 0xFF) as usize] ^ (c >> 8);
            n += 1;
        }
        table += 1;
    }
    tables
}

/// The CRC of a PNG chunk, 16 bytes at a time.
fn crc32(data: &[u8]) -> u32 {
    let mut c = u32::MAX;
    let (blocks, rest) = data.as_chunks::<16>();
    for block in blocks {
        let mut block = *block;
        for (byte, before) in block.iter_mut().zip(c.to_le_bytes()) {
            *byte ^= before;
        }
        c = 0;
        for (i, &byte) in block.iter().enumerate() {
            c ^= CRC[15 - i][byte as usize];
        }
    }
    for &byte in rest {
        c = CRC[0][((c ^ byte as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// The Adler-32 checksum (RFC 1950 §8.2), continued from `(a, b)`.
///
/// Within 5552 bytes the sums stay below 2^32, so that one division for all of
/// them is enough.
fn adler32((mut a, mut b): (u32, u32), data: &[u8]) -> (u32, u32) {
    const MODULUS: u32 = 65521;
    for part in data.chunks(5552) {
        let (blocks, rest) = part.as_chunks::<16>();
        for block in blocks {
            let (mut sum, mut weighted) = (0u32, 0u32);
            for i in 0..16 {
                sum = sum.wrapping_add(block[i] as u32);
                weighted = weighted.wrapping_add((16 - i as u32).wrapping_mul(block[i] as u32));
            }
            b += 16 * a + weighted;
            a += sum;
        }
        for &byte in rest {
            a += byte as u32;
            b += a;
        }
        (a, b) = (a % MODULUS, b % MODULUS);
    }
    (a, b)
}

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
/// The largest block of data that is not compressed (RFC 1951 §3.2.4).
const STORED: usize = 65535;

/// Appends a chunk whose data `write` appends.
fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], length: usize, write: impl FnOnce(&mut Vec<u8>)) {
    out.extend_from_slice(&(length as u32).to_be_bytes());
    let begin = out.len();
    out.extend_from_slice(kind);
    write(out);
    debug_assert_eq!(out.len(), begin + 4 + length);
    let crc = crc32(&out[begin..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn header_of(w: u32, h: u32) -> [u8; 13] {
    let mut header = [0; 13];
    header[..4].copy_from_slice(&w.to_be_bytes());
    header[4..8].copy_from_slice(&h.to_be_bytes());
    // 8 bits a sample, RGB, no interlacing.
    header[8..].copy_from_slice(&[8, 2, 0, 0, 0]);
    header
}

fn write_png(w: u32, h: u32, image_data: &[u8]) -> Vec<u8> {
    let length = 2 + image_data.len() + 5 * image_data.len().div_ceil(STORED) + 4;
    let mut out = Vec::with_capacity(length + 100);
    out.extend_from_slice(&SIGNATURE);
    write_chunk(&mut out, b"IHDR", 13, |out| out.extend_from_slice(&header_of(w, h)));
    write_chunk(&mut out, b"IDAT", length, |out| {
        out.extend_from_slice(&[0x78, 0x01]);
        let count = image_data.len().div_ceil(STORED);
        for (i, block) in image_data.chunks(STORED).enumerate() {
            out.push((i + 1 == count) as u8);
            out.extend_from_slice(&(block.len() as u16).to_le_bytes());
            out.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
            out.extend_from_slice(block);
        }
        let (a, b) = adler32((1, 0), image_data);
        out.extend_from_slice(&(b << 16 | a).to_be_bytes());
    });
    write_chunk(&mut out, b"IEND", 0, |_| ());
    out
}

/// Reads the file at `path` again and checks that it is a PNG whose rows are
/// `expected`. Returns its size and the number of rows.
fn verify_png(path: &str, w: u32, h: u32, expected: &[u8]) -> Result<(usize, usize), ()> {
    fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8], ()> {
        let (front, rest) = data.split_at_checked(count).ok_or(())?;
        *data = rest;
        Ok(front)
    }
    fn number(data: &mut &[u8]) -> Result<u32, ()> {
        Ok(u32::from_be_bytes(take(data, 4)?.try_into().map_err(|_| ())?))
    }
    let holds = |is_right: bool| if is_right { Ok(()) } else { Err(()) };

    let file = std::fs::read(path).map_err(|_| ())?;
    let mut data = &file[..];
    holds(take(&mut data, 8)? == SIGNATURE)?;
    let mut chunk = |kind: &[u8; 4]| {
        let length = number(&mut data)? as usize;
        let content = take(&mut data, 4usize.checked_add(length).ok_or(())?)?;
        holds(content[..4] == *kind && crc32(content) == number(&mut data)?)?;
        Ok(&content[4..])
    };
    holds(chunk(b"IHDR")? == header_of(w, h))?;
    let mut stream = chunk(b"IDAT")?;
    holds(chunk(b"IEND")?.is_empty() && data.is_empty())?;

    holds(take(&mut stream, 2)? == [0x78, 0x01])?;
    let (mut expected, mut sums, mut unpacked) = (expected, (1, 0), 0);
    loop {
        let &[is_last, a, b, c, d] = take(&mut stream, 5)? else { return Err(()) };
        let length = u16::from_le_bytes([a, b]);
        holds(is_last <= 1 && u16::from_le_bytes([c, d]) == !length)?;
        let block = take(&mut stream, length as usize)?;
        holds(block == take(&mut expected, block.len())?)?;
        sums = adler32(sums, block);
        unpacked += block.len();
        if is_last == 1 {
            break;
        }
    }
    holds(expected.is_empty() && number(&mut stream)? == sums.1 << 16 | sums.0 && stream.is_empty())?;
    Ok((file.len(), unpacked / (1 + w as usize * 3)))
}

fn main() {
    let component = component::Component {
        name: "frame",
        options: &["--format", "--time", "--track", "--overwrite", "--output"],
        arguments: "[--format json|xml|csv] [--time <seconds>] [--track <n>] [--overwrite] <input> --output <path>",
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
            end_time: "0.200000".to_string(),
            is_interlaced: false,
            checks: [("picture_composition_time", 3, 3), ("output_size", 37_000, 37_000), ("output_rows", 96, 96)],
        };
        let json = "{\n  \"frame\": {\n    \"track_index\": 1,\n    \"codec_name\": \"h264\",\n    \
                    \"backend_id\": \"a,b\",\n    \"requested_time\": 0.140000,\n    \"actual_time\": 0.100000,\n    \
                    \"sample_index\": 3,\n    \"width\": 128,\n    \"height\": 96,\n    \"output_size\": 37000,\n    \
                    \"end_time\": 0.200000,\n    \"is_interlaced\": false\n  },\n  \"verified\": true,\n  \"checks\": [\n    \
                    { \"name\": \"picture_composition_time\", \"expected\": \"3\", \"actual\": \"3\", \"ok\": true },\n    \
                    { \"name\": \"output_size\", \"expected\": \"37000\", \"actual\": \"37000\", \"ok\": true },\n    \
                    { \"name\": \"output_rows\", \"expected\": \"96\", \"actual\": \"96\", \"ok\": true }\n  ]\n}\n";
        assert_eq!(report.to_json(), json);
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva verified=\"true\"><frame track_index=\"1\" codec_name=\"h264\" \
                   backend_id=\"a,b\" requested_time=\"0.140000\" actual_time=\"0.100000\" sample_index=\"3\" \
                   width=\"128\" height=\"96\" output_size=\"37000\" end_time=\"0.200000\" is_interlaced=\"false\" /><checks>\
                   <check name=\"picture_composition_time\" expected=\"3\" actual=\"3\" ok=\"true\"/>\
                   <check name=\"output_size\" expected=\"37000\" actual=\"37000\" ok=\"true\"/>\
                   <check name=\"output_rows\" expected=\"96\" actual=\"96\" ok=\"true\"/></checks></omva>\n";
        assert_eq!(report.to_xml(), xml);
        let csv = "frame,1,h264,\"a,b\",0.140000,0.100000,3,128,96,37000,0.200000,false\ncheck,picture_composition_time,3,3,true\n\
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
                expected.push(0);
                for x in 0..width as usize {
                    let (cb, cr) = (sample(1, x / 2, y / 2), sample(2, x / 2, y / 2));
                    expected.extend(pixel(sample(0, x, y), cb, cr, true, false));
                }
            }
            assert_eq!(rows, expected, "{width}");
        }
    }

    #[test]
    fn the_checksums_follow_their_definitions() {
        fn crc(data: &[u8]) -> u32 {
            !data.iter().fold(u32::MAX, |c, &byte| {
                (0..8).fold(c ^ byte as u32, |c, _| if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
            })
        }
        fn adler(data: &[u8]) -> (u32, u32) {
            data.iter().fold((1, 0), |(a, b), &byte| {
                let a = (a + byte as u32) % 65521;
                (a, (b + a) % 65521)
            })
        }
        // The check values of both, for the digits 1 to 9.
        assert_eq!((crc32(b"123456789"), adler32((1, 0), b"123456789")), (0xCBF4_3926, (0x01DE, 0x091E)));
        let data: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        for length in (0..100).chain([5551, 5552, 5553, 11_104, 20_000]) {
            // The largest sums come from bytes of 255.
            for data in [&data[..length], &vec![255; length][..]] {
                assert_eq!((crc32(data), adler32((1, 0), data)), (crc(data), adler(data)), "{length}");
                let (front, back) = data.split_at(length / 3);
                assert_eq!(adler32(adler32((1, 0), front), back), adler(data), "{length}");
            }
        }
    }

    #[test]
    fn a_png_with_a_wrong_byte_is_refused() {
        let path = std::env::temp_dir().join(format!("omva-frame-{}.png", std::process::id()));
        let path = path.to_str().expect("a name in UTF-8");
        let check = |file: &[u8], width: u32, height: u32, rows: &[u8]| {
            std::fs::write(path, file).expect("written");
            verify_png(path, width, height, rows).is_ok()
        };
        let rows: Vec<u8> = (0..3 * (1 + 3 * 4)).map(|i| i as u8).collect();
        let file = write_png(4, 3, &rows);
        assert!(check(&file, 4, 3, &rows));
        for at in 0..file.len() {
            for bit in 0..8 {
                let mut damaged = file.clone();
                damaged[at] ^= 1 << bit;
                assert!(!check(&damaged, 4, 3, &rows), "byte {at}, bit {bit}");
            }
            assert!(!check(&file[..at], 4, 3, &rows), "{at} bytes");
        }
        assert!(!check(&[&file[..], &[0]].concat(), 4, 3, &rows));
        assert!(!check(&file, 3, 4, &rows));
        assert!(!check(&file, 4, 3, &rows[1..]));
        // A right file with a row too few, and with other content.
        assert!(!check(&write_png(4, 3, &rows[..26]), 4, 3, &rows));
        assert!(!check(&write_png(4, 3, &[1; 39]), 4, 3, &rows));

        // A wrong Adler-32 whose chunk has the right CRC.
        let mut wrong = file.clone();
        let end = wrong.len() - 12 - 4;
        wrong[end - 1] ^= 1;
        let begin = 8 + 25 + 4;
        let crc = crc32(&wrong[begin..end]);
        wrong[end..end + 4].copy_from_slice(&crc.to_be_bytes());
        assert!(!check(&wrong, 4, 3, &rows));

        // Exactly one, and a little more than one of the largest blocks.
        for length in [STORED - 1, STORED, STORED + 1, 3 * STORED] {
            let rows = vec![7; length];
            assert!(check(&write_png(9, 9, &rows), 9, 9, &rows), "{length}");
        }
        std::fs::remove_file(path).expect("removed");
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
