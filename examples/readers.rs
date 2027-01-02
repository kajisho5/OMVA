//! Print the movie edits and packets, reading sample data in fixed blocks.
use omva::pcm_files_file;
use omva::mxf_file;
use omva::mpeg_ps_file;
use omva::flv_file;
use omva::{avi_file,ogg_file};
use omva::{input::{Input,Source},movie::Movie,mux::foreign::Foreign,PErr,R};
use std::io::{self,Write};

fn reader(s:&str,input:Input) -> R<(Input,Foreign)> {
    match s {
        "pcm_files" if pcm_files_file::is_pcm_files(&input)?=>pcm_files_file::read(input),
        "mxf" if mxf_file::is_mxf(&input)?=>mxf_file::read(input),
        "mpeg_ps" if mpeg_ps_file::is_mpeg_ps(&input)?=>mpeg_ps_file::read(input),
        "flv" if flv_file::is_flv(&input)?=>flv_file::read(input),
        "avi" if avi_file::is_avi(&input)?=>avi_file::read(input),
        "ogg" if ogg_file::is_ogg(&input)?=>ogg_file::read(input),
        _=>Err(PErr::new("corrupt_file","invalid_bitstream","wrong input signature")),
    }
}

fn output(s:&str,path:&str) -> R<()> {
    let (input,foreign) = reader(s,Input::open(path)?)?;
    let movie = Movie::read_input(input)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    let error = |e:io::Error| PErr::new("io_error","io_error",e.to_string());
    writeln!(out,"M {} {} {:?}",foreign.format,movie.timescale,foreign.lost()).map_err(error)?;
    let mut buf = [0;16384];
    for (i,t) in movie.tracks.iter().enumerate() {
        writeln!(out,"T {i} {} {} {}",t.kind,t.codec,t.timescale).map_err(error)?;
        for e in t.edits.iter().flatten() {
            writeln!(out,"E {} {}",e.segment_duration,e.media_time).map_err(error)?;
        }
        for sample in t.samples.iter() {
            writeln!(out,"P {} {} {} {}",sample.time,sample.shift,sample.duration,sample.size).map_err(error)?;
            let mut at = sample.offset;
            let mut left = sample.size as usize;
            while left>0 {
                let n = left.min(buf.len());
                movie.input().read_at(at,&mut buf[..n])?;
                out.write_all(&buf[..n]).map_err(error)?;
                at += n as u64;
                left -= n;
            }
        }
    }
    out.flush().map_err(error)
}

fn main() -> Result<(),String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len()!=2 { return Err("usage: readers FORMAT INPUT".into()); }
    output(&args[0],&args[1]).map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omva::mxf::{write_pcm,Pattern};

    #[test]
    fn audio_clips() {
        let pcm = [0x5a,0x24,0x78,0x36].repeat(3840);
        for op in [Pattern::Op1a,Pattern::OpAtom] {
            let mut prefix = [0x80;15];
            prefix[14] = u8::from(op==Pattern::OpAtom);
            let file = write_pcm(op,prefix,2,16,&pcm).unwrap();
            let (input,_) = reader("mxf",file.into()).unwrap();
            let m = Movie::read_input(input).unwrap();
            assert_eq!(m.tracks[0].samples.length(),3840);
            let mut data = vec![];
            for s in m.tracks[0].samples.iter() {
                data.extend(m.input().bytes(s.offset,s.size as usize).unwrap());
            }
            assert_eq!(data,pcm);
        }
    }

    struct Sparse(Vec<u8>);
    impl Source for Sparse {
        fn length(&self) -> u64 { self.0.len() as u64+(8<<30) }
        fn read_at(&self,at:u64,data:&mut [u8]) -> R<()> {
            assert!(data.len()<=48);
            self.0.as_slice().read_at(at,data)
        }
    }

    #[test]
    fn large_pcm_needs_no_audio_reads() {
        for signature in [b"RF64",b"BW64"] {
            let mut header = omva::wav::header(48000,2,16,1<<31);
            header[..4].copy_from_slice(signature);
            let source = Input::made(std::sync::Arc::new(Sparse(header)));
            let (input,f) = reader("pcm_files",source).unwrap();
            assert!(f.size>8<<30);
            let m = Movie::read_input(input).unwrap();
            assert_eq!(m.tracks[0].samples.length(),1<<31);
            assert_eq!(m.tracks[0].samples.iter().map(|s| u64::from(s.size)).sum::<u64>(),8<<30);
        }
    }
}
