//! Strict raster interchange profiles. Unsupported headers are never silently reinterpreted.
use crate::{corrupt,unsupported,PErr,R};

#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Format { Dds,Pcx,Sgi,Sun,Xwd,Psd,Fits,Ico,Exr,Xbm,Xpm,JpegLs }
use Format::*;

#[derive(PartialEq,Debug)]
pub struct Image { pub width:usize,pub height:usize,pub rgb:Vec<[u8;3]> }

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

fn size(w:usize,h:usize) -> R<usize> {
    if w==0 || h==0 { return Err(bad("empty raster")); }
    if w>30000 || h>30000 || w*h>1<<22 { return Err(no("raster exceeds 30000 per axis or 4 Mi pixels")); }
    Ok(w*h)
}

fn le(b:&mut Vec<u8>,v:usize) { b.extend((v as u32).to_le_bytes()); }
fn be(b:&mut Vec<u8>,v:usize) { b.extend((v as u32).to_be_bytes()); }
fn short(b:&mut Vec<u8>,v:usize) { b.extend((v as u16).to_be_bytes()); }
fn little(b:&mut Vec<u8>,v:usize) { b.extend((v as u16).to_le_bytes()); }

fn exr(w:usize,h:usize) -> Vec<u8> {
    let mut b = vec![118,47,49,1,2,0,0,0];
    let mut attr = |name:&str,kind:&str,value:&[u8]| {
        b.extend(name.as_bytes()); b.push(0);
        b.extend(kind.as_bytes()); b.push(0);
        le(&mut b,value.len()); b.extend(value);
    };
    let mut channels = Vec::new();
    for c in b"BGR" {
        channels.extend([*c,0]);
        for v in [0,0,1,1] { le(&mut channels,v); }
    }
    channels.push(0);
    attr("channels","chlist",&channels);
    attr("compression","compression",&[0]);
    let mut bounds = vec![0;8];
    le(&mut bounds,w-1); le(&mut bounds,h-1);
    attr("dataWindow","box2i",&bounds);
    attr("displayWindow","box2i",&bounds);
    attr("lineOrder","lineOrder",&[0]);
    attr("pixelAspectRatio","float",&1f32.to_le_bytes());
    attr("screenWindowCenter","v2f",&[0;8]);
    attr("screenWindowWidth","float",&1f32.to_le_bytes());
    b.push(0);
    let first = b.len()+8*h;
    for y in 0..h { b.extend(((first+y*(8+12*w)) as u64).to_le_bytes()); }
    b
}

fn header(f:Format,w:usize,h:usize) -> R<Vec<u8>> {
    let mut b = Vec::new();
    match f {
        Sgi => {
            for v in [474,1,3,w,h,3] { short(&mut b,v); }
            be(&mut b,0); be(&mut b,255); b.resize(512,0);
        }
        Sun => {
            for v in [0x59a66a95,w,h,24,(3*w+w%2)*h,1,0,0] { be(&mut b,v); }
        }
        Psd => {
            b.extend(b"8BPS"); short(&mut b,1); b.resize(12,0);
            short(&mut b,3); be(&mut b,h); be(&mut b,w);
            short(&mut b,8); short(&mut b,3); b.resize(40,0);
        }
        Pcx => {
            b.extend([10,5,1,8,0,0,0,0]);
            for v in [w-1,h-1,72,72] { little(&mut b,v); }
            b.resize(65,0); b.push(3);
            little(&mut b,w+w%2); little(&mut b,1); b.resize(128,0);
        }
        Dds => {
            b.extend(b"DDS ");
            for v in [124,0x100f,h,w,w*4] { le(&mut b,v); }
            b.resize(76,0);
            for v in [32,0x40,0,32,0xff0000,0xff00,255,0,0x1000] { le(&mut b,v); }
            b.resize(128,0);
        }
        Xwd => {
            for v in [101,7,2,24,w,h,0,0,32,0,32,32,4*w,4,0xff0000,0xff00,255,8,256,0,w,h,0,0,0] {
                be(&mut b,v);
            }
            b.push(0);
        }
        Ico => {
            if w>256 || h>256 { return Err(no("ICO dimensions exceed 256")); }
            b.extend([0,0,1,0,1,0,w as u8,h as u8,0,0,1,0,32,0]);
            for v in [40+4*h*(w+w.div_ceil(32)),22,40,w,2*h] { le(&mut b,v); }
            b.extend([1,0,32,0]); b.resize(62,0);
        }
        Fits => {
            for (k,v) in [("SIMPLE","T".to_owned()),("BITPIX","8".to_owned()),("NAXIS","2".to_owned()),
                          ("NAXIS1",w.to_string()),("NAXIS2",h.to_string())] {
                b.extend(format!("{k:<8}= {v:>20}").bytes());
                b.resize(b.len()+50,b' ');
            }
            b.extend(b"END"); b.resize(2880,b' ');
        }
        Exr => return Ok(exr(w,h)),
        JpegLs => {
            b.extend([255,216,255,247,0,11,8]);
            short(&mut b,h); short(&mut b,w);
            b.extend([1,1,17,0,255,218,0,8,1,1,0,0,0,0]);
        }
        Xbm|Xpm => {}
    }
    Ok(b)
}

impl Image {
    pub fn encode(&self,f:Format) -> R<Vec<u8>> {
        let (w,h,p) = (self.width,self.height,&self.rgb);
        if size(w,h)?!=p.len() { return Err(bad("raster sample count mismatch")); }
        let mut b = header(f,w,h)?;
        match f {
            Sgi|Psd => for c in 0..3 {
                for y in 0..h {
                    let row = if f==Sgi { h-1-y } else { y };
                    b.extend(p[row*w..row*w+w].iter().map(|x| x[c]));
                }
            },
            Exr => for (y,row) in p.chunks_exact(w).enumerate() {
                le(&mut b,y); le(&mut b,12*w);
                for c in [2,1,0] { for q in row { le(&mut b,q[c] as usize); } }
            },
            Pcx => for row in p.chunks_exact(w) {
                for c in 0..3 {
                    for q in row {
                        if q[c]>=192 { b.push(193); }
                        b.push(q[c]);
                    }
                    if w%2==1 { b.push(0); }
                }
            },
            Dds|Sun|Ico|Xwd => {
                for y in 0..h {
                    let j = if f==Ico { h-1-y } else { y };
                    for &[r,g,blue] in &p[j*w..j*w+w] {
                        b.extend([blue,g,r]);
                        if f!=Sun { b.push(if f==Ico { 255 } else { 0 }); }
                    }
                    if f==Sun && w%2==1 { b.push(0); }
                }
                if f==Ico { b.resize(b.len()+4*h*w.div_ceil(32),0); }
            }
            Fits => {
                for &[r,g,blue] in p {
                    if r!=g || g!=blue { return Err(no("FITS primary array requires grayscale")); }
                    b.push(r);
                }
                b.resize(b.len().div_ceil(2880)*2880,0);
            }
            JpegLs => {
                if p.iter().any(|&v| v!=[v[0];3]) { return Err(no("JPEG-LS requires grayscale")); }
                b.extend(jls(w,h,Some(p),&[])?.0); b.extend([255,217]);
            }
            Xbm|Xpm => return text_encode(self,f),
        }
        Ok(b)
    }
}

fn text_encode(im:&Image,f:Format) -> R<Vec<u8>> {
    let (w,h) = (im.width,im.height);
    if f==Xbm {
        let mut s = format!("#define pic_width {w}\n#define pic_height {h}\nstatic unsigned char pic_bits[] = {{\n");
        for row in im.rgb.chunks_exact(w) {
            for part in row.chunks(8) {
                let mut v = 0u8;
                for (i,&color) in part.iter().enumerate() {
                    if color==[0;3] { v |= 1<<i; }
                    else if color!=[255;3] { return Err(no("XBM requires monochrome")); }
                }
                s.push_str(&format!("0x{v:02x},"));
            }
            s.push('\n');
        }
        s.push_str("};\n");
        return Ok(s.into_bytes());
    }
    let mut palette = std::collections::BTreeMap::new();
    for &p in &im.rgb {
        let next = palette.len();
        palette.entry(p).or_insert(next);
        if palette.len()>256 { return Err(no("XPM palette exceeds 256 colors")); }
    }
    let mut s = format!("/* XPM */\nstatic char *pic[] = {{\n\"{w} {h} {} 2\",\n",palette.len());
    for ([r,g,b],i) in &palette { s.push_str(&format!("\"{i:02X} c #{r:02X}{g:02X}{b:02X}\",\n")); }
    for (j,row) in im.rgb.chunks_exact(w).enumerate() {
        s.push('"');
        for p in row { s.push_str(&format!("{:02X}",palette[p])); }
        s.push_str(if j+1<h { "\",\n" } else { "\"\n};\n" });
    }
    Ok(s.into_bytes())
}

fn decimal(s:&str) -> R<usize> {
    s.trim().parse().map_err(|_| bad("invalid decimal image field"))
}

fn hex(s:&str) -> R<u8> {
    u8::from_str_radix(s,16).map_err(|_| bad("invalid hexadecimal raster value"))
}

fn text_decode(f:Format,b:&[u8]) -> R<Image> {
    if b.len()>16*1024*1024 || !b.is_ascii() { return Err(no("requires ASCII raster under 16 MiB")); }
    let s = std::str::from_utf8(b).map_err(|_| bad("invalid text raster"))?;
    let mut lines = s.lines();
    let mut next = || lines.next().ok_or_else(|| bad("truncated text raster"));
    let mut p = Vec::new();
    let (w,h);
    if f==Xbm {
        w = decimal(next()?.strip_prefix("#define pic_width ").ok_or_else(|| no("unsupported XBM width declaration"))?)?;
        h = decimal(next()?.strip_prefix("#define pic_height ").ok_or_else(|| no("unsupported XBM height declaration"))?)?;
        size(w,h)?;
        if next()?!="static unsigned char pic_bits[] = {" { return Err(no("unsupported XBM declaration")); }
        for _ in 0..h {
            let row = next()?;
            if row.len()!=5*w.div_ceil(8) { return Err(bad("wrong XBM row length")); }
            for i in 0..w.div_ceil(8) {
                let field = &row[5*i..5*i+5];
                if !field.starts_with("0x") || !field.ends_with(',') { return Err(bad("invalid XBM byte")); }
                let v = hex(&field[2..4])?;
                for k in 0..8.min(w-8*i) { p.push([if v&(1<<k)==0 { 255 } else { 0 };3]); }
            }
        }
    } else {
        if next()?!="/* XPM */" || next()?!="static char *pic[] = {" { return Err(no("unsupported XPM declaration")); }
        let fields = next()?.trim_matches(['"',',']);
        let mut nums = fields.split_whitespace();
        let mut read = || decimal(nums.next().ok_or_else(|| bad("missing XPM dimension"))?);
        w = read()?; h = read()?;
        size(w,h)?;
        let count = read()?;
        if count==0 || count>256 || read()?!=2 || nums.next().is_some() { return Err(no("requires 2-digit XPM keys")); }
        let mut palette = [None;256];
        for _ in 0..count {
            let line = next()?.trim_matches(['"',',']);
            if line.len()!=12 || &line[2..6]!=" c #" { return Err(no("unsupported XPM color")); }
            let i = hex(&line[..2])? as usize;
            if palette[i].is_some() { return Err(bad("duplicate XPM key")); }
            palette[i] = Some([hex(&line[6..8])?,hex(&line[8..10])?,hex(&line[10..])?]);
        }
        for _ in 0..h {
            let line = next()?.trim_matches(['"',',']);
            if line.len()!=2*w { return Err(bad("invalid XPM row length")); }
            for i in 0..w {
                p.push(palette[hex(&line[2*i..2*i+2])? as usize].ok_or_else(|| bad("unknown XPM key"))?);
            }
        }
    }
    if next()?!="};" || lines.next().is_some() { return Err(bad("invalid text image terminator")); }
    let image = Image{width:w,height:h,rgb:p};
    if image.encode(f)?!=b { return Err(no("noncanonical text raster")); }
    Ok(image)
}

fn number(b:&[u8],i:usize,n:usize,little:bool) -> R<usize> {
    let s = b.get(i..i+n).ok_or_else(|| bad("truncated image field"))?;
    let mut value = 0usize;
    for j in 0..n { value = value<<8|s[if little {n-1-j} else {j}] as usize; }
    Ok(value)
}

pub fn decode(f:Format,b:&[u8]) -> R<Image> {
    let big = |i| number(b,i,4,false);
    let small = |i| number(b,i,4,true);
    let (w,h) = match f {
        Xpm|Xbm => return text_decode(f,b),
        Dds => (small(16)?,small(12)?),
        Sun => (big(4)?,big(8)?),
        Xwd => (big(16)?,big(20)?),
        Psd => (big(18)?,big(14)?),
        Sgi => (number(b,6,2,false)?,number(b,8,2,false)?),
        Pcx => (number(b,8,2,true)?+1,number(b,10,2,true)?+1),
        Ico => (small(26)?,small(30)?/2),
        JpegLs => (number(b,9,2,false)?,number(b,7,2,false)?),
        Fits => {
            let card = |i:usize| decimal(std::str::from_utf8(b.get(i..i+20).ok_or_else(|| bad("missing FITS card"))?)
                .map_err(|_| bad("invalid FITS card"))?);
            (card(250)?,card(330)?)
        }
        Exr => {
            let tag = b"dataWindow\0box2i\0";
            let at = b[..b.len().min(4096)].windows(tag.len()).position(|s| s==tag)
                .ok_or_else(|| no("missing EXR dataWindow in first 4096 bytes"))?+tag.len()+12;
            (small(at)?.checked_add(1).ok_or_else(|| bad("EXR width overflow"))?,
             small(at+4)?.checked_add(1).ok_or_else(|| bad("EXR height overflow"))?)
        }
    };
    let n = size(w,h)?;
    let head = header(f,w,h)?;
    let d = b.strip_prefix(head.as_slice()).ok_or_else(|| no("requires canonical single-image header"))?;
    if f==JpegLs {
        let data = d.strip_suffix(&[255,217]).ok_or_else(|| bad("missing JPEG-LS EOI"))?;
        let rgb = jls(w,h,None,data)?.1;
        return Ok(Image{width:w,height:h,rgb});
    } else if f==Pcx {
        if d.len()<3*h*(w+w%2).div_ceil(63) { return Err(bad("PCX too short for declared raster")); }
    } else {
        let expected = match f {
            Sgi|Psd => n*3, Sun => n*3+h*(w%2), Dds|Xwd => n*4,
            Ico => 4*n+h*4*w.div_ceil(32), Exr => 12*n+8*h,
            Fits => n.div_ceil(2880)*2880,
            _ => return Err(no("unsupported raster")),
        };
        if d.len()!=expected { return Err(bad("incorrect raster length")); }
    }
    let mut p = vec![[0;3];n];
    match f {
        Sgi|Psd => for (i,v) in p.iter_mut().enumerate() {
            let j = if f==Sgi { (h-1-i/w)*w+i%w } else { i };
            *v = [d[j],d[j+n],d[j+2*n]];
        },
        Fits => {
            if d[n..].iter().any(|&v| v!=0) { return Err(bad("nonzero FITS padding")); }
            for (v,&x) in p.iter_mut().zip(d) { *v = [x;3]; }
        }
        Exr => for (y,row) in d.chunks_exact(8+12*w).enumerate() {
            if number(row,0,4,true)?!=y || number(row,4,4,true)?!=12*w { return Err(bad("invalid EXR scanline")); }
            for x in 0..w {
                for c in 0..3 {
                    let sample = number(row,8+4*((2-c)*w+x),4,true)?;
                    p[y*w+x][c] = u8::try_from(sample).map_err(|_| no("EXR UINT exceeds 8-bit range"))?;
                }
            }
        },
        Pcx => {
            let mut input = d.iter().copied();
            for row in p.chunks_exact_mut(w) {
                for c in 0..3 {
                    let mut x = 0;
                    while x<w+w%2 {
                        let a = input.next().ok_or_else(|| bad("missing PCX token"))?;
                        let (count,v) = if a>=192 {
                            ((a&63) as usize,input.next().ok_or_else(|| bad("missing PCX value"))?)
                        } else { (1,a) };
                        if count==0 || x+count>w+w%2 { return Err(bad("invalid PCX plane run")); }
                        for pixel in &mut row[x..(x+count).min(w)] { pixel[c] = v; }
                        x+=count;
                    }
                }
            }
            if input.next().is_some() { return Err(bad("extra PCX data")); }
        }
        Sun|Ico|Dds|Xwd => {
            if f==Ico && d[4*n..].iter().any(|&v| v!=0) { return Err(no("ICO mask transparency unsupported")); }
            for (i,v) in p.iter_mut().enumerate() {
                let y = if f==Ico { h-1-i/w } else { i/w };
                let j = if f==Sun { y*(3*w+w%2)+3*(i%w) } else { 4*(y*w+i%w) };
                if f==Ico && d[j+3]!=255 { return Err(no("ICO alpha unsupported")); }
                *v = [d[j+2],d[j+1],d[j]];
            }
        }
        JpegLs => {}
        Xbm|Xpm => return Err(no("unexpected text raster")),
    }
    Ok(Image{width:w,height:h,rgb:p})
}

// T.87 A and F. Share the context transitions, but read the coded numbers
// from the input during decoding and derive them from samples during encoding.
struct Stream<'a> {
    input:&'a [u8],output:Vec<u8>,write:bool,index:usize,used:u8,byte:u8,
}

impl Stream<'_> {
    fn field(&mut self,n:u32,value:i32) -> R<i32> {
        let mut result = 0;
        for k in (0..n).rev() {
            let bit = if self.write { (value>>k)&1 } else {
                let b = *self.input.get(self.index).ok_or_else(|| bad("short JPEG-LS scan"))?;
                ((b>>(7-self.used))&1) as i32
            };
            self.byte |= (bit as u8)<<(7-self.used);
            self.used+=1;
            result = (result<<1)|bit;
            if self.used==8 {
                if self.write { self.output.push(self.byte); }
                else if self.byte!=self.input[self.index] { return Err(bad("invalid JPEG-LS stuffed bit")); }
                self.index+=1;
                self.used = u8::from(self.byte==255);
                self.byte = 0;
            }
        }
        Ok(result)
    }

    fn golomb(&mut self,k:u32,limit:u32,value:i32) -> R<i32> {
        let mut prefix = 0;
        let cutoff = limit-9;
        while self.field(1,i32::from(prefix==cutoff || prefix as i32==value>>k))?==0 {
            prefix+=1;
            if prefix>cutoff { return Err(bad("invalid JPEG-LS Golomb prefix")); }
        }
        let v = if prefix==cutoff { self.field(8,value-1)?+1 }
            else { ((prefix as i32)<<k)+self.field(k,value)? };
        // A.7, steps 6–8: RItype=map=0 and Errval=-128 can map to
        // 256. Its escape payload is 255. Regular mode is limited to 255.
        if v>256 || (limit==32 && v==256) { return Err(bad("JPEG-LS error out of range")); }
        // T.87 A.5 and A.7. A short quotient must use its unary code.
        if prefix==cutoff && (v>>k)<cutoff as i32 {
            return Err(bad("unnecessary JPEG-LS Golomb escape"));
        }
        Ok(v)
    }
}

#[derive(Clone,Copy)]
struct Context { n:i32,a:i32,b:i32,c:i32 }

impl Context {
    fn order(self,extra:i32) -> u32 {
        let mut k = 0;
        while self.n<<k<self.a+extra { k+=1; }
        k
    }
    fn update(&mut self,amount:i32,bias:i32) {
        self.a += amount;
        self.b += bias;
        if self.n==64 {
            self.n/=2; self.a/=2; self.b>>=1;
        }
        self.n+=1;
    }
}

fn quant(d:i32) -> i32 {
    d.signum()*match d.abs() { 0=>0,1..=2=>1,3..=6=>2,7..=20=>3,_=>4 }
}

type Scan = (Vec<u8>,Vec<[u8;3]>);

fn jls(w:usize,h:usize,source:Option<&[[u8;3]]>,input:&[u8]) -> R<Scan> {
    const J:[u32;32] = [0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,5,5,6,6,7,7,8,9,10,11,12,13,14,15];
    let mut stream = Stream{input,output:Vec::new(),write:source.is_some(),index:0,used:0,byte:0};
    let mut out:Vec<[u8;3]> = Vec::new();
    let mut contexts = [Context{n:1,a:4,b:0,c:0};367];
    let mut index = 0;
    for y in 0..h {
        let end = (y+1)*w;
        while out.len()<end {
            let i = out.len();
            let x = i%w;
            let b = if y==0 { 0 } else { out[i-w][0] as i32 };
            let a = if x==0 { b } else { out[i-1][0] as i32 };
            let c = if y==0 { 0 } else if x!=0 { out[i-w-1][0] as i32 }
                else if y>=2 { out[i-2*w][0] as i32 } else { 0 };
            let d = if x+1==w || y==0 { b } else { out[i-w+1][0] as i32 };
            let key = 81*quant(d-b)+9*quant(b-c)+quant(c-a);
            if key==0 {
                let mut left = source.map_or(0,|p| p[i..end].iter().take_while(|v| v[0] as i32==a).count());
                while out.len()<end {
                    let span = 1usize<<J[index];
                    let take = span.min(end-out.len());
                    if stream.field(1,i32::from(left>=take))?==0 { break; }
                    out.resize(out.len()+take,[a as u8;3]);
                    if span==take { index = (index+1).min(31); }
                    left = left.saturating_sub(take);
                }
                if out.len()==end { continue; }
                let order = J[index];
                let rem = stream.field(order,left as i32)? as usize;
                if out.len()+rem>=end { return Err(bad("JPEG-LS run crosses row")); }
                out.resize(out.len()+rem,[a as u8;3]);
                index = index.saturating_sub(1);
                let pos = out.len();
                let top = if y==0 { 0 } else { out[pos-w][0] as i32 };
                let same = i32::from(a==top);
                let model = &mut contexts[365+same as usize];
                let k = model.order(same*(model.n/2));
                let sign = if a>top { -1 } else { 1 };
                let err = source.map_or(0,|p| ((p[pos][0] as i32-top)*sign) as i8 as i32);
                let reverse = k==0 && 2*model.b<model.n;
                let flag = i32::from(if reverse { err>0 } else { err<0 });
                let code = stream.golomb(k,31-order,2*err.abs()-same-flag)?;
                let mag = (code+same+1)/2;
                let e = if ((code+same)%2!=0)^reverse { -mag } else { mag };
                let value = (top+sign*e) as u8;
                if value as i32==a || !(-128..=127).contains(&e) { return Err(bad("invalid JPEG-LS run interruption")); }
                out.push([value;3]);
                model.update((code+1-same)/2,i32::from(e<0));
            } else {
                let model = &mut contexts[key.unsigned_abs() as usize];
                let sign = key.signum();
                let prediction = ((a+b-c).clamp(a.min(b),a.max(b))+sign*model.c).clamp(0,255);
                let k = model.order(0);
                let reverse = i32::from(k==0 && 2*model.b<=-model.n);
                let e = source.map_or(0,|p| ((p[i][0] as i32-prediction)*sign) as i8 as i32);
                let code = stream.golomb(k,32,((2*e)^(e>>31))^reverse)?^reverse;
                let error = (code>>1)^-(code&1);
                out.push([(prediction+sign*error) as u8;3]);
                model.update(error.abs(),error);
                if model.b<=-model.n {
                    model.c = (model.c-1).max(-128);
                    model.b = (model.b+model.n).max(1-model.n);
                } else if model.b>0 {
                    model.c = (model.c+1).min(127);
                    model.b = (model.b-model.n).min(0);
                }
            }
        }
    }
    if stream.used!=0 && stream.field(8-stream.used as u32,0)?!=0 { return Err(bad("JPEG-LS padding")); }
    if let Some(p) = source {
        if p!=out { return Err(bad("JPEG-LS reconstruction mismatch")); }
    } else if stream.index!=input.len() { return Err(bad("trailing JPEG-LS data")); }
    Ok((stream.output,out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_mapped_error_cannot_use_escape() {
        // One interrupted run, k=2, mapped error 1. T.87 A.5 requires
        // the unary form. The long form uses 22 zeros, a one and 8 bits.
        let mut data = header(JpegLs,1,1).unwrap();
        data.extend([0,0,1,0,255,217]);
        assert!(decode(JpegLs,&data).is_err());
        let pixel = Image{width:1,height:1,rgb:vec![[1;3]]};
        assert_eq!(decode(JpegLs,&pixel.encode(JpegLs).unwrap()).unwrap(),pixel);
    }

    #[test]
    fn run_interruption_can_map_minus_128_to_256() {
        // Three zero errors in run context 365 reduce k to zero.
        let mut image = Image{width:5,height:5,rgb:vec![[0;3];25]};
        for row in image.rgb.chunks_exact_mut(5) { row[4] = [20;3]; }
        image.rgb[24] = [148;3];
        let mut bytes = header(JpegLs,5,5).unwrap();
        bytes.extend([240,1,246,101,150,0,0,3,254,255,217]);
        assert_eq!(decode(JpegLs,&bytes).unwrap(),image);
        assert_eq!(image.encode(JpegLs).unwrap(),bytes);

        // Context 366 starts with k=2 and cannot map 256.
        let mut invalid = header(JpegLs,1,1).unwrap();
        invalid.extend([0,0,1,255,0,255,217]);
        assert!(decode(JpegLs,&invalid).is_err());
    }

    #[test]
    fn annex_h() {
        for (d,q) in [(0,0),(1,1),(2,1),(3,2),(6,2),(7,3),(20,3),(21,4)] {
            assert_eq!((quant(d),quant(-d)),(q,-q));
        }
        let samples = [0,0,90,74,68,50,43,205,64,145,145,145,100,145,145,145];
        let image = Image{width:4,height:4,rgb:samples.map(|v| [v;3]).to_vec()};
        let data = image.encode(JpegLs).unwrap();
        assert_eq!(&data[25..], &[192,0,0,108,128,32,142,1,192,0,0,87,64,0,0,110,230,0,0,1,188,24,0,0,5,216,0,0,145,96,255,217]);
        assert_eq!(decode(JpegLs,&data).unwrap(),image);
        for i in 0..data.len() { assert!(decode(JpegLs,&data[..i]).is_err()); }
    }
}
