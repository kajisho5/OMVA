//! Write RGBA display frames in order. 16-bit samples are big-endian.
use omva::png::decode;
use std::{fs, io::Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 { return Err("usage: png_decode INPUT RAW".into()); }
    let image = decode(&fs::read(&args[1])?)
        .map_err(|e| format!("{} {} {}", e.category, e.code, e.message))?;
    let mut file = fs::File::create_new(&args[2])?;
    println!("{}x{} depth={} frames={} plays={:?} poster={}", image.width, image.height,
        image.depth, image.frames.len(), image.plays, image.poster.is_some());
    for frame in image.frames {
        file.write_all(&frame.pixels)?;
        if image.plays.is_some() { println!("{}/{}", frame.delay[0], frame.delay[1]); }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("png_decode: {e}");
        std::process::exit(1);
    }
}
