use std::{env,fs::{read,File},io::{BufWriter,Write}};
use omva::vp8::{ivf,Decoder};

fn main() -> Result<(),String> {
    let args: Vec<_>=env::args_os().collect();
    if args.len()!=3 { return Err("usage: vp8_decode in.ivf out.yuv".into()); }
    let input=read(&args[1]).map_err(|e| e.to_string())?;
    let mut out=BufWriter::new(File::create(&args[2]).map_err(|e| e.to_string())?);
    let mut decoder=Decoder::new();
    ivf(&input,|data| {
        if let Some(f)=decoder.decode(data)? {
            for plane in f.planes {
                out.write_all(&plane).map_err(|e| omva::PErr::new("io_error","write_failed",e.to_string()))?;
            }
        }
        Ok(())
    }).map_err(|e| e.message)?;
    out.flush().map_err(|e| e.to_string())
}
