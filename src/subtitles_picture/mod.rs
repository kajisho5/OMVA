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

    fn be16(&mut self) -> R<u16> { Ok(u16::from_be_bytes(self.word()?)) }
    fn byte(&mut self) -> R<u8> { Ok(self.take(1)?[0]) }
}

pub type Pixel = [u8;4];

#[derive(Debug,PartialEq,Eq)]
pub struct Picture {
    pub x:u16,
    pub y:u16,
    pub width:u16,
    pub height:u16,
    pub pixels:Vec<Pixel>,
}

fn area(w:u16,h:u16) -> R<usize> {
    if w==0 || h==0 { return Err(bad("empty subtitle bitmap")); }
    if usize::from(w)>(1<<23)/usize::from(h) { return Err(limit("subtitle exceeds 8 Mi pixels")); }
    Ok(usize::from(w)*usize::from(h))
}

struct Bits<'a> { data:&'a [u8], pos:usize }

impl Bits<'_> {
    fn get(&mut self,n:usize) -> R<usize> {
        let mut value = 0;
        for _ in 0..n {
            let b = self.data.get(self.pos/8).ok_or_else(|| bad("truncated subtitle pixel code"))?;
            value = (value<<1)|usize::from((b>>(7-self.pos%8))&1);
            self.pos += 1;
        }
        Ok(value)
    }

    fn align(&mut self) { self.pos = self.pos.div_ceil(8)*8; }

    fn dvb(&mut self,depth:usize) -> R<(usize,usize)> {
        let c = self.get(depth)?;
        if c!=0 { return Ok((1,c)); }
        Ok(match depth {
            2 if self.get(1)?!=0=>(3+self.get(3)?,self.get(2)?),
            2 if self.get(1)?!=0=>(1,0),
            2=>match self.get(2)? {
                0=>(0,0),1=>(2,0),2=>(12+self.get(4)?,self.get(2)?),_=>(29+self.get(8)?,self.get(2)?),
            }
            4=>match self.get(4)? {
                0=>(0,0),n @ 1..=7=>(n+2,0),n @ 8..=11=>(n-4,self.get(4)?),
                12=>(1,0),13=>(2,0),14=>(9+self.get(4)?,self.get(4)?),_=>(25+self.get(8)?,self.get(4)?),
            }
            _=>{
                let n = self.get(8)?;
                if n<128 { (n,0) } else if n<131 { return Err(bad("short DVB colour run")); }
                else { (n-128,self.get(8)?) }
            }
        })
    }
}

fn colour(y:u8,cr:u8,cb:u8,t:u8) -> Pixel {
    if y==0 { return [0;4]; }
    let l = (f64::from(y)-16.0)*255.0/219.0;
    let r = l+1.402*(f64::from(cr)-128.0)*255.0/224.0;
    let b = l+1.772*(f64::from(cb)-128.0)*255.0/224.0;
    let g = (l-0.299*r-0.114*b)/0.587;
    [r,g,b,255.0-f64::from(t)].map(|v| v.round().clamp(0.0,255.0) as u8)
}

fn field(data:&[u8],depth:usize,width:usize,height:usize,table:&[Option<Pixel>;256]) -> R<Vec<Pixel>> {
    let mut b = Bits {data,pos:0};
    let mut out = vec![];
    let mut x = 0;
    while b.pos/8<data.len() {
        let kind = b.get(8)?;
        if kind==0xf0 {
            if x!=width { return Err(bad("DVB line width mismatch")); }
            x = 0;
            continue;
        }
        let expected = match depth { 2=>16,4=>17,_=>18 };
        if kind!=expected { return Err(limit("unsupported DVB pixel map or mixed object depth")); }
        loop {
            let (n,c) = b.dvb(depth)?;
            if n==0 { break; }
            if x+n>width || out.len()+n>width*height { return Err(bad("DVB run outside region")); }
            let pixel = table[c].ok_or_else(|| limit("missing explicit DVB palette entry"))?;
            out.extend(std::iter::repeat_n(pixel,n));
            x += n;
        }
        b.align();
    }
    if x!=0 || out.len()!=width*height { return Err(bad("incomplete DVB object field")); }
    Ok(out)
}

// EN 300 743 section 7.2.3, without a display definition segment.
fn sd_region(x:u16,y:u16,w:u16,h:u16) -> R<()> {
    if u32::from(x)+u32::from(w)>720 || u32::from(y)+u32::from(h)>576 {
        return Err(bad("DVB region outside 720 by 576 display"));
    }
    Ok(())
}

/// One self-contained display set with one region and one full-size
/// interlaced bitmap object, beginning at the segment sync byte.
pub fn dvb(data:&[u8]) -> R<Picture> {
    let mut r = Reader(data);
    let mut segments = [None;4];
    let mut page = None;
    let mut ended = false;
    while !r.0.is_empty() {
        if r.byte()?!=15 { return Err(bad("invalid DVB sync byte")); }
        let kind = r.byte()?;
        let id = r.be16()?;
        if page.replace(id).is_some_and(|n| n!=id) { return Err(limit("multiple DVB pages")); }
        let n = r.be16()?;
        let p = r.take(usize::from(n))?;
        if kind==128 {
            if !p.is_empty() || !r.0.is_empty() { return Err(bad("unexpected bytes after display end")); }
            ended = true;
            break;
        }
        if !(16..=19).contains(&kind) { return Err(limit("unknown DVB display segment")); }
        if segments[usize::from(kind-16)].replace(p).is_some() { return Err(limit("multiple DVB regions or objects")); }
    }
    let [Some(page),Some(region),Some(clut),Some(object)] = segments else { return Err(bad("incomplete DVB display")); };
    if !ended || page.len()<8 || region.len()<16 { return Err(bad("missing DVB composition or display end")); }
    if page.len()!=8 || region.len()!=16 || region[12..14]!=[0,0] || region[14]&15!=0 || region[15]!=0 {
        return Err(limit("expected one full-region DVB pixel object"));
    }
    let pair = |a:&[u8],i:usize| u16::from_be_bytes([a[i],a[i+1]]);
    let (x,y,width,height) = (pair(page,4),pair(page,6),pair(region,2),pair(region,4));
    area(width,height)?;
    sd_region(x,y,width,height)?;
    let depth = match (region[6]>>2)&7 { 1=>2,2=>4,3=>8,_=>return Err(limit("unknown DVB region depth")) };
    let mut cl = Reader(clut);
    let mut obj = Reader(object);
    if page[2]!=region[0] || cl.byte()?!=region[7] || obj.be16()?!=pair(region,10) { return Err(bad("DVB identifier mismatch")); }
    cl.byte()?;
    let mut table = [None;256];
    while !cl.0.is_empty() {
        let index = cl.byte()?;
        let flags = cl.byte()?;
        if (flags>>5).count_ones()!=1 { return Err(bad("expected one DVB CLUT depth")); }
        let [y,cr,cb,t] = if flags&1!=0 {
            cl.word()?
        } else {
            let [a,b] = cl.word()?;
            [a&252,((a&3)<<6)|((b>>2)&48),(b<<2)&240,(b&3)<<6]
        };
        if y==0 && [cr,cb,t]!=[0;3] { return Err(bad("nonzero transparent DVB CLUT components")); }
        let p = colour(y,cr,cb,t);
        if flags & match depth {2=>128,4=>64,_=>32}!=0 { table[usize::from(index)] = Some(p); }
    }
    if obj.byte()?&14!=0 { return Err(limit("DVB object is not a replacing bitmap")); }
    let (a,b) = (usize::from(obj.be16()?),usize::from(obj.be16()?));
    let (w,h) = (usize::from(width),usize::from(height));
    let top = field(obj.take(a)?,depth,w,h.div_ceil(2),&table)?;
    let bottom = if b==0 { None } else { Some(field(obj.take(b)?,depth,w,h/2,&table)?) };
    if !matches!(obj.0,[]|[0]) { return Err(bad("trailing DVB object bytes")); }
    let mut pixels = Vec::with_capacity(w*h);
    for i in 0..h {
        let src = if i%2==0 { &top } else { bottom.as_ref().unwrap_or(&top) };
        let start = i/2*w;
        pixels.extend(&src[start..start+w]);
    }
    Ok(Picture {x,y,width,height,pixels})
}

/// A complete DVD SPU and the sixteen RGB entries from the program chain.
pub fn dvd(data:&[u8],palette:&[[u8;3];16]) -> R<Picture> {
    let mut r = Reader(data);
    if usize::from(r.be16()?)!=data.len() { return Err(bad("DVD SPU size mismatch")); }
    let control = usize::from(r.be16()?);
    if control<4 || control>=data.len() { return Err(bad("DVD control offset outside packet")); }
    let (mut colours,mut alpha,mut rect,mut fields) = (None,None,None,None);
    let mut at = control;
    let mut started = false;
    loop {
        let mut cmd = Reader(&data[at..]);
        cmd.be16()?;
        let next = usize::from(cmd.be16()?);
        loop {
            match cmd.byte()? {
                0|1=>started = true,
                2=>(),
                3 if colours.is_none()=>colours = Some(cmd.be16()?),
                4 if alpha.is_none()=>alpha = Some(cmd.be16()?),
                5 if rect.is_none()=>{
                    let mut pos = Bits {data:cmd.take(6)?,pos:0};
                    rect = Some((pos.get(12)?,pos.get(12)?,pos.get(12)?,pos.get(12)?));
                }
                6 if fields.is_none()=>fields = Some((usize::from(cmd.be16()?),usize::from(cmd.be16()?))),
                255=>break,
                _=>return Err(limit("DVD palette changes or unsupported display command")),
            }
        }
        if next==at { break; }
        if next<data.len()-cmd.0.len() || next>=data.len() { return Err(bad("invalid DVD command link")); }
        at = next;
    }
    let (Some(map),Some(opacity),Some((x,right,y,bottom)),Some((top,low))) = (colours,alpha,rect,fields)
        else { return Err(bad("missing DVD display parameters")); };
    if !started || x>right || y>bottom || top<4 || low<top || low>control { return Err(bad("invalid DVD field offsets or rectangle")); }
    let (w,h) = (right-x+1,bottom-y+1);
    area(w as u16,h as u16)?;
    let mut src = [Bits {data:&data[top..low],pos:0},Bits {data:&data[low..control],pos:0}];
    let mut pixels = Vec::new();
    for j in 0..h {
        let bits = &mut src[j%2];
        let mut left = w;
        while left>0 {
            let mut code = bits.get(4)?;
            for min in [4,16,64] {
                if code>=min { break; }
                code = (code<<4)|bits.get(4)?;
            }
            let n = if code<4 { left } else { code>>2 };
            if n>left { return Err(bad("DVD pixel run crosses row")); }
            let shift = 4*(code&3);
            let [r,g,b] = palette[usize::from((map>>shift)&15)];
            let a = ((opacity>>shift)&15) as u8*17;
            pixels.extend(std::iter::repeat_n([r,g,b,a],n));
            left -= n;
        }
        bits.align();
    }
    Ok(Picture {x:x as u16,y:y as u16,width:w as u16,height:h as u16,pixels})
}

pub fn pgs(_data:&[u8]) -> R<Picture> {
    Err(limit("Blu-ray Part 3 section 9.14 unavailable for PGS composition"))
}

pub struct Indexed<'a> {
    pub x:u16,
    pub y:u16,
    pub width:u16,
    pub height:u16,
    pub codes:&'a [u8],
}

fn length(n:usize) -> R<[u8;2]> {
    Ok(u16::try_from(n).map_err(|_| limit("subtitle segment exceeds 65535 bytes"))?.to_be_bytes())
}

impl Indexed<'_> {
    fn check(&self,size:usize) -> R<()> {
        if self.codes.len()!=area(self.width,self.height)? || self.codes.iter().any(|&x| usize::from(x)>=size) {
            return Err(bad("subtitle index or pixel count mismatch"));
        }
        Ok(())
    }

    /// One acquisition display set. Palette entries are Y, Cr, Cb, transparency.
    pub fn write_dvb(&self,palette:&[[u8;4]]) -> R<Vec<u8>> {
        if palette.len()>256 { return Err(limit("DVB palette exceeds 256 entries")); }
        self.check(palette.len())?;
        sd_region(self.x,self.y,self.width,self.height)?;
        let mut out = vec![];
        let mut segment = |kind:u8,body:&[u8]| -> R<()> {
            out.extend([15,kind,0,1]);
            out.extend(length(body.len())?);
            out.extend(body);
            Ok(())
        };
        let [x,u] = self.x.to_be_bytes();
        let [y,v] = self.y.to_be_bytes();
        segment(16,&[5,7,1,255,x,u,y,v])?;
        let [w,a] = self.width.to_be_bytes();
        let [h,b] = self.height.to_be_bytes();
        segment(17,&[1,15,w,a,h,b,111,1,0,3,0,1,0,0,240,0])?;
        let mut colours = vec![1,15];
        for (i,p) in palette.iter().enumerate() {
            colours.extend([i as u8,63]);
            colours.extend(if p[0]==0 { [0;4] } else { *p });
        }
        segment(18,&colours)?;
        let mut object = vec![0,1,1,0,0,0,0];
        for parity in 0..2 {
            let start = object.len();
            for row in self.codes.chunks_exact(usize::from(self.width)).skip(parity).step_by(2) {
                object.push(18);
                for &code in row {
                    if code==0 { object.extend([0,1]); } else { object.push(code); }
                }
                object.extend([0,0,240]);
                if object.len()>65535 { return Err(limit("DVB object too large")); }
            }
            let n = length(object.len()-start)?;
            object[3+2*parity..5+2*parity].copy_from_slice(&n);
        }
        if object.len()%2!=0 { object.push(0); }
        segment(19,&object)?;
        segment(128,&[])?;
        Ok(out)
    }

    /// Emit a static SPU. Each nibble in map/alpha corresponds to one
    /// pixel code, starting at the low end for the background.
    pub fn write_dvd(&self,map:u16,alpha:u16) -> R<Vec<u8>> {
        self.check(4)?;
        if u32::from(self.x)+u32::from(self.width)>4096 || u32::from(self.y)+u32::from(self.height)>4096 {
            return Err(limit("DVD rectangle exceeds 12-bit coordinates"));
        }
        let mut out = vec![0;4];
        let mut offsets = vec![];
        for parity in 0..2 {
            offsets.extend(length(out.len())?);
            for row in self.codes.chunks_exact(usize::from(self.width)).skip(parity).step_by(2) {
                for pair in row.chunks(2) {
                    out.push(((4+pair[0])<<4)|pair.get(1).map_or(0,|x| 4+x));
                }
                if out.len()>65535 { return Err(limit("DVD object too large")); }
            }
        }
        let addr = length(out.len())?;
        out[2..4].copy_from_slice(&addr);
        out.extend([0,0,addr[0],addr[1],3]);
        out.extend(map.to_be_bytes());
        out.push(4);
        out.extend(alpha.to_be_bytes());
        out.push(5);
        for (x,n) in [(self.x,self.width),(self.y,self.height)] {
            let last = x+n-1;
            out.extend([(x>>4) as u8,((x<<4)|(last>>8)) as u8,last as u8]);
        }
        out.push(6);
        out.extend(offsets);
        out.extend([1,255]);
        let n = length(out.len())?;
        out[..2].copy_from_slice(&n);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        let codes = [1,0,1,0,1,0,1,1,1];
        let src = Indexed {x:14,y:9,width:3,height:3,codes:&codes};
        let mut palette = [[0;3];16];
        palette[1] = [255;3];
        let d = src.write_dvd(0x3210,0xfff0).unwrap();
        let b = src.write_dvb(&[[0,0,0,255],[235,128,128,0]]).unwrap();
        let picture = Picture {x:14,y:9,width:3,height:3,pixels:codes.map(|n| [n*255;4]).to_vec()};
        assert_eq!(dvd(&d,&palette).unwrap(),picture);
        assert_eq!(dvb(&b).unwrap(),picture);
        for i in 0..d.len() { assert!(dvd(&d[..i],&palette).is_err()); }
        for i in 0..b.len() { assert!(dvb(&b[..i]).is_err()); }
    }

    #[test]
    fn runs() {
        let mut table = [None;256];
        table[1] = Some([255;4]);
        for (depth,data,n) in [(2,&[16,64,240][..],1),(4,&[17,16,0,240],1),(8,&[18,0,131,1,0,0,240],3)] {
            assert_eq!(field(data,depth,n,1,&table).unwrap(),vec![[255;4];n]);
            assert!(field(data,depth,n+1,1,&table).is_err());
        }
    }
}

#[test]
fn standard_definition_bounds_and_clut() {
    let palette = [[0,1,2,255],[235,128,128,0]];
    let src = Indexed {x:719,y:575,width:1,height:1,codes:&[0]};
    let b = src.write_dvb(&palette).unwrap();
    assert_eq!(dvb(&b).unwrap().pixels,[[0;4]]);
    assert_eq!(&b[46..50],&[0;4]);
    for (index,value) in [(11,208),(13,64),(45,127),(45,31),(51,31),(47,1),(48,1),(49,1),(b.len()-7,1)] {
        let mut changed = b.clone();
        changed[index] = value;
        assert!(dvb(&changed).is_err(),"byte {index}");
    }
    for (x,y) in [(720,0),(0,576),(u16::MAX,0)] {
        assert!(Indexed {x,y,..src}.write_dvb(&palette).is_err());
    }
}
