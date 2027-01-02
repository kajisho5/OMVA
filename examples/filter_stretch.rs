use omva::filters_sound::{Audio,stretch as dsp};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<6 { return Err("usage: filter_stretch INPUT.f64le OUTPUT RATE CHANNELS OPERATION [ARG]".into()); }
    let data = std::fs::read(&a[1]).map_err(|e| e.to_string())?;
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
    let value = a.get(6).ok_or("missing factor")?.parse().map_err(|_| "invalid factor")?;
    let output = match a[5].as_str() {
        "tempo"=>dsp::tempo(&input,value),
        "pitch"=>dsp::pitch(&input,value),
        "gain"=>dsp::auto_gain(&input,value,16.0,100.0),
        _=>return Err("expected tempo, pitch or gain".into()),
    }.map_err(|e| e.message)?;
    drop(input);
    let bytes:Vec<_> = output.samples.into_iter().flat_map(f64::to_le_bytes).collect();
    std::fs::write(&a[2],bytes).map_err(|e| e.to_string())
}
