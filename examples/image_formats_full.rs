// Raw interchange for the format tests: two little-endian u32 dimensions,
// followed by top-first, interleaved RGBA binary32 samples.
use omva::image_formats::{read,write_with,Compression,Format,Image,Options};
use std::io::Read;

fn format(name:&str) -> Result<Format,String> {
    use Format::*;
    Ok(match name {
        "bmp"=>Bmp,"tiff"=>Tiff,"tga"=>Tga,"pbm"=>Pbm,"pgm"=>Pgm,"ppm"=>Ppm,"pam"=>Pam,"pfm"=>Pfm,
        "hdr"=>Hdr,"qoi"=>Qoi,"dpx"=>Dpx,"exr"=>Exr,"dds"=>Dds,"sgi"=>Sgi,"pcx"=>Pcx,"psd"=>Psd,
        "jls"=>JpegLs,"ico"=>Ico,"xbm"=>Xbm,"xpm"=>Xpm,_=>return Err("unknown image format".into()),
    })
}

fn options(args:&[String]) -> Result<Options,String> {
    let mut o = Options::default();
    for s in args {
        if let Some(v) = s.strip_prefix("bits=") { o.bits = v.parse().map_err(|_| "bad depth")?; }
        else if let Some(v) = s.strip_prefix("tile=") {
            let (x,y) = v.split_once('x').ok_or("expected WxH")?;
            o.tile = Some((x.parse().map_err(|_| "bad tile width")?,y.parse().map_err(|_| "bad tile height")?));
        }
        else if let Some(v) = s.strip_prefix("near=") { o.near = v.parse().map_err(|_| "bad NEAR")?; }
        else if s=="palette" { o.palette = true; }
        else if s=="uint" { o.uint = true; }
        else if s=="planar" { o.planar = true; }
        else {
            use Compression::*;
            o.compression = match s.as_str() {
                "none"=>None,"rle"=>Rle,"lzw"=>Lzw,"deflate"=>Deflate,"packbits"=>PackBits,"ccitt"=>Ccitt,
                "g3"=>Group3,"g4"=>Group4,"zip"=>Zip,"zips"=>Zips,"piz"=>Piz,"predict"=>ZipPredict,
                "dxt1"=>Dxt1,"dxt3"=>Dxt3,"dxt5"=>Dxt5,_=>return Err("unknown compression".into()),
            };
        }
    }
    Ok(o)
}

fn raw(data:&[u8]) -> Result<Image,String> {
    if data.len()<8 { return Err("short dimensions".into()); }
    let word = |v:&[u8]| u32::from_le_bytes([v[0],v[1],v[2],v[3]]);
    let (width,height) = (word(data) as usize,word(&data[4..]) as usize);
    if width==0 || height==0 || width>(1<<24)/height || data.len()!=8+width*height*16 {
        return Err("invalid raw image size".into());
    }
    let pixels = data[8..].chunks_exact(16).map(|p| std::array::from_fn(|i| f32::from_bits(word(&p[4*i..])))).collect();
    Ok(Image {width,height,pixels})
}

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<5 { return Err("image_formats_full FORMAT read|write|damage INPUT OUTPUT [OPTIONS]".into()); }
    let f = format(&a[1])?;
    let mut data = Vec::new();
    std::fs::File::open(&a[3]).map_err(|e| e.to_string())?.take((320<<20)+1).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len()>320<<20 { return Err("example input exceeds 320 MiB".into()); }
    let out = match a[2].as_str() {
        "read"=>{
            let image = read(f,&data).map_err(|e| e.message)?;
            let mut bytes = (image.width as u32).to_le_bytes().to_vec();
            bytes.extend((image.height as u32).to_le_bytes());
            for p in image.pixels { for v in p { bytes.extend(v.to_le_bytes()); } }
            bytes
        }
        "write"=>write_with(f,&raw(&data)?,options(&a[5..])?).map_err(|e| e.message)?,
        "damage"=>{
            read(f,&data).map_err(|e| e.message)?;
            let mut rejected = 0;
            for i in 0..128 {
                let mut broken = data.clone();
                let j = i*data.len()/128;
                if i%2==0 { broken.truncate(j); } else { broken[j] ^= 1<<(i%7); }
                match read(f,&broken) {
                    Ok(im)=>assert_eq!(im.pixels.len(),im.width*im.height),
                    Err(_)=>rejected += 1,
                }
            }
            println!("128 {rejected}");
            return Ok(());
        }
        _=>return Err("expected read, write or damage".into()),
    };
    std::fs::write(&a[4],out).map_err(|e| e.to_string())
}
