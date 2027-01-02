//! Raw blocks and self-contained audio files. PCM is interleaved signed 16-bit little endian.
use omva::adpcm::{Adpcm,AudioFile,XaDisc,XaTrack,Codec,Codec::*};
use std::{error::Error,fs,io::Write};

type Result<T> = std::result::Result<T,Box<dyn Error>>;
fn checked<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }
fn save(path:&str,p:&[u8]) -> Result<()> {
    fs::File::create_new(path)?.write_all(p)?;
    Ok(())
}
fn samples(data:&[u8]) -> Result<Vec<i16>> {
    if !data.len().is_multiple_of(2) { return Err("partial PCM sample".into()); }
    Ok(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0],b[1]])).collect())
}
fn bytes(pcm:&[i16]) -> Vec<u8> { pcm.iter().flat_map(|p| p.to_le_bytes()).collect() }

fn codec(name:&str) -> Result<Codec> {
    Ok(match name {
        "ima"=>Ima,"ms"=>Microsoft,"yamaha"=>Yamaha,"ima4"=>QuickTime,"oki"=>Oki,"xa"=>Xa,
        _=>return Err("unknown codec".into()),
    })
}

fn main() -> Result<()> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let arg = |i:usize| args.get(i).map(String::as_str).ok_or("missing argument");
    let data = fs::read(arg(1)?)?;
    let dst = arg(2)?;
    if arg(0)?=="disc" {
        let xa = checked(XaDisc::read(&data))?;
        println!("{:?}",xa.tracks());
        return save(dst,&bytes(&checked(xa.decode(arg(3)?.parse()?))?));
    }
    if arg(0)?=="read" {
        let file = checked(AudioFile::read(&data))?;
        println!("{:?} {} Hz {} channels {} frames",file.config().codec(),file.rate(),file.channels(),file.frames());
        let mut output = fs::File::create_new(dst)?;
        for packet in file.packets(args.get(3).is_some_and(|s| s=="padded")) {
            output.write_all(&bytes(&checked(packet)?))?;
        }
        return Ok(());
    }
    let name = codec(arg(3)?)?;
    let channels = arg(4)?.parse()?;
    let bits = arg(5)?.parse()?;
    let mut stream = checked(checked(Adpcm::new(name,channels))?.with_bits(bits))?;
    if arg(0)?=="write" {
        let rate = arg(6)?.parse()?;
        let pcm = samples(&data)?;
        if args.len()>8 { checked(stream.predictors(Some([arg(8)?.parse()?,arg(9)?.parse()?])))?; }
        if name==Xa {
            let track = XaTrack { file:1,channel:0,channels,bits,rate,emphasis:false };
            let choice = if args.len()>8 { Some([arg(8)?.parse()?,arg(9)?.parse()?]) } else { None };
            return save(dst,&checked(track.write(&pcm,choice,arg(7)?=="riff"))?);
        }
        let file = if name==QuickTime { stream.write_caf(&pcm,rate) }
            else { stream.write_wave(&pcm,rate,arg(7)?.parse()?) };
        return save(dst,&checked(file)?);
    }
    let size:usize = arg(6)?.parse()?;
    let count = checked(stream.block_frames(size))?*channels;
    let mut out = Vec::new();
    match arg(0)? {
        "unpack" => {
            if !data.len().is_multiple_of(size) { return Err("short ADPCM input".into()); }
            for p in data.chunks_exact(size) {
                let mut decoded = checked(stream.decode(p))?;
                if name==Oki { for x in &mut decoded { *x*=16; } }
                out.extend(bytes(&decoded));
            }
        },
        "pack" => {
            if args.len()>7 { checked(stream.predictors(Some([arg(7)?.parse()?,arg(8)?.parse()?])))?; }
            let mut pcm = samples(&data)?;
            if name==Oki { for x in &mut pcm { *x>>=4; } }
            if !pcm.len().is_multiple_of(count) { return Err("partial PCM input block".into()); }
            for p in pcm.chunks_exact(count) { out.extend(checked(stream.encode(p))?); }
        },
        _=>return Err("expected pack or unpack".into()),
    }
    if out.is_empty() { return Err("empty input".into()); }
    save(dst,&out)
}
