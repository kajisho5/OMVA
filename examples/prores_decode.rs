//! Decode concatenated ProRes frames to raw planar samples.
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 4 { return Err("prores_decode DEPTH input.prores output.yuv".into()); }
    let depth = args[1].parse().map_err(|_| "expected output depth")?;
    let io = |e:std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[2]).map_err(io)?);
    let mut out = BufWriter::new(File::options().create_new(true).write(true).open(&args[3]).map_err(io)?);
    let mut data = Vec::new();
    let mut index = 0u64;
    let mut layout = None;
    loop {
        let mut len = [0;4];
        if input.read(&mut len[..1]).map_err(io)? == 0 { break; }
        input.read_exact(&mut len[1..]).map_err(io)?;
        let size = u32::from_be_bytes(len);
        if !(28..=512*1024*1024).contains(&size) { return Err(format!("frame {index}: size {size}")); }
        data.clear();
        data.extend_from_slice(&len);
        input.by_ref().take(u64::from(size-4)).read_to_end(&mut data).map_err(io)?;
        let frame = omva::prores::decode(&data,depth).map_err(|e| format!("frame {index}: {e:?}"))?;
        if layout.is_some_and(|f| f != frame.format) { return Err(format!("format changed at frame {index}")); }
        layout = Some(frame.format);
        for plane in frame.planes {
            let mut bytes = Vec::with_capacity(plane.len()*2);
            if depth == 8 { bytes.extend(plane.iter().map(|&s| s as u8)); }
            else { for v in plane { bytes.extend_from_slice(&v.to_le_bytes()); } }
            out.write_all(&bytes).map_err(io)?;
        }
        index += 1;
    }
    if index == 0 { return Err("empty ProRes stream".into()); }
    out.flush().map_err(io)
}
