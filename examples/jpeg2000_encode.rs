//! Input is one gray plane or R, G, B planes. Above 8 bits use little-endian u16.
use omva::jpeg2000::{encode, Image};
use std::{fs, io::Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 7 { return Err("usage: jpeg2000_encode RAW OUTPUT WIDTH HEIGHT DEPTH j2k|jp2".into()); }
    let (width,height,depth) = (args[3].parse::<usize>()?,args[4].parse::<usize>()?,args[5].parse::<u8>()?);
    let jp2 = match args[6].as_str() {
        "jp2" => true, "j2k" => false, _ => return Err("expected j2k or jp2".into()),
    };
    let n = width.checked_mul(height).and_then(|n| n.checked_mul(if depth > 8 { 2 } else { 1 }))
        .filter(|&n| n > 0 && n <= 1 << 27).ok_or("invalid plane length")?;
    let len = fs::metadata(&args[1])?.len();
    if len != n as u64 && len != 3*n as u64 { return Err("expected one or three planes".into()); }
    let bytes = fs::read(&args[1])?;
    if bytes.len() as u64 != len { return Err("input size changed".into()); }
    let planes = bytes.chunks_exact(n).map(|p| if depth > 8 {
        p.chunks_exact(2).map(|a| u16::from_le_bytes([a[0],a[1]])).collect()
    } else {
        p.iter().copied().map(u16::from).collect()
    }).collect();
    let out = encode(&Image { width,height,depth,planes },jp2)
        .map_err(|e| format!("{} {} {}", e.category,e.code,e.message))?;
    fs::File::create_new(&args[2])?.write_all(&out)?;
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("jpeg2000_encode: {e}");
        std::process::exit(1);
    }
}
