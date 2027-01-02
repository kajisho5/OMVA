use std::{env,fs::{read,File},io::{BufWriter,Write}};

fn main() -> Result<(),String> {
    let args: Vec<_>=env::args_os().collect();
    if args.len()!=3 { return Err("usage: mpeg2_decode in.m2v out.yuv".into()); }
    let input=read(&args[1]).map_err(|e| e.to_string())?;
    let mut out=BufWriter::new(File::create(&args[2]).map_err(|e| e.to_string())?);
    omva::mpeg2::decode(&input,|f| {
        for plane in f.planes {
            out.write_all(&plane).map_err(|e| omva::PErr::new("io_error","write_failed",e.to_string()))?;
        }
        Ok(())
    }).map_err(|e| e.message)?;
    out.flush().map_err(|e| e.to_string())
}
