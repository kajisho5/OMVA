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
    let mut samples = vec![0;bytes/step];
    for index in 0..length/bytes as u64 {
        input.read_exact(&mut raw).map_err(io)?;
        for (v,b) in samples.iter_mut().zip(raw.chunks_exact(step)) {
            *v = if step == 1 { b[0] as u16 } else { u16::from_le_bytes([b[0],b[1]]) };
        }
        let mut rest = samples.as_slice();
        let mut planes = Vec::new();
        for &size in &sizes {
            let (plane,tail) = rest.split_at(size);
            planes.push(plane);
            rest = tail;
        }
        let au = encoder.encode(&planes).map_err(|e| format!("picture {index}: {}",e.message))?;
        out.write_all(&au).map_err(io)?;
    }
    out.flush().map_err(io)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
