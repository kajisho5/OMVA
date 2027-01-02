//! Encode raw RGBA8 or RGBA16BE. Supply FPS for an infinite APNG loop.
use omva::png::{encode, Image, Frame};
use std::{fs, io::Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if !matches!(args.len(),6|7) { return Err("usage: png_encode RAW OUTPUT WIDTH HEIGHT 8|16 [FPS]".into()); }
    let (width,height,depth) = (args[3].parse::<usize>()?,args[4].parse::<usize>()?,args[5].parse::<u8>()?);
    let fps = args.get(6).map(|s| s.parse::<u16>()).transpose()?;
    if fps == Some(0) || !matches!(depth,8|16) || fs::metadata(&args[1])?.len() > 256 << 20 {
        return Err("invalid frame rate, depth or input over 256 MiB".into());
    }
    let bytes = width.checked_mul(height).and_then(|n| n.checked_mul(depth as usize/2))
        .filter(|&n| n > 0).ok_or("invalid frame size")?;
    let pixels = fs::read(&args[1])?;
    if !pixels.len().is_multiple_of(bytes) { return Err("incomplete RGBA frame".into()); }
    let delay = fps.map_or([0,0], |rate| [1,rate]);
    let frames = pixels.chunks_exact(bytes).map(|p| Frame { pixels: p.to_vec(), delay }).collect();
    let image = Image { width, height, depth, plays: fps.map(|_| 0), poster: None, frames };
    let data = encode(&image).map_err(|e| format!("{} {} {}", e.category,e.code,e.message))?;
    fs::File::create_new(&args[2])?.write_all(&data)?;
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("png_encode: {e}");
        std::process::exit(1);
    }
}
