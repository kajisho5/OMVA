// Test harness for the in-house H.264 backend (`omva-cpu-h264`), not a
// shipped component. It feeds a whole sequence of access units to the backend
// in one request and writes the returned frames as raw yuv420p, so that
// tests/h264/run_tests.py can compare them byte for byte with a reference
// decoder.
//
// Usage: h264_bundle_decode <bundle> <out.yuv> [workers | each | last]
//
// With `workers` the request is decoded on that many threads (1 = the
// serial loop); without it the backend picks the count itself. With `each`
// the frames are taken one after the other, and a request for the luma samples
// alone has to give the same ones, or the same error. With `last` every picture is
// decoded in requests of its own that ask for the last frame alone, once with
// all access units from the nearest IDR picture on and once without those that
// nothing refers to. The output has to be the same. (An IDR picture that relies
// on parameter sets of an earlier access unit is no start for a request.)
//
// Bundle layout (big-endian), written by tests/h264/run_tests.py:
//   "OMVB1\n"
//   u8  nal_length_size
//   u32 timescale
//   u16 SPS count, then per SPS: u32 length, NAL bytes
//   u16 PPS count, then per PPS: u32 length, NAL bytes
//   u32 access unit count, then per access unit:
//       i64 pts, i64 dts, u32 length, length-prefixed NAL units
//
// stdout: "frames N", then one line per returned frame in output order:
//   "<source_index> <pts> <random_access 0|1> <width> <height>"
// On a backend error: "error <category> <code> <message>", exit status 1.

use std::io::Write;

use omva::h264;

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.data.len() - self.pos < n {
            return Err("bundle is truncated".to_string());
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(i64::from_be_bytes(a))
    }
    fn blob(&mut self) -> Result<Vec<u8>, String> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
}

struct Bundle {
    config: h264::Config,
    timescale: u32,
    access_units: Vec<h264::AccessUnitIn>,
}

fn read_bundle(data: &[u8]) -> Result<Bundle, String> {
    let mut c = Cursor { data, pos: 0 };
    if c.take(6)? != b"OMVB1\n" {
        return Err("not a bundle file".to_string());
    }
    let nal_length_size = c.u8()? as usize;
    let timescale = c.u32()?;
    let mut sps = Vec::new();
    for _ in 0..c.u16()? {
        sps.push(c.blob()?);
    }
    let mut pps = Vec::new();
    for _ in 0..c.u16()? {
        pps.push(c.blob()?);
    }
    let mut access_units = Vec::new();
    for _ in 0..c.u32()? {
        let pts = c.i64()?;
        let dts = c.i64()?;
        let data = c.blob()?;
        access_units.push(h264::AccessUnitIn { data, pts, dts });
    }
    if c.pos != data.len() {
        return Err("trailing bytes after the last access unit".to_string());
    }
    Ok(Bundle { config: h264::Config { sps, pps, nal_length_size }, timescale, access_units })
}

/// The header bytes of the NAL units of an access unit, up to a damaged one.
fn nal_headers(au: &[u8], nal_length_size: usize) -> Vec<u8> {
    let mut headers = Vec::new();
    let mut rest = au;
    while let Some((field, behind)) = rest.split_at_checked(nal_length_size) {
        let length = field.iter().fold(0, |n, &b| n << 8 | b as usize);
        let Some((unit, next)) = behind.split_at_checked(length).filter(|_| length > 0) else { break };
        headers.push(unit[0]);
        rest = next;
    }
    headers
}

impl Bundle {
    /// The access units with these numbers, one after the other.
    fn units(&self, indices: Vec<usize>) -> impl Iterator<Item = omva::R<h264::AccessUnitIn>> + '_ {
        indices.into_iter().map(|i| {
            let h264::AccessUnitIn { data, pts, dts } = &self.access_units[i];
            Ok(h264::AccessUnitIn { data: data.clone(), pts: *pts, dts: *dts })
        })
    }
}

/// Every frame as soon as it is decoded, compared with a request for the luma
/// samples alone.
fn decode_in_turn(bundle: &Bundle) -> omva::R<Vec<h264::DecodedFrame>> {
    let units = bundle.units((0..bundle.access_units.len()).collect());
    let mut frames = Vec::new();
    let mut luma = h264::LumaSequence::new("h264", &bundle.config, bundle.timescale, None)?;
    for (i, frame) in h264::Frames::new("h264", &bundle.config, units, bundle.timescale, None)?.enumerate() {
        let alone = luma.next(&bundle.access_units[i], |luma| {
            let rows = luma.data.chunks(luma.stride).take(luma.height as usize);
            let samples: Vec<u8> = rows.flat_map(|row| &row[..luma.width as usize]).copied().collect();
            (samples, luma.width, luma.height, luma.full_range)
        });
        let message = |e: &omva::PErr| format!("{e:?}");
        let same = match (&frame, &alone) {
            (Ok(f), Ok(a)) => (&f.planes[0].data, f.width, f.height, f.color.full_range) == (&a.0, a.1, a.2, a.3),
            (Err(f), Err(a)) => message(f) == message(a),
            _ => false,
        };
        if !same {
            return Err(omva::PErr::new("test", "luma", "the luma samples alone differ from those of the frame"));
        }
        frames.push(frame?);
    }
    if !frames.iter().map(|f| f.source_index).eq(0..bundle.access_units.len() as u32) {
        return Err(omva::PErr::new("test", "source_index", "the frames are not in decoding order"));
    }
    frames.sort_by_key(|f| (f.pts, f.source_index));
    Ok(frames)
}

/// Every frame from requests that ask for the last one alone.
fn decode_each_as_last(bundle: &Bundle) -> Result<omva::R<Vec<h264::DecodedFrame>>, String> {
    let aus = &bundle.access_units;
    let headers: Vec<Vec<u8>> = aus.iter().map(|au| nal_headers(&au.data, bundle.config.nal_length_size)).collect();
    let request = |indices: &[usize]| {
        let units = bundle.units(indices.to_vec());
        let (_, frame) = h264::decode_last("h264", &bundle.config, units, bundle.timescale, None)?;
        if frame.source_index as usize != indices.len() - 1 {
            return Err(omva::PErr::new("test", "source_index", "not that of the last access unit"));
        }
        Ok(frame)
    };
    let content = |f: &h264::DecodedFrame| {
        let planes = f.planes.iter().map(|p| (p.data.clone(), p.stride)).collect::<Vec<_>>();
        (f.pts, f.random_access, f.width, f.height, planes)
    };
    let mut frames = Vec::new();
    let (mut start, mut parameters) = (0, false);
    for last in 0..aus.len() {
        let has = |types: &[u8]| headers[last].iter().any(|h| types.contains(&(h & 0x1F)));
        if has(&[5]) && (has(&[7, 8]) || !parameters) {
            start = last;
        }
        parameters |= has(&[7, 8]);
        let near: Vec<usize> = (start..=last).collect();
        let refers = |&i: &usize| headers[i].iter().any(|h| h >> 5 & 3 != 0);
        let needed: Vec<usize> = near.iter().copied().filter(|i| *i == last || refers(i)).collect();
        let mut frame = match request(&near) {
            Ok(frame) => frame,
            Err(e) => return Ok(Err(e)),
        };
        match request(&needed) {
            Ok(other) if content(&other) == content(&frame) => {}
            _ => return Err(format!("access unit {last} differs without those that nothing refers to")),
        }
        frame.source_index = last as u32;
        frames.push(frame);
    }
    frames.sort_by_key(|f| (f.pts, f.source_index));
    Ok(Ok(frames))
}

enum Mode {
    Workers(Option<usize>),
    Each,
    Last,
}

fn run(bundle_path: &str, out_path: &str, mode: Mode) -> Result<i32, String> {
    let data = std::fs::read(bundle_path).map_err(|e| format!("cannot read {}: {}", bundle_path, e))?;
    let bundle = read_bundle(&data)?;
    let Bundle { config, access_units, timescale } = &bundle;
    let result = match mode {
        Mode::Workers(Some(n)) => h264::decode_with_workers("h264", config, access_units, *timescale, None, n).map(|r| r.1),
        Mode::Workers(None) => h264::decode("h264", config, access_units, *timescale, None).map(|r| r.1),
        Mode::Each => decode_in_turn(&bundle),
        Mode::Last => decode_each_as_last(&bundle)?,
    };
    let frames = match result {
        Ok(frames) => frames,
        Err(e) => {
            println!("error {} {} {}", e.category, e.code, e.message);
            return Ok(1);
        }
    };
    let mut out = Vec::new();
    println!("frames {}", frames.len());
    for f in &frames {
        println!("{} {} {} {} {}", f.source_index, f.pts, f.random_access as u8, f.width, f.height);
        for (i, plane) in f.planes.iter().enumerate() {
            let (w, h) = if i == 0 {
                (f.width as usize, f.height as usize)
            } else {
                (f.width as usize / 2, f.height as usize / 2)
            };
            let stride = plane.stride as usize;
            for y in 0..h {
                out.extend_from_slice(&plane.data[y * stride..y * stride + w]);
            }
        }
    }
    let mut file = std::fs::File::create(out_path).map_err(|e| format!("cannot create {}: {}", out_path, e))?;
    file.write_all(&out).map_err(|e| format!("cannot write {}: {}", out_path, e))?;
    Ok(0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = match args.len() {
        3 => Mode::Workers(None),
        4 if args[3] == "each" => Mode::Each,
        4 if args[3] == "last" => Mode::Last,
        4 => match args[3].parse::<usize>() {
            Ok(n) if n >= 1 => Mode::Workers(Some(n)),
            _ => {
                eprintln!("h264_bundle_decode: workers must be a number from 1");
                std::process::exit(2);
            }
        },
        _ => {
            eprintln!("usage: h264_bundle_decode <bundle> <out.yuv> [workers | each | last]");
            std::process::exit(2);
        }
    };
    match run(&args[1], &args[2], mode) {
        Ok(code) => std::process::exit(code),
        Err(msg) => {
            eprintln!("h264_bundle_decode: {}", msg);
            std::process::exit(2);
        }
    }
}
