//! Decode H.263 elementary video to raw YUV420p.
use std::io::Write;

fn main() -> Result<(), String> {
    let args:Vec<_> = std::env::args_os().collect();
    if args.len() != 3 { return Err("usage: h263_decode INPUT OUTPUT".into()); }
    let data = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let frames = omva::h263::decode(&data).map_err(|e| format!("{}: {}",e.code,e.message))?;
    let mut out = std::fs::File::create(&args[2]).map_err(|e| e.to_string())?;
    for frame in frames {
        for plane in frame.planes { out.write_all(&plane).map_err(|e| e.to_string())?; }
    }
    Ok(())
}
