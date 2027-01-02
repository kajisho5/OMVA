use omva::image_formats::{Format::*,Image,read,write};
fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=5 { return Err("usage: image_formats FORMAT write|read INPUT OUTPUT".into()); }
    let f = match a[1].as_str() {
        "bmp"=>Bmp,"tga"=>Tga,"tiff"=>Tiff,"pbm"=>Pbm,"pgm"=>Pgm,"ppm"=>Ppm,
        "pam"=>Pam,"pfm"=>Pfm,"qoi"=>Qoi,"hdr"=>Hdr,"dpx"=>Dpx,
        _=>return Err("unknown image format".into()),
    };
    let src = std::fs::read(&a[3]).map_err(|e| e.to_string())?;
    let out = match a[2].as_str() {
        "write" if src.len()==45=>{
            let pixels = src.chunks_exact(3).map(|p| [p[0],p[1],p[2],255].map(|v| f32::from(v)/255.0)).collect();
            write(f,&Image {width:5,height:3,pixels}).map_err(|e| e.message)?
        }
        "read"=>{
            let image = read(f,&src).map_err(|e| e.message)?;
            image.pixels.iter().flat_map(|p| p[..3].iter().map(|x| (x*255.0).round() as u8)).collect()
        }
        _=>return Err("expected 5x3 RGB24 input or read".into()),
    };
    std::fs::write(&a[4],out).map_err(|e| e.to_string())
}
