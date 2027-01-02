//! Decode a native DTS core stream to interleaved s24le PCM.
fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 { return Err("usage: dts_decode INPUT OUTPUT".into()); }
    let data = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let audio = omva::dts::decode(&data).map_err(|e| format!("{}: {}",e.code,e.message))?;
    let mut out = Vec::with_capacity(3*audio.samples.len());
    for x in audio.samples { out.extend_from_slice(&x.to_le_bytes()[..3]); }
    std::fs::write(&args[2],out).map_err(|e| e.to_string())
}
