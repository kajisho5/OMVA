//! Write all displayed frames as consecutive RGBA images.
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 { return Err("usage: webp_decode INPUT RAW".into()); }
    let data = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let img = omva::webp::decode(&data).map_err(|e| format!("{}: {}", e.code, e.message))?;
    use std::io::Write;
    let mut out = std::fs::File::create(&args[2]).map_err(|e| e.to_string())?;
    for frame in img.frames {
        out.write_all(&frame.rgba).map_err(|e| e.to_string())?;
    }
    Ok(())
}
