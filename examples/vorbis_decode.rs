use std::{env,fs::{read,File},io::{Write,BufWriter}};

fn main() -> Result<(),String> {
    let args: Vec<_>=env::args_os().collect();
    if args.len()!=3 { return Err("usage: vorbis_decode in.ogg out.f32le (Vorbis channel order)".into()); }
    let data=read(&args[1]).map_err(|e| e.to_string())?;
    let mut out=BufWriter::new(File::create(&args[2]).map_err(|e| e.to_string())?);
    omva::vorbis::decode(&data,|audio| {
        for v in audio.samples {
            out.write_all(&v.to_le_bytes()).map_err(|e| omva::PErr::new("io_error","write_failed",e.to_string()))?;
        }
        Ok(())
    }).map_err(|e| e.message)?;
    out.flush().map_err(|e| e.to_string())
}
