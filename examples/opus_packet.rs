//! Signed little-endian interleaved 16 kHz PCM to IETF test vector packets.
use std::io::{Read, Write, BufReader, BufWriter};
use std::fs::File;
use omva::opus::{PacketEncoder,RateControl,Coding};

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len()!=7 { return Err("usage: opus_packet <1|2> <bps> <cbr|vbr> <2.5ms units> <in.pcm> <out.bit>".into()); }
    let parse = |i:usize| args[i].to_string_lossy().parse::<usize>().map_err(|_| "invalid number");
    let channels = parse(1)?;
    let ticks = parse(4)?;
    if !matches!(ticks,1|2|4|8|16|24) { return Err("invalid duration".into()); }
    let control = match args[3].to_str() {
        Some("cbr")=>RateControl::Constant,Some("vbr")=>RateControl::Variable,
        _=>return Err("expected cbr or vbr".into()),
    };
    let mut encoder = PacketEncoder::new(16000,channels,parse(2)?,control,Coding::Auto).map_err(|e| e.message)?;
    let io = |e: std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[5]).map_err(io)?);
    let mut output = BufWriter::new(File::create_new(&args[6]).map_err(io)?);
    let mut data = vec![0;80*ticks*channels];
    let mut empty = true;
    while input.read(&mut data[..1]).map_err(io)?!=0 {
        input.read_exact(&mut data[1..]).map_err(|e| format!("incomplete PCM packet: {e}"))?;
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
