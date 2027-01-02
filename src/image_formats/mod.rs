use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (part,rest) = self.0.split_at_checked(n).ok_or_else(|| bad("truncated field or chunk payload"))?;
        self.0 = rest;
        Ok(part)
    }

    fn word<const N:usize>(&mut self) -> R<[u8;N]> {
        self.take(N)?.try_into().map_err(|_| bad("invalid field length"))
    }

    fn be32(&mut self) -> R<u32> { Ok(u32::from_be_bytes(self.word()?)) }
}

mod portable;
mod raster;
mod dpx;
mod x11;
mod ico;
mod psd;
mod dds;
mod exr;
mod sgi;
mod jpegls;
mod pcx;
mod zlib;
mod tga;
mod qoi;
mod tiff;
mod facts;
mod light;

pub use facts::{open, recognize, Facts};
pub use light::{light_of, value_of};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Format { Bmp,Tiff,Tga,Pbm,Pgm,Ppm,Pam,Pfm,Qoi,Hdr,Dpx,Exr,Dds,Pcx,Sgi,Psd,JpegLs,Ico,Xbm,Xpm }

/// Top-first, straight RGBA. Integer formats are normalized, without
/// applying transfer functions. HDR and PFM can exceed full scale.
#[derive(Clone,Debug,PartialEq)]
pub struct Image {
    pub width:usize,
    pub height:usize,
    pub pixels:Vec<[f32;4]>,
}

fn count(w:usize,h:usize) -> R<usize> {
    if w==0 || h==0 { return Err(bad("empty raster")); }
    if w>(1<<24)/h { return Err(limit("image exceeds 16 Mi pixels")); }
    Ok(w*h)
}

fn rgba(c:[u8;4]) -> [f32;4] { c.map(|v| f32::from(v)/255.0) }
fn byte(c:[f32;4]) -> [u8;4] { c.map(|v| (v*255.0).round() as u8) }

#[derive(Debug,Clone,Copy,PartialEq,Eq,Default)]
pub enum Compression { #[default] None,Rle,Lzw,Deflate,PackBits,Ccitt,Group3,Group4,Zip,Zips,Piz,ZipPredict,Dxt1,Dxt3,Dxt5 }
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct Options {
    pub bits:u8,
    pub compression:Compression,
    pub tile:Option<(usize,usize)>,
    pub palette:bool,
    pub uint:bool,
    pub near:u8,
    pub planar:bool,
}

impl Default for Options {
    fn default() -> Self { Options {bits:8,compression:Compression::None,tile:None,palette:false,uint:false,near:0,planar:false} }
}


fn indexed(image:&Image,max:usize) -> R<(Vec<[u8;4]>,Vec<u8>)> {
    let mut colors = Vec::new();
    let mut table = std::collections::BTreeMap::new();
    let mut indices = Vec::new();
    for &pixel in &image.pixels {
        let c = byte(pixel);
        let i = *table.entry(c).or_insert_with(|| {
            colors.push(c);
            colors.len()-1
        });
        if i>=max { return Err(limit("too many distinct colors for the palette")); }
        indices.push(i as u8);
    }
    Ok((colors,indices))
}

impl Image {
    fn alpha(&self) -> bool { self.pixels.iter().any(|p| p[3]!=1.0) }
    fn gray(&self) -> bool { self.pixels.iter().all(|p| p[0]==p[1] && p[1]==p[2]) }
}

pub fn write(f:Format,image:&Image) -> R<Vec<u8>> {
    use Format::*;
    let bits = match f { Pgm|Ppm|Pam|Exr=>16,Pfm=>32,Pbm|Xbm=>1,_=>8 };
    let compression = match f { Hdr|Pcx=>Compression::Rle,_=>Compression::None };
    write_with(f,image,Options {bits,compression,..Options::default()})
}

pub fn write_with(f:Format,image:&Image,o:Options) -> R<Vec<u8>> {
    use Format::*;
    if count(image.width,image.height)?!=image.pixels.len() { return Err(bad("pixel count mismatch")); }
    if o.tile.is_some() && !matches!(f,Tiff|Exr)
        || o.near!=0 && f!=JpegLs || o.planar && !matches!(f,Tiff|JpegLs)
        || o.palette && !matches!(f,Bmp|Tga|Tiff|Pcx|Psd|Xpm|Ico) {
        return Err(limit("incompatible raster layout or prediction option"));
    }
    if o.compression!=Compression::None && !match f {
        Bmp|Tga|Hdr|Sgi|Pcx=>o.compression==Compression::Rle,
        Ico=>o.compression==Compression::Deflate,
        Dds|Tiff|Exr|Psd=>true,
        _=>false,
    } { return Err(limit("invalid compression for this image format")); }
    let float = matches!(f,Pfm|Exr) && !o.uint || o.bits==32 && matches!(f,Tiff|Psd|Dds) && !o.uint;
    for &[r,g,b,a] in &image.pixels {
        if ![r,g,b,a].iter().all(|v| v.is_finite()) { return Err(bad("non-finite sample")); }
        if !(0.0..=1.0).contains(&a) || a!=1.0 && matches!(f,Pgm|Pbm|Ppm|Pfm|Hdr|Xbm|JpegLs|Pcx) {
            return Err(limit("alpha not representable in target profile"));
        }
        for v in [r,g,b] {
            if !float && (v<0.0 || (v>1.0 && f!=Hdr)) { return Err(limit("sample outside target range")); }
        }
        if matches!(f,Pbm|Pgm|Xbm) && (r!=g || g!=b || (f!=Pgm && r!=0.0 && r!=1.0)) {
            return Err(limit("expected greyscale or bilevel pixels"));
        }
    }
    match f {
        Qoi=>Ok(qoi::write(image)),
        Xbm|Xpm=>x11::write(f,image,o),
        Bmp=>raster::write(image,o),
        Tga=>tga::write(image,o),
        Dpx=>dpx::write(image,o),
        Tiff=>tiff::write(image,o),
        Dds=>dds::write(image,o),
        Psd=>psd::write(image,o),
        Sgi=>sgi::write(image,o),
        JpegLs=>jpegls::write(image,o),
        Pcx=>pcx::write(image,o),
        Exr=>exr::write(image,o),
        Ico=>ico::write(image,o),
        _=>portable::write(f,image,o),
    }
}

pub fn read(f:Format,data:&[u8]) -> R<Image> {
    use Format::*;
    let image = match f {
        Qoi=>qoi::read(Reader(data)),
        Xbm|Xpm=>x11::read(f,data),
        Bmp=>raster::read(data),
        Tga=>tga::read(data),
        Dpx=>dpx::read(data),
        Tiff=>tiff::read(data),
        Dds=>dds::read(data),
        Psd=>psd::read(data),
        Sgi=>sgi::read(data),
        JpegLs=>jpegls::read(data),
        Pcx=>pcx::read(data),
        Exr=>exr::read(data),
        Ico=>ico::read(data),
        _=>portable::read(f,data),
    }?;
    if count(image.width,image.height)?!=image.pixels.len() || !image.pixels.iter().flatten().all(|v| v.is_finite()) {
        return Err(bad("invalid decoded raster length or non-finite sample"));
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Format::*;

    #[test]
    fn odd_rows() {
        let image = Image {width:3,height:2,pixels:[0.0,1.0,1.0,0.0,1.0,0.0].map(|v| [v,v,v,1.0]).to_vec()};
        for f in [Bmp,Tga,Tiff,Pbm,Pgm,Ppm,Pam,Pfm,Qoi,Hdr,Dpx] {
            let b = write(f,&image).unwrap();
            assert_eq!(read(f,&b).unwrap(),image);
            if f==Pbm { assert_eq!(&b[b.len()-2..],&[128,160]); }
            if f==Bmp { assert_eq!(b[54+6],0); }
            if f==Hdr { assert_eq!(&b[b.len()-8..b.len()-4],&[128,128,128,129]); }
            for n in 0..b.len() { assert!(read(f,&b[..n]).is_err(),"{f:?} {n}"); }
        }
    }

    #[test]
    fn vectors() {
        let p = read(Ppm,b"P3\n# image\n1 1\n7\n7 0 0\n").unwrap();
        assert_eq!(p.pixels,[[1.0,0.0,0.0,1.0]]);
        assert_eq!(read(Pgm,b"P5\n1 1\n65535\n\x80\0").unwrap().pixels[0][0],32768.0/65535.0);
        let q = b"qoif\0\0\0\x02\0\0\0\x01\x03\0\x7f\xa1\x88\0\0\0\0\0\0\0\x01";
        assert_eq!(read(Qoi,q).unwrap().pixels,[rgba([1,1,1,255]),rgba([2,2,2,255])]);
        assert!(read(Pgm,b"P5\n4294967295 1\n255\n").is_err());
        assert!(write(Pbm,&p).is_err());
    }
}
