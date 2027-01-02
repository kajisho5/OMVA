//! Encode signed little-endian interleaved PCM.
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 6 { return Err("usage: flac_encode RAW OUTPUT RATE CHANNELS DEPTH".into()); }
    let rate = args[3].parse().map_err(|_| "invalid sample rate")?;
    let channels = args[4].parse().map_err(|_| "invalid channel count")?;
    let depth = args[5].parse().map_err(|_| "invalid bit depth")?;
    let raw = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let encoded = omva::flac_encoder::encode(&raw,rate,channels,depth)
        .map_err(|e| format!("{}: {}",e.code,e.message))?;
    std::fs::write(&args[2],encoded).map_err(|e| e.to_string())
}
