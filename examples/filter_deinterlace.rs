use omva::filters::{Format,Frame,Layout};
use omva::filters::deinterlace as video;

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() < 8 { return Err("usage: filter_deinterlace INPUT OUTPUT WIDTH HEIGHT DEPTH rgb|444|422|420 OPERATION [ARGS]".into()); }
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
    let output = match args[7].as_str() {
        "weave"=>{
            let [a,b] = video::separate(&input,video::Parity::Top).map_err(|e| e.message)?;
            video::weave(&a,&b).map_err(|e| e.message)?
        }
        "double"=>{
            let previous = load(args.get(8).ok_or("missing previous")?)?;
            let next = load(args.get(9).ok_or("missing next")?)?;
            let [a,b] = video::double_rate(&previous,&input,&next,video::Parity::Top,0).map_err(|e| e.message)?;
            let mut bytes = a.bytes().map_err(|e| e.message)?;
            bytes.extend(b.bytes().map_err(|e| e.message)?);
            return std::fs::write(&args[2],bytes).map_err(|e| e.to_string());
        }
        _=>return Err("expected weave or double PREVIOUS NEXT".into()),
    };
    let bytes = output.bytes().map_err(|e| e.message)?;
    std::fs::write(&args[2],bytes).map_err(|e| e.to_string())
}
