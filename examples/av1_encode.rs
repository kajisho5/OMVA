//! Encode planar raw video as an IVF stream.
use omva::av1_encoder::{Encoder,LossyEncoder};
use std::fs::File;
use std::io::{Read, Write, BufReader, BufWriter};

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() < 7 {
        return Err("av1_encode WIDTH HEIGHT DEPTH SAMPLING(0=mono,1=420,2=422,3=444) in.yuv out.ivf [--qp 1..255 | --bitrate BPS FPS]".into());
    }
    let w = args[1].parse().map_err(|_| "bad width")?;
    let h = args[2].parse().map_err(|_| "bad height")?;
    let d = args[3].parse().map_err(|_| "bad depth")?;
    let s = args[4].parse().map_err(|_| "bad sampling")?;
    let enc = Encoder::new(w, h, d, s).map_err(|e| format!("{e:?}"))?;
    let mut fps=24;
    let mut lossy=match &args[7..] {
        []=>None,
        _ if s!=1=>return Err("lossy AV1 requires 4:2:0".into()),
        [opt,q] if opt=="--qp"=>Some(LossyEncoder::new(w,h,d,q.parse().map_err(|_| "bad quantizer")?)),
        [opt,bps,f] if opt=="--bitrate"=>{
            fps=f.parse().map_err(|_| "bad frame rate")?;
            Some(LossyEncoder::with_bitrate(w,h,d,bps.parse().map_err(|_| "bad bit rate")?,fps))
        }
        _=>return Err("expected --qp 1..255 or --bitrate BPS FPS".into()),
    }.transpose().map_err(|e| format!("{e:?}"))?;
    let io = |e: std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[5]).map_err(io)?);
    let bytes = enc.frame_bytes();
    let len = input.get_ref().metadata().map_err(io)?.len();
    if len == 0 || len % bytes as u64 != 0 { return Err(format!("incomplete AV1 input at byte {len}")); }
    let count = u32::try_from(len / bytes as u64).map_err(|_| "too many frames for IVF")?;
    // A later batch can still fail the sample-depth check. Publish the
    // declared IVF frame count only with all of its temporal units.
    omva::output::is_free(&args[6]).map_err(|e| e.message)?;
    let mut temp = omva::output::Temporary::create(&args[6]).map_err(|e| e.message)?;
    let mut out = BufWriter::new(&mut temp.file);
    out.write_all(b"DKIF\0\0\x20\0AV01").map_err(io)?;
    for v in [w,h] { out.write_all(&(v as u16).to_le_bytes()).map_err(io)?; }
    for v in [fps,1,count,0] { out.write_all(&v.to_le_bytes()).map_err(io)?; }
    let mut data = Vec::new();
    let mut start=0;
    while start<count {
        let batch=if lossy.is_none() {4} else if start%256==0 {1} else {2.min(256-start%256)};
        let size = bytes * (count-start).min(batch) as usize;
        data.clear();
        input.by_ref().take(size as u64).read_to_end(&mut data).map_err(io)?;
        if data.len() != size { return Err(format!("truncated input at batch starting at {start}")); }
        let units = match &mut lossy {
            Some(e)=>e.encode_batch(&data),
            None=>enc.encode_batch(&data),
        }.map_err(|e| format!("batch starting at {start}: {e:?}"))?;
        for (j, unit) in units.iter().enumerate() {
            out.write_all(&(unit.len() as u32).to_le_bytes()).map_err(io)?;
            out.write_all(&(u64::from(start)+j as u64).to_le_bytes()).map_err(io)?;
            out.write_all(unit).map_err(io)?;
        }
        start+=units.len() as u32;
    }
    out.flush().map_err(io)?;
    drop(out);
    publish(temp, &args[6])
}

fn publish(temp: omva::output::Temporary, path: &str) -> Result<(), String> {
    temp.put_in_place(path, false).map_err(|e| e.message)
}

#[test]
fn another_writer_claimed_the_name_during_encoding() {
    let dir = std::env::temp_dir().join(format!("omva-av1-publish-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let dst = dir.join("movie.ivf");
    let name = dst.to_str().unwrap();
    let temp = omva::output::Temporary::containing(name, b"ours").unwrap();
    std::fs::write(&dst, b"theirs").unwrap();
    assert!(publish(temp, name).is_err());
    assert_eq!(std::fs::read(&dst).unwrap(), b"theirs");
    std::fs::remove_file(dst).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
