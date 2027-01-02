//! Raw AC-3 or E-AC-3 to interleaved little-endian signed PCM, in speaker order.
use std::{fs::File,io::{BufReader,BufWriter,Read,Write}};
use omva::ac3::{inspect,Decoder};

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len()!=3 { return Err("usage: ac3_decode <in.ac3|in.eac3> <out.pcm>".into()); }
    let io = |e:std::io::Error| e.to_string();
    let mut src=BufReader::new(File::open(&args[1]).map_err(io)?);
    let mut dst=BufWriter::new(File::create_new(&args[2]).map_err(io)?);
    let mut data=[0u8;4096];
    let mut len=0;
    let mut decoder=Decoder::new();
    let mut index=0u64;
    loop {
        while len<data.len() {
            let n=src.read(&mut data[len..]).map_err(io)?;
            if n==0 { break; }
            len+=n;
        }
        if len==0 { break; }
        let h=inspect(&data[..len]).map_err(|e| format!("frame {index}: {}",e.message))?;
        let a=decoder.decode(&data[..h.bytes]).map_err(|e| format!("frame {index}: {}",e.message))?;
        let mut order: Vec<_> = (0..a.planes.len()).collect();
        if matches!(h.mode,3|5|7) { order.swap(1,2); }
        if h.lfe && h.mode>=4 {
            let end=order.len()-1;
            let first=if h.mode&1==1 {3} else {2};
            order[first..=end].rotate_right(1);
        }
        for i in 0..h.blocks*256 {
            for &ch in &order { dst.write_all(&((f64::from(a.planes[ch][i])*32768.0).round() as i16).to_le_bytes()).map_err(io)?; }
        }
        data.copy_within(h.bytes..len,0);
        len-=h.bytes;
        index+=1;
    }
    if index==0 { return Err("empty input".into()); }
    dst.flush().map_err(io)
}
