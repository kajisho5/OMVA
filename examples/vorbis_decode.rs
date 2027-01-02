use std::{env,fs::{read,File},io::{Write,BufWriter}};

fn main() -> Result<(),String> {
    let args: Vec<_>=env::args_os().collect();
    if args.len()!=3 { return Err("usage: vorbis_decode in.ogg out.f32le (Vorbis channel order)".into()); }
    let data=read(&args[1]).map_err(|e| e.to_string())?;
    let path=std::path::Path::new(&args[2]);
    // A late page can still invalidate the stream. Publish only flushed PCM.
    let mut name=path.file_name().ok_or("missing output file name")?.to_owned();
    name.push(format!(".{}.tmp",std::process::id()));
    let temp=path.with_file_name(name);
    let file=File::create_new(&temp).map_err(|e| e.to_string())?;
    let result=write_pcm(&data,file).and_then(|()|
        std::fs::rename(&temp,path).map_err(|e| e.to_string()));
    if result.is_err() { let _=std::fs::remove_file(temp); }
    result
}

fn write_pcm(data:&[u8],file:File) -> Result<(),String> {
    let mut out=BufWriter::new(file);
    let mut format=None;
    omva::vorbis::decode(data,|audio| {
        // Appendix A permits chaining. Raw f32le cannot signal format changes.
        let current=(audio.rate,audio.channels);
        if format.is_some_and(|old| old!=current) {
            return Err(omva::PErr::new("unsupported_format","unsupported_format",
                "Vorbis sample rate or channel count changed between links"));
        }
        format=Some(current);
        for v in audio.samples {
            out.write_all(&v.to_le_bytes()).map_err(|e| omva::PErr::new("io_error","write_failed",e.to_string()))?;
        }
        Ok(())
    }).map_err(|e| e.message)?;
    out.flush().map_err(|e| e.to_string())
}
