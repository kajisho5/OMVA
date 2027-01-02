use std::{env,fs};

fn main() -> Result<(),String> {
    let args: Vec<_>=env::args_os().collect();
    if args.len()!=7 {
        return Err("usage: mpeg2_encode width height 420|422 q in.yuv out.m2v".into());
    }
    let number=|i: usize| args[i].to_string_lossy().parse::<usize>().map_err(|e| e.to_string());
    let chroma=match number(3)? { 420 => 1,422 => 2,_ => return Err("expected 420 or 422".into()) };
    let raw=fs::read(&args[5]).map_err(|e| e.to_string())?;
    let data=omva::mpeg2::encode(number(1)?,number(2)?,chroma,number(4)?,&raw).map_err(|e| e.message)?;
    fs::write(&args[6],data).map_err(|e| e.to_string())
}
