use omva::filters_sound::{sound as dsp,Audio};
use std::io::Read;

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<6 { return Err("usage: filter_sound INPUT.f64le OUTPUT RATE CHANNELS OPERATION [ARG]".into()); }
    let mut data = Vec::new();
    std::fs::File::open(&a[1]).and_then(|file| file.take(8*(1<<25)+1).read_to_end(&mut data))
        .map_err(|e| e.to_string())?;
    if data.len()%8!=0 || data.len()>8*(1<<25) { return Err("invalid raw block length".into()); }
    let input = Audio {
        rate:a[3].parse().map_err(|_| "invalid rate")?,
        channels:a[4].parse().map_err(|_| "invalid channel count")?,
        samples:data.chunks_exact(8).map(|v| {
            let mut word = [0;8];
            word.copy_from_slice(v);
            f64::from_le_bytes(word)
        }).collect(),
    };
    drop(data);
    let output = match a[5].as_str() {
        "fade"=>dsp::fade(&input,0.0,1.0),
        "stereo"=>dsp::stereo(&input),
        "low"=>dsp::eq(&input,dsp::Filter::LowPass,1000.0,0.707),
        "split-join"=>dsp::split(&input).and_then(|v| dsp::join(&v)),
        _=>return Err("expected fade, stereo, low or split-join".into()),
    }.map_err(|e| e.message)?;
    drop(input);
    let bytes:Vec<_> = output.samples.into_iter().flat_map(f64::to_le_bytes).collect();
    std::fs::write(&a[2],bytes).map_err(|e| e.to_string())
}
