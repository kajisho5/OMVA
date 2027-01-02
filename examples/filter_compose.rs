use omva::filters::{Format,Frame,Layout};
use omva::filters::compose as video;

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().collect();
    if args.len() < 8 { return Err("usage: filter_compose INPUT OUTPUT WIDTH HEIGHT DEPTH rgb|444|422|420 OPERATION [ARGS]".into()); }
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
        "fade"=>video::paint(&input,[0.0;3],video::Paint::Fade(0.5)),
        "bars"=>video::signal(f,video::Pattern::Bars),
        "pair"=>video::tile(&[&input,&load(args.get(8).ok_or("missing second frame")?)?],2),
        "wipe"=>video::transition(&input,&load(args.get(8).ok_or("missing second frame")?)?,0.4,video::Transition::WipeRight),
        _=>return Err("expected fade, bars, pair or wipe".into()),
    }.map_err(|e| e.message)?;
    let bytes = output.bytes().map_err(|e| e.message)?;
    std::fs::write(&args[2],bytes).map_err(|e| e.to_string())
}
