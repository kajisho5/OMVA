//! Decode a raw telephony stream to mono signed 16-bit little-endian PCM.
use omva::g7xx::{decode,Codec};

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() != 4 { return Err("usage: g7xx_decode INPUT OUTPUT CODEC".into()); }
    let codec = Codec::parse(&args[3]).map_err(|e| e.message)?;
    let data = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let pcm = decode(&data,codec).map_err(|e| format!("{}: {}",e.code,e.message))?;
    let raw:Vec<_> = pcm.into_iter().flat_map(i16::to_le_bytes).collect();
    std::fs::write(&args[2],raw).map_err(|e| e.to_string())
}
