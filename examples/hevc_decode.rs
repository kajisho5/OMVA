// Decode Annex B HEVC to planar samples in display order.
use omva::hevc::{access_units, Decoder, Frame};
use std::io::{BufWriter, Write};
use std::path::Path;

fn write(out: &mut impl Write, frames: Vec<Frame>) -> omva::R<()> {
    for frame in frames {
        for (i, plane) in frame.planes.iter().enumerate() {
            let bytes = frame.depths[(i != 0) as usize].div_ceil(8) as usize;
            for value in plane {
                out.write_all(&value.to_le_bytes()[..bytes])
                    .map_err(|e| omva::PErr::new("io_error", "write_failed", e.to_string()))?;
            }
        }
    }
    Ok(())
}

fn run(input: &Path, output: &Path) -> Result<(), String> {
    if input == Path::new("--check") {
        let data = std::fs::read(output).map_err(|e| e.to_string())?;
        let mut decoder = Decoder::new();
        decoder.require_hashes();
        let mut count = 0;
        access_units(&data, |au| {
            count += decoder.decode(au)?.len();
            Ok(())
        }).map_err(|e| omva::err_json(&e))?;
        count += decoder.finish().map_err(|e| omva::err_json(&e))?.len();
        if count == 0 { return Err("no pictures to check".into()); }
        println!("verified {count} pictures");
        return Ok(());
    }
    let data = std::fs::read(input).map_err(|e| e.to_string())?;
    let mut out = BufWriter::new(std::fs::File::create(output).map_err(|e| e.to_string())?);
    let mut decoder = Decoder::new();
    access_units(&data, |au| write(&mut out, decoder.decode(au)?))
        .and_then(|_| write(&mut out, decoder.finish()?)).map_err(|e| omva::err_json(&e))?;
    out.flush().map_err(|e| e.to_string())
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 {
        eprintln!("usage: hevc_decode <in.bit> <out.yuv> | hevc_decode --check <in.bit>");
        std::process::exit(2);
    }
    if let Err(e) = run(args[1].as_ref(), args[2].as_ref()) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
