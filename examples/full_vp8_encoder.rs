//! Raw planar YUV420 from stdin to an IVF file on stdout at 30 fps.
//! Arguments: width height frames q0..q127|b<bits-per-second> auto|0..63 [reconstruction.yuv]
use omva::vp8_encoder::{Encoder,LoopFilter,Rate};
use std::io::{self,Read,Seek,Write};

// Keep incomplete streams private until both the last frame and EOF
// have been checked. Disk usage follows output size, RAM stays bounded.
struct Pending {
    file:std::fs::File,
    path:std::path::PathBuf,
}

impl Pending {
    fn new() -> io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).read(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options,0o600);
        for i in 0..128 {
            let path = std::env::temp_dir().join(format!("omva-vp8-{}-{i}",std::process::id()));
            match options.open(&path) {
                Ok(file)=>return Ok(Self {file,path}),
                Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn publish(&mut self,mut destination:impl Write) -> io::Result<()> {
        self.file.rewind()?;
        io::copy(&mut self.file,&mut destination)?;
        destination.flush()
    }
}

impl Drop for Pending {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.path); }
}

fn main() -> Result<(),Box<dyn std::error::Error>> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    if !(5..=6).contains(&args.len()) { return Err("expected width height frames qN|bN auto|level [reconstruction]".into()); }
    let (w,h,count) = (args[0].parse::<usize>()?,args[1].parse::<usize>()?,args[2].parse::<u32>()?);
    let rate = if let Some(q) = args[3].strip_prefix('q') { Rate::Quality(q.parse()?) }
        else { Rate::Bitrate { bits_per_second:args[3].strip_prefix('b').ok_or("expected q or b")?.parse()?,fps_num:30,fps_den:1 } };
    let filter = if args[4]=="auto" { LoopFilter::Auto } else { LoopFilter::Level(args[4].parse()?) };
    let mut enc = Encoder::new(w,h,rate,filter).map_err(|e| format!("{e:?}"))?;
    if count==0 { return Err("expected at least one frame".into()); }
    let mut reference = args.get(5).map(|_| Pending::new()).transpose()?;
    let mut stream = Pending::new()?;
    let out = &mut stream.file;
    let mut input = io::stdin().lock();
    out.write_all(b"DKIF\0\0\x20\0VP80")?;
    out.write_all(&(w as u16).to_le_bytes())?;
    out.write_all(&(h as u16).to_le_bytes())?;
    for n in [30,1,count,0] { out.write_all(&n.to_le_bytes())?; }
    let (y,c) = (w*h,w.div_ceil(2)*h.div_ceil(2));
    let mut data = vec![0;y+2*c];
    for i in 0..count {
        input.read_exact(&mut data)?;
        let packet = enc.encode([&data[..y],&data[y..y+c],&data[y+c..]],false).map_err(|e| format!("{e:?}"))?;
        out.write_all(&(packet.len() as u32).to_le_bytes())?;
        out.write_all(&u64::from(i).to_le_bytes())?;
        out.write_all(&packet)?;
        if let Some(f) = &mut reference { f.file.write_all(&enc.reconstruction().ok_or("no reference")?)?; }
        eprintln!("{} {} {:?}",i,packet.len(),enc.info().ok_or("no frame")?);
    }
    if input.read(&mut [0])?!=0 { return Err("unexpected data after final frame".into()); }
    if let Some(mut f) = reference { f.publish(std::fs::File::create(&args[5])?)?; }
    stream.publish(io::stdout().lock())?;
    Ok(())
}
