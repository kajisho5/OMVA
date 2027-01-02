//! Stream raw Layer I or II frames to interleaved s16le, or encode
//! interleaved PCM as Layer II. No container, tags or implicit trimming.
#[path="../src/mpeg_audio_codec/mod.rs"]
mod codec;
pub use omva::{math,mpeg_audio};
use omva::input::{Input,Source};
use omva::output::{differs_from,write_failed,Temporary};
use omva::{PErr,R};
use std::io::Write;

fn bad(pos:u64, text:&str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",format!("audio at byte {pos}: {text}"))
}

fn failure(text:&str) -> PErr {
    PErr::new("io_error","backend_failure",text)
}

fn usage() -> PErr {
    PErr::new("invalid_argument","invalid_request",
        "mpeg_audio_codec decode INPUT.mp1|INPUT.mp2 OUTPUT.s16le [--free-bytes N] | encode RATE CHANNELS KBPS INPUT.s16le OUTPUT.mp2 [--crc] [--mode stereo|dual|4|8|12|16] | --check-corrupt INPUT.batch")
}

fn decode(input:&Input, out:&mut impl Write, free_bytes:Option<usize>) -> R<()> {
    let mut decoder=codec::Decoder::default();
    let mut pos=0;
    let mut first:Option<mpeg_audio::Header>=None;
    let mut bytes=[0;4608];
    while pos<input.length() {
        if input.length()-pos<4 { return Err(bad(pos,"incomplete frame header")); }
        let mut head=[0;4];
        input.read_at(pos,&mut head)?;
        // The codec validates the unpadded slot count and applies this
        // frame's padding bit before any read proportional to its size.
        let header=codec::frame_header(&head,free_bytes).map_err(|mut e| {
            e.message=format!("audio at byte {pos}: {}",e.message);
            e
        })?;
        if first.is_some_and(|h| !h.matches(&header)) {
            return Err(bad(pos,"layer, sample rate or channel count changed"));
        }
        first=Some(header);
        let n=u64::from(header.length);
        if n>input.length()-pos { return Err(bad(pos,"truncated frame")); }
        let frame=input.bytes(pos,n as usize)?;
        let pcm=decoder.decode(&frame).map_err(|mut e| {
            e.message=format!("audio at byte {pos}: {}",e.message);
            e
        })?;
        if pcm.len()!=header.samples() as usize*usize::from(header.channels) {
            return Err(failure("wrong decoded sample count"));
        }
        let block=&mut bytes[..2*pcm.len()];
        for (dst,x) in block.chunks_exact_mut(2).zip(pcm) {
            dst.copy_from_slice(&x.to_le_bytes());
        }
        out.write_all(block).map_err(write_failed)?;
        pos+=n;
    }
    if first.is_none() { return Err(bad(0,"empty elementary stream")); }
    Ok(())
}

fn encode(input:&Input, out:&mut impl Write, rate:u32, channels:u8, kbps:u32,
          crc:bool, mode:Option<codec::StereoMode>) -> R<()> {
    let mut encoder=codec::Encoder::new(rate,channels,kbps)?.with_crc(crc);
    if let Some(mode)=mode { encoder=encoder.with_mode(mode)?; }
    let n=1152*usize::from(channels);
    let size=(2*n) as u64;
    let end=input.length();
    if end==0 || end%size!=0 {
        return Err(bad(end,"s16le input needs one or more whole blocks of 1152 samples per channel"));
    }
    let mut bytes=[0;4608];
    let mut pcm=[0;2304];
    let mut pos=0;
    while pos<end {
        input.read_at(pos,&mut bytes[..2*n])?;
        for (sample,pair) in pcm[..n].iter_mut().zip(bytes.chunks_exact(2)) {
            *sample=i16::from_le_bytes([pair[0],pair[1]]);
        }
        let frame=encoder.encode(&pcm[..n])?;
        let h=mpeg_audio::Header::read(&frame).ok_or_else(|| failure("invalid encoded header"))?;
        if h.layer!=2 || h.sample_rate!=rate || h.channels!=channels || h.bit_rate/1000!=kbps ||
            h.length as usize!=frame.len() || (frame[1]&1==0)!=crc {
            return Err(failure("encoded frame does not match the requested format"));
        }
        out.write_all(&frame).map_err(write_failed)?;
        pos+=size;
    }
    Ok(())
}

// Every batch record consists of a u32 little-endian length and a
// deliberately corrupt raw frame. Reject broken test framing separately.
fn check_corrupt(input:&Input) -> R<u64> {
    let mut pos=0;
    let mut rejected=0;
    while pos<input.length() {
        if input.length()-pos<4 { return Err(bad(pos,"short batch length")); }
        let mut prefix=[0;4];
        input.read_at(pos,&mut prefix)?;
        pos+=4;
        let n=u64::from(u32::from_le_bytes(prefix));
        if n==0 || n>input.length()-pos || n>4096 { return Err(bad(pos,"invalid batch record size")); }
        let frame=input.bytes(pos,n as usize)?;
        match codec::Decoder::default().decode(&frame) {
            Err(e) if e.category=="corrupt_file" && e.code=="invalid_bitstream" && !e.message.is_empty() => {
                rejected+=1;
            }
            Err(e) => return Err(e),
            Ok(_) => return Err(failure(&format!("accepted corrupt packet {rejected} at byte {pos}"))),
        }
        pos+=n;
    }
    if rejected==0 { return Err(bad(0,"empty test batch")); }
    Ok(rejected)
}

fn options(tail:&[String]) -> R<(bool,Option<codec::StereoMode>)> {
    let mut args=tail.iter();
    let mut crc=false;
    let mut mode=None;
    while let Some(opt)=args.next() {
        match opt.as_str() {
            "--crc" if !crc => crc=true,
            "--mode" if mode.is_none() => mode=Some(match args.next().ok_or_else(usage)?.as_str() {
                "stereo" => codec::StereoMode::Stereo,
                "dual" => codec::StereoMode::Dual,
                n @ ("4"|"8"|"12"|"16") => codec::StereoMode::Joint(n.parse().map_err(|_| usage())?),
                _ => return Err(usage()),
            }),
            _ => return Err(usage()),
        }
    }
    Ok((crc,mode))
}

fn run() -> R<()> {
    let args:Vec<_>=std::env::args_os().skip(1).map(|s| s.into_string().map_err(|_| usage())).collect::<R<_>>()?;
    let (src,dst,params,free_bytes)=match args.as_slice() {
        [op,file] if op=="--check-corrupt" => {
            let n=check_corrupt(&Input::open(file)?)?;
            return writeln!(std::io::stdout().lock(),"{{\"rejected\":{n}}}").map_err(write_failed);
        }
        [op,src,dst] if op=="decode" => (src,dst,None,None),
        [op,src,dst,flag,n] if op=="decode" && flag=="--free-bytes" =>
            (src,dst,None,Some(n.parse().map_err(|_| usage())?)),
        [op,rate,channels,kbps,src,dst,tail @ ..] if op=="encode" => {
            let (crc,mode)=options(tail)?;
            let params=(rate.parse().map_err(|_| usage())?,channels.parse().map_err(|_| usage())?,
                kbps.parse().map_err(|_| usage())?,crc,mode);
            (src,dst,Some(params),None)
        }
        _ => return Err(usage()),
    };
    differs_from(dst,&[src])?;
    let input=Input::open(src)?;
    let mut output=Temporary::create(dst)?;
    match params {
        Some((rate,channels,kbps,crc,mode)) => encode(&input,&mut output.file,rate,channels,kbps,crc,mode)?,
        None => decode(&input,&mut output.file,free_bytes)?,
    }
    output.put_in_place(dst,true)
}

fn main() {
    if let Err(e)=run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}
