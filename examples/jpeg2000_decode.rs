//! Negative depth denotes signed two’s-complement samples. Samples above 8 bits are little-endian u16.
use omva::jpeg2000::decode_native;
use std::{fs, io::Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    let half = args.len()==4 && args[3]=="--half";
    if !half && args.len() != 3 { return Err("usage: jpeg2000_decode INPUT RAW [--half]".into()); }
    let decode = if half { omva::jpeg2000::decode_half } else { decode_native };
    let (image,signed) = decode(&fs::read(&args[1])?)
        .map_err(|e| format!("{} {} {}", e.category, e.code, e.message))?;
    let mut out = fs::File::create_new(&args[2])?;
    println!("{} {} {} {}", image.width,image.height,if signed { -i16::from(image.depth) } else { i16::from(image.depth) },image.planes.len());
    for plane in image.planes {
        let bytes: Vec<u8> = if image.depth > 8 {
            plane.into_iter().flat_map(u16::to_le_bytes).collect()
        } else {
            plane.into_iter().map(|x| x as u8).collect()
        };
        out.write_all(&bytes)?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("jpeg2000_decode: {e}");
        std::process::exit(1);
    }
}
