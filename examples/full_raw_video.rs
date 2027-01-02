//! Read Hap movies or samples and inspect native fields without hidden conversions.
use omva::raw_video::{Format,Layout,HapFrame,HapCompression,HapFormat,Y4mReader};
use std::error::Error;
use std::fs;
use std::io::Write;

type Result<T> = std::result::Result<T,Box<dyn Error>>;
fn checked<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }

fn save(path:&str,bytes:&[u8]) -> Result<()> {
    fs::File::create_new(path)?.write_all(bytes)?;
    Ok(())
}

fn format(name:&str) -> Result<HapFormat> {
    use HapFormat::*;
    Ok(match name {
        "Hap1"=>Hap,"Hap5"=>Alpha,"HapY"=>Q,"HapM"=>QAlpha,"HapA"=>AlphaOnly,"Hap7"=>HapFormat::R,
        "HapH"=>HdrUnsigned,"HapH-signed"=>HdrSigned,
        _=>return Err("unknown Hap fourcc".into()),
    })
}

fn mode(name:&str) -> Result<HapCompression> {
    Ok(match name {
        "raw"=>HapCompression::None,"snappy"=>HapCompression::Snappy,
        _=>HapCompression::Chunks { count:name.trim_end_matches('+').parse()?,offsets:name.ends_with('+') },
    })
}

fn pixels(frame:&HapFrame) -> Result<Vec<u8>> {
    if matches!(frame.format(),HapFormat::HdrUnsigned|HapFormat::HdrSigned) {
        Ok(checked(frame.rgb16f())?.into_iter().flatten().flat_map(u16::to_le_bytes).collect())
    } else { checked(frame.rgba()) }
}

fn encode(w:usize,h:usize,f:HapFormat,data:&[u8]) -> Result<HapFrame> {
    if matches!(f,HapFormat::HdrUnsigned|HapFormat::HdrSigned) {
        if w.checked_mul(h).filter(|&n| n<=1<<24 && n*6==data.len()).is_none() { return Err("invalid RGB16F size".into()); }
        let samples:Vec<_> = data.chunks_exact(6).map(|p| std::array::from_fn(|i|
            u16::from_le_bytes([p[2*i],p[2*i+1]]))).collect();
        checked(HapFrame::from_rgb16f(w,h,f==HapFormat::HdrSigned,&samples))
    } else { checked(HapFrame::from_rgba(w,h,f,data)) }
}

fn main() -> Result<()> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let arg = |i:usize| args.get(i).map(String::as_str).ok_or("missing argument");
    let input = arg(1)?;
    let output = arg(2)?;
    if arg(0)?=="make" {
        let (num,den) = arg(7)?.split_once(':').ok_or("expected frame rate ratio")?;
        return Video { width:arg(3)?.parse()?,height:arg(4)?.parse()?,scale:num.parse()?,delta:den.parse()?,
            kind:format(arg(5)?)?,compression:mode(arg(6)?)? }.write(input,output);
    }
    if arg(0)?=="movie" {
        let movie = checked(omva::movie::Movie::open(input))?;
        let track = movie.tracks.iter().find(|t| t.entries.iter().any(|e| e.0.starts_with(b"Hap"))).ok_or("no Hap video")?;
        let w = track.width.ok_or("missing width")? as usize;
        let h = track.height.ok_or("missing height")? as usize;
        let mut file = fs::File::create_new(output)?;
        for sample in track.samples.iter() {
            if sample.size>128<<20 { return Err("large Hap sample".into()); }
            let mut data = vec![0;sample.size as usize];
            checked(movie.read(sample.offset,&mut data))?;
            let frame = checked(HapFrame::read(w,h,&data))?;
            file.write_all(&pixels(&frame)?)?;
        }
        return Ok(());
    }
    let data = fs::read(input)?;
    if arg(0)?=="y4m" {
        let stream = checked(Y4mReader::read(&data))?;
        let h = stream.header().clone();
        let mut out = checked(h.encode())?;
        println!("{h:?}");
        for frame in stream { checked(h.append(&checked(frame)?,&mut out))?; }
        return save(output,&out);
    }
    let w = arg(3)?.parse()?;
    let h = arg(4)?.parse()?;
    let out = match arg(0)? {
        "decode" => pixels(&checked(HapFrame::read(w,h,&data))?)?,
        "encode" => checked(encode(w,h,format(arg(5)?)?,&data)?.write(mode(arg(6)?)?))?,
        "rows" => {
            use Format::*;
            let fmt = match arg(5)? {
                "v210"=>V210,"r210"=>R210,"r10k"=>R10k,"uyvy422"=>Uyvy,"yuyv422"=>Yuy2,
                "nv12"=>Nv12,"p010le"=>P010,_=>return Err("unknown raw format".into()),
            };
            let pitch = arg(6)?.parse()?;
            let uv = if matches!(fmt,Nv12|P010) { Some(arg(8)?.parse()?) } else { None };
            let bottom = match arg(7)? { "top"=>false,"bottom"=>true,_=>return Err("expected top or bottom".into()) };
            let layout = checked(Layout::new(pitch,h,uv,bottom))?;
            let p = checked(fmt.unpack_rows(w,h,layout,&data))?;
            let mut guard = data.clone();
            checked(fmt.pack_rows(w,h,p.each_ref().map(Vec::as_slice),layout,&mut guard))?;
            if guard!=data { return Err("padded layout failed to round-trip".into()); }
            checked(fmt.pack(w,h,p.each_ref().map(Vec::as_slice)))?
        },
        "repack" => checked(checked(HapFrame::read(w,h,&data))?.write(mode(arg(5)?)?))?,
        _ => return Err("expected make, movie, y4m, decode, encode, rows or repack".into()),
    };
    save(output,&out)
}

// Self-contained, constant-rate QuickTime example. All frames are sync
// samples in one contiguous chunk. Only the sizes are held in memory.
fn atom(tag:&[u8;4],data:&[u8]) -> Vec<u8> {
    let mut v = ((data.len()+8) as u32).to_be_bytes().to_vec();
    v.extend(tag);
    v.extend(data);
    v
}

fn words(a:&[u32]) -> Vec<u8> { a.iter().flat_map(|x| x.to_be_bytes()).collect() }

struct Video {
    width:usize,height:usize,scale:u32,delta:u32,kind:HapFormat,compression:HapCompression,
}

impl Video {
    fn tables(&self,sizes:&[u32],offset:u64) -> Vec<u8> {
        let mut sample = vec![0;78];
        sample[7] = 1;
        sample[24..26].copy_from_slice(&(self.width as u16).to_be_bytes());
        sample[26..28].copy_from_slice(&(self.height as u16).to_be_bytes());
        sample[28..36].copy_from_slice(&words(&[72<<16,72<<16]));
        sample[41] = 1;
        sample[42..46].copy_from_slice(b"\x03Hap");
        sample[75] = if matches!(self.kind,HapFormat::Hap|HapFormat::Q) { 24 } else { 32 };
        sample[76..].fill(255);
        let n = sizes.len() as u32;
        let mut desc = words(&[0,1]);
        desc.extend(atom(&self.kind.fourcc(),&sample));
        let mut stbl = atom(b"stsd",&desc);
        stbl.extend(atom(b"stts",&words(&[0,1,n,self.delta])));
        stbl.extend(atom(b"stsc",&words(&[0,1,1,n,1])));
        let mut sz = words(&[0,0,n]);
        sz.extend(words(sizes));
        stbl.extend(atom(b"stsz",&sz));
        let mut co = words(&[0,1]);
        co.extend(offset.to_be_bytes());
        stbl.extend(atom(b"co64",&co));
        atom(b"stbl",&stbl)
    }

    fn moov(&self,sizes:&[u32],offset:u64,duration:u32) -> Vec<u8> {
        let matrix = words(&[65536,0,0,0,65536,0,0,0,1<<30]);
        let mut mvhd = words(&[0,0,0,self.scale,duration,65536,1<<24,0,0]);
        mvhd.extend(&matrix);
        mvhd.extend(words(&[0,0,0,0,0,0,2]));
        let mut tkhd = words(&[7,0,0,1,0,duration,0,0,0,0]);
        tkhd.extend(matrix);
        tkhd.extend(words(&[(self.width as u32)<<16,(self.height as u32)<<16]));
        let mut mdia = atom(b"mdhd",&words(&[0,0,0,self.scale,duration,0]));
        let handler = |roles:&[u8;8]| {
            let mut h = vec![0;4];
            h.extend(roles);
            h.extend([0;13]);
            atom(b"hdlr",&h)
        };
        mdia.extend(handler(b"mhlrvide"));
        let mut minf = atom(b"vmhd",&words(&[1,0,0]));
        minf.extend(handler(b"dhlralis"));
        let mut refs = words(&[0,1]);
        refs.extend(atom(b"alis",&words(&[1])));
        minf.extend(atom(b"dinf",&atom(b"dref",&refs)));
        minf.extend(self.tables(sizes,offset));
        mdia.extend(atom(b"minf",&minf));
        let mut track = atom(b"tkhd",&tkhd);
        track.extend(atom(b"mdia",&mdia));
        let mut movie = atom(b"mvhd",&mvhd);
        movie.extend(atom(b"trak",&track));
        atom(b"moov",&movie)
    }

    fn write(&self,input:&str,output:&str) -> Result<()> {
        use std::io::{Read,Seek,SeekFrom};
        let mut src = fs::File::open(input)?;
        let n = self.width.checked_mul(self.height).filter(|&n| (1..=1<<24).contains(&n)).ok_or("invalid grid")?;
        let total = src.metadata()?.len();
        let step = if matches!(self.kind,HapFormat::HdrUnsigned|HapFormat::HdrSigned) { 6*n } else { 4*n };
        let count = total/step as u64;
        if !total.is_multiple_of(step as u64) || !(1..=1_000_000).contains(&count) || self.delta==0 || self.scale==0 {
            return Err("expected complete frames and a positive rate".into());
        }
        let duration = (count as u32).checked_mul(self.delta).ok_or("duration exceeds 32 bits")?;
        let mut sizes = Vec::new();
        let mut buf = vec![0;step];
        let mut dst = fs::File::create_new(output)?;
        dst.write_all(&atom(b"ftyp",b"qt  \0\0\0\0qt  "))?;
        dst.write_all(b"\0\0\0\x01mdat")?;
        let length = dst.stream_position()?;
        dst.write_all(&[0;8])?;
        let offset = dst.stream_position()?;
        for _ in 0..count {
            src.read_exact(&mut buf)?;
            let frame = encode(self.width,self.height,self.kind,&buf)?;
            let bytes = checked(frame.write(self.compression))?;
            sizes.push(bytes.len() as u32);
            dst.write_all(&bytes)?;
        }
        let size = dst.stream_position()?-(length-8);
        dst.write_all(&self.moov(&sizes,offset,duration))?;
        dst.seek(SeekFrom::Start(length))?;
        dst.write_all(&size.to_be_bytes())?;
        Ok(())
    }
}
