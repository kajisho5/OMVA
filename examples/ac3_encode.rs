//! 16-bit little-endian interleaved mono, stereo or FL FR FC LFE SL SR to AC-3.
use std::{fs::File,io::{BufReader,BufWriter,Read,Write}};
use omva::ac3::Encoder;

fn main() -> Result<(),String> {
    let args: Vec<_>=std::env::args_os().collect();
    if args.len()!=6 { return Err("usage: ac3_encode <Hz> <channels> <kbps> <in.pcm> <out.ac3>".into()); }
    let number=|i:usize| args[i].to_string_lossy().parse::<usize>().map_err(|_| format!("invalid argument {i}"));
    let channels=number(2)?;
    let mut encoder=Encoder::new(number(1)?,channels,number(3)?).map_err(|e| e.message)?;
    let io=|e:std::io::Error| e.to_string();
    let mut src=BufReader::new(File::open(&args[4]).map_err(io)?);
    let mut dst=BufWriter::new(File::create_new(&args[5]).map_err(io)?);
    let mut data=vec![0;3072*channels];
    let mut empty=true;
    while src.read(&mut data[..1]).map_err(io)?!=0 {
        src.read_exact(&mut data[1..]).map_err(|e| format!("incomplete PCM frame: {e}"))?;
        let pcm=data.chunks_exact(2).map(|v| i16::from_le_bytes([v[0],v[1]])).collect::<Vec<_>>();
        let frame=encoder.encode(&pcm).map_err(|e| e.message)?;
        dst.write_all(&frame).map_err(io)?;
        empty=false;
    }
    if empty { return Err("empty PCM input".into()); }
    dst.flush().map_err(io)
}
