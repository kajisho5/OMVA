// Test harness for the in-house H.264 backend (`omva-cpu-h264`), not a
// shipped component. It feeds a whole sequence of access units to
// `h264::decode` in one request, which the `frame` component (a single
// keyframe per request) never does, and writes the returned frames as raw
// yuv420p so that tests/h264/run_tests.py can compare them byte for byte
// with a reference decoder.
//
// Usage: h264_bundle_decode <bundle> <out.yuv> [workers]
//
// With `workers` the request is decoded on that many threads (1 = the
// serial loop); without it the backend picks the count itself.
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

#[path = "../src/h264.rs"]
mod h264;

pub struct PErr {
    pub code: String,
    pub category: String,
    pub message: String,
}
pub type R<T> = Result<T, PErr>;

pub fn corrupt(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "corrupt_file".to_string(), message: msg.to_string() }
}
pub fn unsupported(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "unsupported_format".to_string(), message: msg.to_string() }
}
pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr { code: code.to_string(), category: "io_error".to_string(), message: msg.to_string() }
}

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

fn run(bundle_path: &str, out_path: &str, workers: Option<usize>) -> Result<i32, String> {
    let data = std::fs::read(bundle_path).map_err(|e| format!("cannot read {}: {}", bundle_path, e))?;
    let bundle = read_bundle(&data)?;
    let result = match workers {
        Some(n) => h264::decode_with_workers("h264", &bundle.config, &bundle.access_units, bundle.timescale, None, n),
        None => h264::decode("h264", &bundle.config, &bundle.access_units, bundle.timescale, None),
    };
    let frames = match result {
        Ok((_, frames)) => frames,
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
    let workers = match args.len() {
        3 => None,
        4 => match args[3].parse::<usize>() {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                eprintln!("h264_bundle_decode: workers must be a number from 1");
                std::process::exit(2);
            }
        },
        _ => {
            eprintln!("usage: h264_bundle_decode <bundle> <out.yuv> [workers]");
            std::process::exit(2);
        }
    };
    match run(&args[1], &args[2], workers) {
        Ok(code) => std::process::exit(code),
        Err(msg) => {
            eprintln!("h264_bundle_decode: {}", msg);
            std::process::exit(2);
        }
    }
}
