//! Planar YUV (little-endian above eight bits) to HEVC Annex B.
use omva::hevc_encoder::{Encoder,Format};
use std::{env,fs::File,io::{BufWriter,Read,Write}};

fn run() -> Result<(),String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 6 {
        return Err("usage: hevc_encode <width> <height> <depth> <chroma_format_idc> <input.yuv> <output.bit>".into());
    }
    let number = |i:usize| args[i].to_str().and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| format!("invalid numeric argument {}",i+1));
    let f = Format { width:number(0)?,height:number(1)?,depth:number(2)?,chroma_format:number(3)? };
    let sizes = f.sizes().map_err(|e| e.message)?;
    let step = 1+(f.depth > 8) as usize;
    let bytes = sizes.iter().sum::<usize>()*step;
    let io = |e:std::io::Error| e.to_string();
    let mut input = File::open(&args[4]).map_err(io)?;
    let length = input.metadata().map_err(io)?.len();
    if length == 0 || !length.is_multiple_of(bytes as u64) { return Err("empty or partial HEVC input picture".into()); }
    let mut out = BufWriter::new(File::create_new(&args[5]).map_err(io)?);
    let mut encoder = Encoder::new(f).map_err(|e| e.message)?;
    let mut raw = vec![0;bytes];
    let count = length/bytes as u64;
    let group = 4.min(1+(48*1024*1024)/(bytes/step));
    let mut index = 0;
    while index < count {
        let n = (count-index).min(group as u64) as usize;
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            input.read_exact(&mut raw).map_err(io)?;
            let data: Vec<u16> = if step == 1 { raw.iter().map(|&v| v as u16).collect() }
                else { raw.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect() };
            samples.push(data);
        }
        let planes: Vec<Vec<_>> = samples.iter().map(|frame| {
            let mut rest = frame.as_slice();
            sizes.iter().map(|&size| rest.split_off(..size).unwrap()).collect()
        }).collect();
        let frames: Vec<_> = planes.iter().map(Vec::as_slice).collect();
        let aus = encoder.encode_batch(&frames).map_err(|e| format!("batch at picture {index}: {}",e.message))?;
        for au in aus { out.write_all(&au).map_err(io)?; }
        index += n as u64;
    }
    out.flush().map_err(io)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
