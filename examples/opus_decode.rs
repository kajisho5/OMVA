//! IETF test vector packets to interleaved 48 kHz stereo signed 16-bit PCM.
//! Mono is duplicated. The final range is checked before writing each packet.
use std::io::{Read, Write, BufReader, BufWriter};
use std::fs::File;
use omva::opus::Decoder;

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len()!=3 { return Err("usage: opus_decode <in.bit> <out.pcm>".into()); }
    let io = |e: std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[1]).map_err(io)?);
    let mut output = BufWriter::new(File::create_new(&args[2]).map_err(io)?);
    let mut decoder = Decoder::new();
    let mut header = [0;8];
    let mut data = [0;1275*48+100];
    for index in 0u64.. {
        if input.read(&mut header[..1]).map_err(io)?==0 {
            if index==0 { return Err("empty Opus input".into()); }
            return output.flush().map_err(io);
        }
        input.read_exact(&mut header[1..]).map_err(io)?;
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let expected = u32::from_be_bytes(header[4..].try_into().unwrap());
        let bytes = data.get_mut(..size).ok_or_else(|| format!("packet {index}: {size} exceeds example size limit"))?;
        input.read_exact(bytes).map_err(io)?;
        let audio = decoder.decode(bytes).map_err(|e| format!("packet {index}: {}",e.message))?;
        if audio.range!=expected {
            return Err(format!("packet {index}: expected range {expected}, decoded {}",audio.range));
        }
        for pair in audio.samples.chunks_exact(audio.channels) {
            output.write_all(&pair[0].to_le_bytes()).map_err(io)?;
            output.write_all(&pair[audio.channels-1].to_le_bytes()).map_err(io)?;
        }
    }
    unreachable!()
}
