use omva::filters_sound::{resample as dsp,Audio};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<6 { return Err("usage: filter_resample INPUT.f64le OUTPUT RATE CHANNELS OPERATION [ARG]".into()); }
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
    if matches!(a[5].as_str(),"pcm"|"dither") {
        let bits = a.get(6).ok_or("missing depth")?.parse().map_err(|_| "invalid depth")?;
        let pcm = dsp::quantize(&input,bits,(a[5]=="dither").then_some(7)).map_err(|e| e.message)?;
        drop(input);
        let bytes:Vec<_> = pcm.into_iter().flat_map(i32::to_le_bytes).collect();
        return std::fs::write(&a[2],bytes).map_err(|e| e.to_string());
    }
    let output = dsp::resample(&input,a[5].parse().map_err(|_| "invalid target rate")?).map_err(|e| e.message)?;
    drop(input);
    let bytes:Vec<_> = output.samples.into_iter().flat_map(f64::to_le_bytes).collect();
    std::fs::write(&a[2],bytes).map_err(|e| e.to_string())
}
