// Decode a native FLAC file to the byte sequence specified in RFC 9639, section 8.2.
use omva::flac::{frames, Decoder};
use std::io::{BufWriter, Write};

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 {
        return Err("usage: flac_decode <in.flac> <out.raw>".into());
    }
    let file = std::fs::read(&args[1]).map_err(|e| e.to_string())?;
    let (info, ranges) = frames(&file).map_err(|e| omva::err_json(&e))?;
    let width = info.bits_per_sample.div_ceil(8) as usize;
    let mut channels = vec![Vec::new(); info.channels];
    let mut decoder = Decoder::new(info);
    let mut out = BufWriter::new(std::fs::File::create(&args[2]).map_err(|e| e.to_string())?);
    for range in ranges {
        for channel in &mut channels {
            channel.clear();
        }
        decoder.decode(&file[range], &mut channels).map_err(|e| omva::err_json(&e))?;
        for i in 0..channels[0].len() {
            for channel in &channels {
                out.write_all(&channel[i].to_le_bytes()[..width]).map_err(|e| e.to_string())?;
            }
        }
    }
    out.flush().map_err(|e| e.to_string())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
