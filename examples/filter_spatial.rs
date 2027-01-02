use omva::filters::{Format,Frame,Layout};
use omva::filters::spatial as video;

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() < 8 { return Err("usage: filter_spatial INPUT OUTPUT WIDTH HEIGHT DEPTH rgb|444|422|420 OPERATION [ARGS]".into()); }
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
        "box"=>video::blur(&input,1,video::Kernel::Box),
        "nlm"=>video::non_local_means(&input,2,1,0.1),
        "rotate"=>video::rotate(&input,args.get(8).ok_or("missing degrees")?.parse().map_err(|_| "invalid degrees")?,[0.0;3]),
        _=>return Err("expected box, nlm or rotate DEGREES".into()),
    }.map_err(|e| e.message)?;
    let bytes = output.bytes().map_err(|e| e.message)?;
    std::fs::write(&args[2],bytes).map_err(|e| e.to_string())
}
