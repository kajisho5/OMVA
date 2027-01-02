//! Write to a new file. The separate check command reopens small test fixtures.
use omva::{movie::Movie,mxf,pcm_files::Container,ts_writer::Codec,writers,PErr,R};
use std::io::{BufWriter,Write};

fn invalid(msg:&str) -> PErr { PErr::new("corrupt_file","invalid_bitstream",msg) }
fn io(e:std::io::Error) -> PErr { PErr::new("io_error","io_error",e.to_string()) }

fn format(s:&str) -> R<Container> {
    Ok(match s {
        "aiff"=>Container::Aiff,"aifc"=>Container::Aifc,"caf"=>Container::Caf,
        "au"=>Container::Au,"rf64"=>Container::Rf64,"bw64"=>Container::Bw64,
        "w64"=>Container::Wave64,_=>return Err(invalid("unknown writer")),
    })
}

fn write(s:&str,m:&Movie,path:&str) -> R<()> {
    let file = std::fs::OpenOptions::new().create_new(true).write(true).open(path).map_err(io)?;
    let mut out = BufWriter::new(file);
    match s {
        "avi"=>writers::avi::write(m,&mut out)?,
        "flv"=>writers::flv::write(m,&mut out)?,
        "ps"=>writers::mpeg_ps::write(m,&mut out)?,
        "op1a"=>writers::mxf::write(m,&mut out,mxf::Pattern::Op1a)?,
        "opatom"=>writers::mxf::write(m,&mut out,mxf::Pattern::OpAtom)?,
        "ts"=>writers::ts::write(m,&mut out)?,
        "ogg"=>writers::ogg::write(m,&mut out)?,
        _=>writers::pcm::write(m,&mut out,format(s)?)?,
    }
    out.flush().map_err(io)
}

fn check(s:&str,m:&Movie,path:&str) -> R<()> {
    let file = std::fs::File::open(path).map_err(io)?;
    if file.metadata().map_err(io)?.len()>32<<20 { return Err(invalid("use a small verification fixture")); }
    let d = std::fs::read(path).map_err(io)?;
    let count = match s {
        "avi"=>omva::avi::read(&mut std::io::Cursor::new(&d))?.packets.len(),
        "flv"=>{
            let mut n = 0;
            for tag in omva::flv::read(&d)? {
                if tag.media()?.is_some() { tag.pts()?; n+=1; }
            }
            n
        }
        "ts"=>{
            let codecs = m.tracks.iter().map(|t| Ok(match t.codec.as_str() {
                "h264"=>Codec::H264,"hevc"=>Codec::Hevc,"aac"=>Codec::Aac,"ac3"=>Codec::Ac3,
                "mpeg2video"=>Codec::Mpeg2,"mpeg1video"=>Codec::Mpeg1,
                c if c.starts_with("pcm_")=>Codec::Aes3,_=>return Err(invalid("unknown TS test codec")),
            })).collect::<R<Vec<_>>>()?;
            let streams = omva::ts_writer::extract(&d,&codecs)?;
            if streams.iter().any(Vec::is_empty) { return Err(invalid("empty elementary stream")); }
            streams.len()
        }
        "ogg"=>omva::ogg::read(&d)?.packets.len(),
        "ps"=>omva::mpeg_ps::read(&d)?.packets.len(),
        "op1a"|"opatom"=>mxf::read(&d)?.items().iter().filter(|i| i.essence().is_some()).count(),
        _=>{
            let (container,audio) = omva::pcm_files::read(&d)?;
            if container!=format(s)? { return Err(invalid("unexpected PCM container")); }
            audio.data.len()
        }
    };
    if count==0 { return Err(invalid("empty output")); }
    println!("{count}");
    Ok(())
}

fn run(a:&[String]) -> R<()> {
    let [command,name,input,path] = a else { return Err(invalid("expected write|check FORMAT INPUT OUTPUT")); };
    let movie = Movie::open(input)?;
    match command.as_str() {
        "write"=>write(name,&movie,path),
        "check"=>check(name,&movie,path),
        _=>Err(invalid("unknown command")),
    }
}

fn main() -> Result<(),String> {
    run(&std::env::args().skip(1).collect::<Vec<_>>()).map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omva::{input::Input,mux::foreign::{self,Facts,ForeignTrack,Played},movie::{Sample,Samples},mux::new_entries};

    #[test]
    fn draft_pcm() {
        let data:Vec<u8> = (0..4097).flat_map(|v|(v as u32).to_le_bytes()).collect();
        let mut samples = Samples::default();
        samples.push(4097,&Sample {time:0,offset:0,duration:1,size:4,shift:0,sync:true,depends:0,entry:0});
        let track = ForeignTrack {
            handler:*b"soun",entry:new_entries::sound(b"sowt",&[],48000,2,16).unwrap(),timescale:48000,
            samples,played:vec![Played {start:0,media:0,length:4097}],size:(0.,0.),matrix:[1.,0.,0.,1.,0.,0.],
            language:*b"und",language_tag:None,name:String::new(),is_enabled:true,groups:vec![],
        };
        let (input,_) = foreign::movie(Input::from(data.clone()),vec![track],Facts::default()).unwrap();
        let movie = Movie::read_input(input).unwrap();
        let mut out = std::io::Cursor::new(vec![]);
        writers::ogg::write(&movie,&mut out).unwrap();
        let stream = omva::ogg::read(out.get_ref()).unwrap();
        assert_eq!(stream.codec().unwrap(),omva::ogg::Codec::Pcm);
        assert_eq!(stream.packets.last().unwrap().granule,Some(4097));
        assert_eq!(stream.packets[2..].iter().flat_map(|p|p.data.iter().copied()).collect::<Vec<_>>(),data);
    }
}
