//! Encode planar raw video as a 24 fps IVF stream.
use omva::av1_encoder::Encoder;
use std::fs::File;
use std::io::{Read, Write, BufReader, BufWriter};

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 7 {
        return Err("av1_encode WIDTH HEIGHT DEPTH SAMPLING(0=mono,1=420,2=422,3=444) in.yuv out.ivf".into());
    }
    let w = args[1].parse().map_err(|_| "bad width")?;
    let h = args[2].parse().map_err(|_| "bad height")?;
    let d = args[3].parse().map_err(|_| "bad depth")?;
    let s = args[4].parse().map_err(|_| "bad sampling")?;
    let enc = Encoder::new(w, h, d, s).map_err(|e| format!("{e:?}"))?;
    let io = |e: std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[5]).map_err(io)?);
    let bytes = enc.frame_bytes();
    let len = input.get_ref().metadata().map_err(io)?.len();
    if len == 0 || len % bytes as u64 != 0 { return Err(format!("incomplete AV1 input at byte {len}")); }
    let count = u32::try_from(len / bytes as u64).map_err(|_| "too many frames for IVF")?;
    let mut out = BufWriter::new(File::options().create_new(true).write(true).open(&args[6]).map_err(io)?);
    out.write_all(b"DKIF\0\0\x20\0AV01").map_err(io)?;
    for v in [w,h] { out.write_all(&(v as u16).to_le_bytes()).map_err(io)?; }
    for v in [24,1,count,0] { out.write_all(&v.to_le_bytes()).map_err(io)?; }
    let mut data = Vec::new();
    for start in (0..count).step_by(4) {
        let size = bytes * (count-start).min(4) as usize;
        data.clear();
        input.by_ref().take(size as u64).read_to_end(&mut data).map_err(io)?;
        if data.len() != size { return Err(format!("truncated input at batch starting at {start}")); }
        let units = enc.encode_batch(&data).map_err(|e| format!("batch starting at {start}: {e:?}"))?;
        for (j, unit) in units.iter().enumerate() {
            out.write_all(&(unit.len() as u32).to_le_bytes()).map_err(io)?;
            out.write_all(&(u64::from(start)+j as u64).to_le_bytes()).map_err(io)?;
            out.write_all(unit).map_err(io)?;
        }
    }
    out.flush().map_err(io)
}
