//! Decode Annex B to cropped planar samples in coded component order.
use std::io::{BufWriter,Write};

fn main()->Result<(),String> {
    let args:Vec<_>=std::env::args_os().collect();
    if args.len()!=3 {return Err("h264_high_decode input.264 output.yuv".into());}
    let data=std::fs::read(&args[1]).map_err(|e|e.to_string())?;
    let mut out=BufWriter::new(std::fs::File::options().create_new(true).write(true)
        .open(&args[2]).map_err(|e|e.to_string())?);
    let result=omva::h264::high::decode_annex_b(&data,|frame| {
        for plane in frame.planes {
            out.write_all(&plane.bytes()).map_err(|e| omva::PErr::new("io_error","write_failed",e.to_string()))?;
        }
        Ok(())
    });
    result.map_err(|e|format!("{e:?}"))?;
    out.flush().map_err(|e|e.to_string())
}
