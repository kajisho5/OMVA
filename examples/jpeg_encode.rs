//! Test harness for the JPEG encoder. Every input frame becomes one JPEG
//! image. Consecutive images form an elementary Motion JPEG stream.

use omva::jpeg::{encode, Image, Plane};
use std::fs::File;
use std::io::{Read, Write};

const USAGE: &str = "usage: jpeg_encode RAW OUTPUT WIDTH HEIGHT gray|yuvj420p|yuvj422p|yuvj444p QUALITY baseline|progressive";

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 8 {
        return Err(USAGE.into());
    }
    let width: usize = args[3].to_str().ok_or(USAGE)?.parse()?;
    let height: usize = args[4].to_str().ok_or(USAGE)?.parse()?;
    if !(1..=65535).contains(&width) || !(1..=65535).contains(&height) {
        return Err("JPEG dimensions must be in 1..=65535".into());
    }
    let (h, v, count) = match args[5].to_str() {
        Some("gray") => (1, 1, 1),
        Some("yuvj420p") => (2, 2, 3),
        Some("yuvj422p") => (2, 1, 3),
        Some("yuvj444p") => (1, 1, 3),
        _ => return Err(USAGE.into()),
    };
    let quality: u8 = args[6].to_str().ok_or(USAGE)?.parse()?;
    if !(1..=100).contains(&quality) {
        return Err("JPEG quality must be in 1..=100".into());
    }
    let progressive = match args[7].to_str() {
        Some("baseline") => false,
        Some("progressive") => true,
        _ => return Err(USAGE.into()),
    };

    let mut input = File::open(&args[1])?;
    let bytes = input.metadata()?.len();
    let y = width * height;
    let c = width.div_ceil(h) * height.div_ceil(v);
    let frame = y as u64 + c as u64 * (count - 1);
    if bytes == 0 || !bytes.is_multiple_of(frame) {
        return Err(format!("input length {bytes} is not a positive multiple of frame size {frame}").into());
    }
    // File lengths can include holes. Bound the test harness's memory
    // independently of the claimed file length and number of frames.
    if frame > 256 * 1024 * 1024 {
        return Err("raw frame exceeds the 256 MiB test harness limit".into());
    }
    let mut planes = vec![Plane { h, v, data: vec![0; y] }];
    for _ in 1..count {
        planes.push(Plane { h: 1, v: 1, data: vec![0; c] });
    }
    let mut image = Image { width, height, planes };
    let mut output = File::create_new(&args[2])?;
    for _ in 0..bytes / frame {
        for p in &mut image.planes {
            input.read_exact(&mut p.data)?;
        }
        let bytes = encode(&image, quality, progressive)
            .map_err(|e| format!("{} {} {}", e.category, e.code, e.message))?;
        output.write_all(&bytes)?;
    }
    output.flush()?;
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("jpeg_encode: {e}");
        std::process::exit(1);
    }
}
