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
mod qoi;
mod tiff;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Format { Bmp,Tiff,Tga,Pbm,Pgm,Ppm,Pam,Pfm,Qoi,Hdr,Dpx }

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

pub fn write(f:Format,image:&Image) -> R<Vec<u8>> {
    use Format::*;
    if count(image.width,image.height)?!=image.pixels.len() { return Err(bad("pixel count mismatch")); }
    for &[r,g,b,a] in &image.pixels {
        if ![r,g,b,a].iter().all(|v| v.is_finite()) { return Err(bad("non-finite sample")); }
        if !(0.0..=1.0).contains(&a) || (a!=1.0 && !matches!(f,Tga|Pam|Qoi)) {
            return Err(limit("alpha not representable in target profile"));
        }
        for v in [r,g,b] {
            if f!=Pfm && (v<0.0 || (v>1.0 && f!=Hdr)) { return Err(limit("sample outside target range")); }
        }
        if matches!(f,Pbm|Pgm) && (r!=g || g!=b || (f==Pbm && r!=0.0 && r!=1.0)) {
            return Err(limit("expected greyscale or bilevel pixels"));
        }
    }
    match f {
        Qoi=>Ok(qoi::write(image)),
        Bmp|Tga|Dpx=>raster::write(f,image),
        Tiff=>Ok(tiff::write(image)),
        _=>portable::write(f,image),
    }
}

pub fn read(f:Format,data:&[u8]) -> R<Image> {
    match f {
        Format::Qoi=>qoi::read(Reader(data)),
        Format::Bmp|Format::Tga|Format::Dpx=>raster::read(f,data),
        Format::Tiff=>tiff::read(data),
        _=>portable::read(f,data),
    }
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
