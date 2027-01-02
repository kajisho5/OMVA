//! Encode one RGBA still or a sequence with a common frame duration.
use omva::webp::{Frame, Image};

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if !(5..=6).contains(&args.len()) {
        return Err("usage: webp_encode RAW OUTPUT WIDTH HEIGHT [DURATION_MS]".into());
    }
    let width: usize = args[3].parse().map_err(|_| "invalid width")?;
    let height: usize = args[4].parse().map_err(|_| "invalid height")?;
    let duration = args.get(5).map(|s| s.parse()).transpose().map_err(|_| "invalid duration")?;
    let n = width.checked_mul(height).and_then(|n| n.checked_mul(4))
        .filter(|&n| n != 0).ok_or("invalid dimensions")?;
    let raw = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    if raw.len() % n != 0 || raw.len()/n > 65536 { return Err("invalid frame count".into()); }
    let frames = raw.chunks_exact(n).map(|b| Frame {
        rgba:b.to_vec(), duration_ms:duration.unwrap_or(0),
    }).collect();
    let img = Image { width, height, frames, background:[0;4], loops:duration.map(|_| 0) };
    let data = omva::webp::encode(&img).map_err(|e| format!("{}: {}", e.code, e.message))?;
    std::fs::write(&args[2],data).map_err(|e| e.to_string())
}
