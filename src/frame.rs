use omva::decimal::{fixed6, parse_dec, Dec};
use omva::input::Input;
use omva::output::{differs_from, is_free, Temporary};
use omva::{csv_escape, h264, json_escape, picture, xml_escape, PErr, R};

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
    let samples = picture::samples_for(&movie, track, shown.sample, config.nal_length_size)?;
    let units = samples.iter().map(|sample| picture::access_unit(&movie, sample));
    let (backend_id, frame) = h264::decode_last("h264", &config, units, track.timescale, None)?;
    if frame.source_index as usize != samples.len() - 1 {
        return Err(mismatch("the backend returned another picture than the requested one"));
    }

    let w = frame.width as usize;
    let h = frame.height as usize;

    let matrix = match frame.color.matrix_coefficients {
        Some(1) => 709,
        Some(5) | Some(6) => 601,
        None | Some(2) => 601,
        _ => return Err(PErr::new("unsupported_format", "unsupported_color_matrix", "unsupported matrix")),
    };
    let full = frame.color.full_range;

    let yp = &frame.planes[0];
    let up = &frame.planes[1];
    let vp = &frame.planes[2];

    let clip = |v: i32| -> u8 { if v < 0 { 0 } else if v > 255 { 255 } else { v as u8 } };

    let mut image_data: Vec<u8> = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        image_data.push(0u8);
        for x in 0..w {
            let yv = yp.data[y * yp.stride as usize + x] as i32;
            let cu = up.data[(y >> 1) * up.stride as usize + (x >> 1)] as i32;
            let cv = vp.data[(y >> 1) * vp.stride as usize + (x >> 1)] as i32;
            let uc = cu - 128;
            let vc = cv - 128;
            let (r, g, b);
            if !full && matrix == 601 {
                let y16 = yv - 16;
                r = clip((298*y16 + 409*vc + 128) >> 8);
                g = clip((298*y16 - 100*uc - 208*vc + 128) >> 8);
                b = clip((298*y16 + 516*uc + 128) >> 8);
            } else if !full && matrix == 709 {
                let y16 = yv - 16;
                r = clip((298*y16 + 459*vc + 128) >> 8);
                g = clip((298*y16 - 55*uc - 136*vc + 128) >> 8);
                b = clip((298*y16 + 541*uc + 128) >> 8);
            } else if full && matrix == 601 {
                r = clip((256*yv + 359*vc + 128) >> 8);
                g = clip((256*yv - 88*uc - 183*vc + 128) >> 8);
                b = clip((256*yv + 454*uc + 128) >> 8);
            } else {
                r = clip((256*yv + 403*vc + 128) >> 8);
                g = clip((256*yv - 48*uc - 120*vc + 128) >> 8);
                b = clip((256*yv + 475*uc + 128) >> 8);
            }
            image_data.push(r);
            image_data.push(g);
            image_data.push(b);
        }
    }

    let png_bytes = write_png(w as u32, h as u32, &image_data);

    // The output path is not touched until the file has been checked (spec 0.2
    // §2.4 / §9).
    let temporary = Temporary::containing(&args.output, &png_bytes)?;
    verify_png(&temporary.path, w as u32, h as u32, &image_data)
        .map_err(|()| mismatch("output verification failed"))?;
    temporary.put_in_place(&args.output, args.overwrite)?;

    let rate = line.clock().rate;
    let report = Report {
        track_index: index,
        codec_name: "h264".to_string(),
        backend_id,
        requested_time: args.time.fixed6(),
        actual_time: fixed6(shown.start, rate),
        sample_index: shown.sample,
        width: w,
        height: h,
        output_size: png_bytes.len(),
        end_time: fixed6(shown.end, rate),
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
}

impl Report {
    /// The fields in the order of every format (spec §8). Texts pass through
    /// `text`; numbers are written as they are.
    fn fields(&self, text: fn(&str) -> String) -> [(&'static str, String); 10] {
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
        ]
    }

    fn to_json(&self) -> String {
        let fields = self.fields(|s| format!("\"{}\"", json_escape(s)));
        let lines = fields.map(|(name, value)| format!("    \"{name}\": {value}"));
        format!("{{\n  \"frame\": {{\n{}\n  }}\n}}\n", lines.join(",\n"))
    }

    fn to_xml(&self) -> String {
        let attributes = self.fields(xml_escape).map(|(name, value)| format!("{name}=\"{value}\""));
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        format!("{head}<omva><frame {} /></omva>\n", attributes.join(" "))
    }

    fn to_csv(&self) -> String {
        format!("frame,{}\n", self.fields(csv_escape).map(|(_, value)| value).join(","))
    }
}

const CRC_TABLE_SIZE: usize = 256;

fn crc32_table() -> [u32; CRC_TABLE_SIZE] {
    let mut table = [0u32; CRC_TABLE_SIZE];
    for n in 0..256u32 {
        let mut c = n;
        for _ in 0..8 {
            if c & 1 != 0 {
                c = 0xEDB88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
        }
        table[n as usize] = c;
    }
    table
}

fn crc32(data: &[u8]) -> u32 {
    let table = crc32_table();
    let mut c: u32 = 0xFFFFFFFF;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFFFFFF
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    const MOD: u32 = 65521;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0x78);
    out.push(0x01);
    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&[0,0]);
        out.extend_from_slice(&[0xFF,0xFF]);
    } else {
        let mut pos = 0;
        while pos < data.len() {
            let remaining = data.len() - pos;
            let blen = remaining.min(65535);
            let is_final = pos + blen == data.len();
            out.push(if is_final {1} else {0});
            let len = blen as u16;
            let nlen = !len;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(&data[pos..pos+blen]);
            pos += blen;
        }
    }
    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn write_chunk(out: &mut Vec<u8>, typ: &[u8;4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut td = Vec::with_capacity(4 + data.len());
    td.extend_from_slice(typ);
    td.extend_from_slice(data);
    out.extend_from_slice(&td);
    let crc = crc32(&td);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn write_png(w: u32, h: u32, image_data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.push(8);
    ihdr.push(2);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut out, b"IHDR", &ihdr);
    let idat = deflate_stored(image_data);
    write_chunk(&mut out, b"IDAT", &idat);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn verify_png(path: &str, w: u32, h: u32, expected: &[u8]) -> Result<(), ()> {
    let data = std::fs::read(path).map_err(|_| ())?;
    if data.len() < 8 || &data[0..8] != &[137,80,78,71,13,10,26,10] { return Err(()); }
    let mut pos = 8usize;
    let mut chunks = Vec::new();
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes([data[pos],data[pos+1],data[pos+2],data[pos+3]]) as usize;
        let typ = [data[pos+4],data[pos+5],data[pos+6],data[pos+7]];
        if pos + 12 + len > data.len() { return Err(()); }
        let cdata = &data[pos+8..pos+8+len];
        let crc_stored = u32::from_be_bytes([data[pos+8+len],data[pos+9+len],data[pos+10+len],data[pos+11+len]]);
        let mut td = Vec::with_capacity(4+len);
        td.extend_from_slice(&typ);
        td.extend_from_slice(cdata);
        if crc32(&td) != crc_stored { return Err(()); }
        chunks.push((typ, cdata.to_vec()));
        pos += 12 + len;
    }
    if chunks.len() != 3 { return Err(()); }
    if &chunks[0].0 != b"IHDR" || &chunks[1].0 != b"IDAT" || &chunks[2].0 != b"IEND" { return Err(()); }
    let ihdr = &chunks[0].1;
    if ihdr.len() < 13 { return Err(()); }
    let fw = u32::from_be_bytes([ihdr[0],ihdr[1],ihdr[2],ihdr[3]]);
    let fh = u32::from_be_bytes([ihdr[4],ihdr[5],ihdr[6],ihdr[7]]);
    if fw != w || fh != h { return Err(()); }
    let idat = &chunks[1].1;
    if idat.len() < 6 || idat[0] != 0x78 || idat[1] != 0x01 { return Err(()); }
    let body = &idat[2..idat.len()-4];
    let trailer = &idat[idat.len()-4..];
    let mut reassembled = Vec::new();
    let mut bp = 0usize;
    loop {
        if bp + 5 > body.len() { return Err(()); }
        let final_flag = body[bp];
        let len = u16::from_le_bytes([body[bp+1], body[bp+2]]) as usize;
        let nlen = u16::from_le_bytes([body[bp+3], body[bp+4]]);
        if nlen != !(len as u16) { return Err(()); }
        bp += 5;
        if bp + len > body.len() { return Err(()); }
        reassembled.extend_from_slice(&body[bp..bp+len]);
        bp += len;
        if final_flag == 1 { break; }
    }
    if bp != body.len() { return Err(()); }
    let adler_expected = u32::from_be_bytes([trailer[0],trailer[1],trailer[2],trailer[3]]);
    if adler32(&reassembled) != adler_expected { return Err(()); }
    if reassembled != expected { return Err(()); }
    Ok(())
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
        };
        let json = "{\n  \"frame\": {\n    \"track_index\": 1,\n    \"codec_name\": \"h264\",\n    \
                    \"backend_id\": \"a,b\",\n    \"requested_time\": 0.140000,\n    \"actual_time\": 0.100000,\n    \
                    \"sample_index\": 3,\n    \"width\": 128,\n    \"height\": 96,\n    \"output_size\": 37000,\n    \
                    \"end_time\": 0.200000\n  }\n}\n";
        assert_eq!(report.to_json(), json);
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva><frame track_index=\"1\" codec_name=\"h264\" \
                   backend_id=\"a,b\" requested_time=\"0.140000\" actual_time=\"0.100000\" sample_index=\"3\" \
                   width=\"128\" height=\"96\" output_size=\"37000\" end_time=\"0.200000\" /></omva>\n";
        assert_eq!(report.to_xml(), xml);
        assert_eq!(report.to_csv(), "frame,1,h264,\"a,b\",0.140000,0.100000,3,128,96,37000,0.200000\n");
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
