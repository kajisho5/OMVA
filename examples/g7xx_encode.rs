//! Encode mono signed 16-bit little-endian PCM to a raw telephony stream.
use omva::g7xx::{encode,Codec};

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() != 4 { return Err("usage: g7xx_encode INPUT OUTPUT CODEC".into()); }
    let codec = Codec::parse(&args[3]).map_err(|e| e.message)?;
    let raw = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    if raw.len()%2 != 0 { return Err("incomplete s16le sample".into()); }
    let pcm:Vec<_> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0],b[1]])).collect();
    let data = encode(&pcm,codec).map_err(|e| format!("{}: {}",e.code,e.message))?;
    std::fs::write(&args[2],data).map_err(|e| e.to_string())
}
