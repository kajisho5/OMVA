//! Signed little-endian mono PCM to IETF test vector packets.
use std::io::{Read, Write, BufReader, BufWriter};
use std::fs::File;
use omva::opus::Encoder;

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len()!=4 { return Err("usage: opus_encode <8000|12000|16000> <in.pcm> <out.bit>".into()); }
    let rate = args[1].to_string_lossy().parse().map_err(|_| "invalid sample rate")?;
    let mut encoder = Encoder::new(rate).map_err(|e| e.message)?;
    let io = |e: std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[2]).map_err(io)?);
    let mut output = BufWriter::new(File::create_new(&args[3]).map_err(io)?);
    let mut data = vec![0;rate/25];
    let mut empty = true;
    while input.read(&mut data[..1]).map_err(io)?!=0 {
        input.read_exact(&mut data[1..]).map_err(|e| format!("incomplete 20 ms frame: {e}"))?;
        let pcm: Vec<_> = data.chunks_exact(2).map(|x| i16::from_le_bytes([x[0],x[1]])).collect();
        let frame = encoder.encode(&pcm).map_err(|e| e.message)?;
        output.write_all(&(frame.packet.len() as u32).to_be_bytes()).map_err(io)?;
        output.write_all(&frame.range.to_be_bytes()).map_err(io)?;
        output.write_all(&frame.packet).map_err(io)?;
        empty = false;
    }
    if empty { return Err("empty PCM input".into()); }
    output.flush().map_err(io)
}
