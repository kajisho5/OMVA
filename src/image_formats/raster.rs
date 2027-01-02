use super::*;

fn u16at(b:&[u8],i:usize,be:bool) -> usize {
    let v = u16::from_le_bytes([b[i],b[i+1]]);
    usize::from(if be { v.swap_bytes() } else { v })
}
fn u32at(b:&[u8],i:usize,be:bool) -> usize {
    let v = u32::from_le_bytes([b[i],b[i+1],b[i+2],b[i+3]]);
    (if be { v.swap_bytes() } else { v }) as usize
}

pub(super) fn read(f:Format,b:&[u8]) -> R<Image> {
    let (width,height,at,step,pad,reverse) = match f {
        Format::Bmp if b.len()>=54 && &b[..2]==b"BM"=>{
            let get = |i| u32at(b,i,false);
            if get(14)!=40 || get(26)!=0x00180001 || get(30)!=0 { return Err(limit("expected uncompressed BMP24")); }
            if get(10)<54 || get(2)!=b.len() { return Err(bad("invalid bitmap offset or length")); }
            let h = get(22) as i32;
            let w = get(18);
            (w,h.unsigned_abs() as usize,get(10),3,w%4,h>0)
        }
        Format::Tga if b.len()>=18=>{
            if b[1]!=0 || b[2]!=2 || !matches!(b[16],24|32) || b[17]&0xd0!=0 {
                return Err(limit("expected left-origin uncompressed true-colour TGA"));
            }
            (u16at(b,12,false),u16at(b,14,false),18+usize::from(b[0]),usize::from(b[16]/8),0,b[17]&32==0)
        }
        Format::Dpx if b.len()>=1664 && matches!(&b[..4],b"SDPX"|b"XPDS")=>{
            let be = b[0]==b'S';
            let get = |i| u32at(b,i,be);
            if u16at(b,768,be)!=0 || u16at(b,770,be)!=1 || get(780)!=0 || b[800]!=50 || b[803]!=8 || get(804)!=0 {
                return Err(limit("expected single packed unsigned RGB8 DPX element"));
            }
            if get(4)<1664 || get(4)!=get(808) || get(16)!=b.len() { return Err(bad("invalid DPX offset or size")); }
            (get(772),get(776),get(4),3,get(812),false)
        }
        _=>return Err(bad("short or invalid raster header")),
    };
    let n = count(width,height)?;
    let stride = (width*step).checked_add(pad).ok_or_else(|| bad("row overflow"))?;
    let data = b.get(at..).ok_or_else(|| bad("invalid raster offset"))?;
    if data.len()/stride<height { return Err(bad("truncated raster")); }
    let pixels = (0..n).map(|i| {
        let row = if reverse { height-1-i/width } else { i/width };
        let p = &data[row*stride+i%width*step..];
        if f==Format::Dpx { rgba([p[0],p[1],p[2],255]) }
        else { rgba([p[2],p[1],p[0],if step==4 {p[3]} else {255}]) }
    }).collect();
    Ok(Image {width,height,pixels})
}

pub(super) fn write(f:Format,image:&Image) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    let pad = if f==Format::Tga { 0 } else { w%4 };
    let mut out = match f {
        Format::Bmp=>{
            let mut b = vec![0;54];
            b[..2].copy_from_slice(b"BM");
            for (i,n) in [(2,54+(3*w+pad)*h),(10,54),(14,40),(18,w),(22,h),(26,0x00180001)] {
                b[i..i+4].copy_from_slice(&(n as u32).to_le_bytes());
            }
            b
        }
        Format::Tga=>{
            if w>65535 || h>65535 { return Err(limit("TGA dimensions exceed 16 bits")); }
            let mut b = vec![0;18];
            b[2] = 2;
            b[12..14].copy_from_slice(&(w as u16).to_le_bytes());
            b[14..16].copy_from_slice(&(h as u16).to_le_bytes());
            b[16..].copy_from_slice(&[32,40]);
            b
        }
        _=>{
            let mut b = vec![0;2048];
            b[..4].copy_from_slice(b"SDPX");
            b[8..12].copy_from_slice(b"V1.0");
            for (i,n) in [(4,2048),(16,2048+(w*3+pad)*h),(24,1664),(28,384),(660,u32::MAX as usize),
                (768,1),(772,w),(776,h),(792,255),(800,0x32000008),(808,2048),(812,pad)] {
                b[i..i+4].copy_from_slice(&(n as u32).to_be_bytes());
            }
            b
        }
    };
    for y in 0..h {
        let row = if f==Format::Bmp { h-1-y } else { y };
        for &c in &image.pixels[row*w..row*w+w] {
            let [r,g,b,a] = byte(c);
            if f==Format::Dpx { out.extend([r,g,b]); }
            else {
                out.extend([b,g,r]);
                if f==Format::Tga { out.push(a); }
            }
        }
        out.extend(std::iter::repeat_n(0,pad));
    }
    Ok(out)
}
