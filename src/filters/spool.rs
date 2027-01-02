//! Fixed-size records keep the index implicit, even for very long clips.
use super::{bad,limit,Format,Frame,R,Timed,deinterlace::Scan};
use std::fs::{File,OpenOptions,remove_file};
use std::io::{Read,Seek,SeekFrom,Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64,Ordering};

fn io(e:std::io::Error) -> crate::PErr { bad(&format!("video scratch file: {e}")) }

pub(super) struct Spool {
    file:File,
    path:PathBuf,
    format:Format,
    start:i64,
    end:i64,
    size:u64,
    count:u64,
}

impl Drop for Spool {
    fn drop(&mut self) { let _ = remove_file(&self.path); }
}

impl Spool {
    pub fn new(v:&Timed) -> R<Self> {
        static NEXT:AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir();
        for _ in 0..128 {
            let serial = NEXT.fetch_add(1,Ordering::Relaxed);
            let path = dir.join(format!("omva-video-{}-{serial}.tmp",std::process::id()));
            let mut opts = OpenOptions::new();
            opts.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts,0o600);
            match opts.open(&path) {
                Ok(file)=>return Ok(Self {file,path,format:v.frame.format,start:v.pts,end:v.pts,size:0,count:0}),
                Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>return Err(io(e)),
            }
        }
        Err(limit("choose a temporary directory with a free video scratch filename"))
    }

    pub fn append(&mut self,v:&Timed) -> R<()> {
        if v.pts<self.end { return Err(bad("supply non-overlapping frames in display order")); }
        let data = v.frame.bytes()?;
        self.size = 18+data.len() as u64;
        self.end = v.end()?;
        self.file.write_all(&v.pts.to_le_bytes()).map_err(io)?;
        self.file.write_all(&v.duration.to_le_bytes()).map_err(io)?;
        let scan = match v.scan { None=>0,Some(Scan::Interlaced)=>1,Some(Scan::Progressive)=>2,Some(Scan::Inconclusive)=>3 };
        self.file.write_all(&[scan,v.duplicate.map_or(0,|b| 1+u8::from(b))]).map_err(io)?;
        self.file.write_all(&data).map_err(io)?;
        self.count = self.count.checked_add(1).ok_or_else(|| limit("too many video records"))?;
        Ok(())
    }

    pub fn replay(&mut self,reverse:bool,cycles:usize,emit:&mut dyn FnMut(Timed)->R<()>) -> R<()> {
        let span = i128::from(self.end)-i128::from(self.start);
        let mut data = vec![0;self.size as usize-18];
        let mut meta = [0;18];
        for pass in 0..cycles {
            for i in 0..self.count {
                let index = if reverse { self.count-1-i } else { i };
                let offset = index.checked_mul(self.size).ok_or_else(|| limit("video file offset overflow"))?;
                self.file.seek(SeekFrom::Start(offset)).map_err(io)?;
                self.file.read_exact(&mut meta).map_err(io)?;
                self.file.read_exact(&mut data).map_err(io)?;
                let word = |k:usize| i64::from_le_bytes(std::array::from_fn(|j| meta[k+j]));
                let duration = word(8);
                let original = i128::from(word(0));
                let pts = if reverse {
                    i128::from(self.start)+i128::from(self.end)-original-i128::from(duration)
                } else { original+span*pass as i128 };
                let pts = i64::try_from(pts).map_err(|_| bad("reduce loop count or timestamp scale"))?;
                let mut v = Timed::new(Frame::read(self.format,&data)?,pts,duration);
                v.scan = match meta[16] { 1=>Some(Scan::Interlaced),2=>Some(Scan::Progressive),3=>Some(Scan::Inconclusive),_=>None };
                v.duplicate = match meta[17] { 1=>Some(false),2=>Some(true),_=>None };
                emit(v)?;
            }
        }
        Ok(())
    }
}
