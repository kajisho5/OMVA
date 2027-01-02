use omva::filters::{Format,Frame,Layout};
use omva::filters::color as video;

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() < 8 { return Err("usage: filter_color INPUT OUTPUT WIDTH HEIGHT DEPTH rgb|444|422|420 OPERATION [ARGS]".into()); }
    let f = Format {
        width:args[3].parse().map_err(|_| "invalid width")?,
        height:args[4].parse().map_err(|_| "invalid height")?,
        depth:args[5].parse().map_err(|_| "invalid depth")?,
        layout:match args[6].as_str() {
            "rgb"=>Layout::Rgb,"444"=>Layout::Yuv444,"422"=>Layout::Yuv422,"420"=>Layout::Yuv420,
            _=>return Err("unknown sampling".into()),
        },
    };
    let load = |p:&str| {
        let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
        Frame::read(f,&bytes).map_err(|e| e.message)
    };
    let input = load(&args[1])?;
    use video::{Encoding,Matrix,Hdr,Operation::*};
    let name = args[7].as_str();
    let arg = || args.get(8).ok_or("missing argument");
    let value = || arg()?.parse::<f64>().map_err(|_| "invalid value");
    let op = match name {
        "brightness"=>Brightness(value()?), "contrast"=>Contrast(value()?),
        "gamma"=>Gamma(value()?), "saturation"=>Saturation(value()?),
        "hue"=>HueDegrees(value()?), "temperature"=>TemperatureKelvin(value()?),
        "cube"=>Lut(video::Cube::parse(&std::fs::read_to_string(arg()?).map_err(|e|e.to_string())?)
            .map_err(|e|e.message)?),
        "pq"=>ToSdr(Hdr::Pq), "hlg"=>ToSdr(Hdr::Hlg),
        _=>return Err("unknown operation".into()),
    };
    let matrix = if matches!(op,ToSdr(_)) { Matrix::Bt2020 } else { Matrix::Bt709 };
    let enc = Encoding { matrix,limited:f.layout!=Layout::Rgb };
    let output = video::process(&input,enc,f,enc,&[op]).map_err(|e|e.message)?;
    let bytes = output.bytes().map_err(|e| e.message)?;
    std::fs::write(&args[2],bytes).map_err(|e| e.to_string())
}
