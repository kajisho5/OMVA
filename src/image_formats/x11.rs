//! https://www.fileformat.info/format/xbm/egff.htm (X10/X11 declarations)
//! https://www.x.org/docs/XPM/xpm.pdf chapter 2
//! https://www.x.org/releases/current/doc/libX11/libX11/libX11.html
//! RGB device specifications. Normalize each component by its precision
//! for image interchange, as in ImageMagick.
use super::*;
use std::collections::BTreeMap;
use std::fmt::Write;

struct Text<'a>(&'a str);

impl<'a> Text<'a> {
    fn skip(&mut self) -> R<()> {
        loop {
            self.0 = self.0.trim_ascii_start();
            if let Some(t) = self.0.strip_prefix("/*") {
                self.0 = t.split_once("*/").ok_or_else(|| bad("unterminated image comment"))?.1;
            } else if let Some(t) = self.0.strip_prefix("//") {
                self.0 = t.split_once('\n').map_or("",|(_,r)| r);
            } else { return Ok(()); }
        }
    }

    fn eat(&mut self,s:&str) -> R<bool> {
        self.skip()?;
        if let Some(t) = self.0.strip_prefix(s) { self.0 = t; Ok(true) } else { Ok(false) }
    }

    fn require(&mut self,s:&str) -> R<()> {
        if self.eat(s)? { Ok(()) } else { Err(bad("missing delimiter in image array")) }
    }

    fn word(&mut self) -> R<&'a str> {
        self.skip()?;
        let n = self.0.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b==b'_').count();
        if n==0 { return Err(bad("missing image array identifier or value")); }
        let (v,end) = self.0.split_at(n);
        self.0 = end;
        Ok(v)
    }

    fn number(&mut self) -> R<usize> {
        let v = self.word()?.trim_end_matches(['U','u','L','l']);
        let (base,digits) = if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            (16,hex)
        } else if v.starts_with('0') { (8,v) } else { (10,v) };
        usize::from_str_radix(digits,base).map_err(|_| bad("invalid XBM integer"))
    }

    fn array(&mut self) -> R<()> {
        self.require("[")?;
        if !self.eat("]")? { self.number()?; self.require("]")?; }
        self.require("=")?;
        self.require("{")
    }

    fn finish(&mut self) -> R<()> {
        self.eat(",")?;
        self.require("}")?;
        self.require(";")?;
        self.skip()?;
        if !self.0.is_empty() { return Err(bad("trailing text after image array")); }
        Ok(())
    }

    fn sample(&mut self,comma:bool) -> R<&'a str> {
        if comma { self.require(",")?; }
        self.require("\"")?;
        let (v,t) = self.0.split_once('"').ok_or_else(|| bad("unterminated XPM string"))?;
        if v.contains(['\\','\n','\r','\0']) { return Err(limit("XPM requires literal single-line strings")); }
        self.0 = t;
        Ok(v)
    }
}

fn bitmap(mut t:Text<'_>) -> R<Image> {
    let mut prefix = None;
    let (mut w,mut h) = (None,None);
    while t.eat("#")? {
        if t.word()? != "define" { return Err(limit("unexpected XBM preprocessor directive")); }
        let key = t.word()?;
        let value = t.number()?;
        let (base,slot) = if let Some(s) = key.strip_suffix("_width") { (s,&mut w) }
            else if let Some(s) = key.strip_suffix("_height") { (s,&mut h) }
            else if key.ends_with("_x_hot") || key.ends_with("_y_hot") { continue; }
            else { return Err(bad("unknown XBM definition")); };
        if prefix.replace(base).is_some_and(|s| s!=base) || slot.replace(value).is_some() {
            return Err(bad("conflicting XBM dimensions"));
        }
    }
    let (Some(width),Some(height)) = (w,h) else { return Err(bad("missing XBM dimensions")); };
    count(width,height)?;
    let bits = loop {
        match t.word()? {
            "static"|"const"|"unsigned"|"signed"=>continue,
            "short"=>break 16,"char"=>break 8,
            _=>return Err(bad("invalid XBM array type")),
        }
    };
    if t.word()?.strip_suffix("_bits")!=prefix { return Err(bad("XBM array name does not match dimensions")); }
    t.array()?;
    let mut pixels = Vec::new();
    for _ in 0..height {
        for x in (0..width).step_by(bits) {
            if !pixels.is_empty() { t.require(",")?; }
            let value = t.number()?;
            if value>=1<<bits { return Err(bad("XBM data exceeds declared item size")); }
            // A single black pixel at x=0 is 0x01 in both FFmpeg and
            // ImageMagick X11 output. Row padding is outside the image.
            for i in 0..bits.min(width-x) {
                let y = if value&(1<<i)==0 {1.0} else {0.0};
                pixels.push([y,y,y,1.0]);
            }
        }
    }
    t.finish()?;
    Ok(Image {width,height,pixels})
}

fn export_bitmap(im:&Image) -> R<Vec<u8>> {
    let (w,h) = (im.width,im.height);
    let mut out = format!("#define pic_width {w}\n#define pic_height {h}\nstatic unsigned char pic_bits[] = {{\n");
    let mut at = 0;
    for row in im.pixels.chunks_exact(w) {
        for group in row.chunks(8) {
            let mut value = 0u8;
            for (i,p) in group.iter().enumerate() {
                if p==&[0.0,0.0,0.0,1.0] { value |= 1<<i; }
                else if p!=&[1.0;4] { return Err(limit("XBM requires opaque black or white")); }
            }
            if at!=0 { out.push_str(if at%12==0 {",\n"} else {", "}); }
            write!(out,"0x{value:02x}").map_err(|_| bad("XBM output error"))?;
            at+=1;
        }
    }
    out.push_str("\n};\n");
    Ok(out.into_bytes())
}

fn component(v:&str) -> R<f32> {
    if !(1..=4).contains(&v.len()) || !v.bytes().all(|b| b.is_ascii_hexdigit()) { return Err(bad("invalid XPM RGB component")); }
    let c = u16::from_str_radix(v,16).map_err(|_| bad("invalid XPM RGB component"))?;
    Ok(f32::from(c)/((1u32<<(4*v.len()))-1) as f32)
}

fn color(s:&str) -> R<[f32;4]> {
    if s=="none" { return Ok([0.0;4]); }
    if let Some(rgb) = s.strip_prefix('#') {
        if !matches!(rgb.len(),3|6|9|12) || !rgb.is_ascii() { return Err(bad("invalid XPM hexadecimal color")); }
        let n = rgb.len()/3;
        return Ok([component(&rgb[..n])?,component(&rgb[n..2*n])?,component(&rgb[2*n..])?,1.0]);
    }
    if let Some(rgb) = s.strip_prefix("rgb:") {
        let mut iter = rgb.split('/');
        let mut next = || component(iter.next().unwrap_or(""));
        let c = [next()?,next()?,next()?,1.0];
        if iter.next().is_some() { return Err(bad("extra XPM RGB component")); }
        return Ok(c);
    }
    // Common X11 names used in indexed icons. In the X11 color space
    // green, gray, maroon and purple differ from their CSS namesakes.
    let name = s.replace("grey","gray");
    let code:u32 = match name.as_str() {
        "black"=>0,"white"=>0xffffff,"red"=>0xff0000,"green"|"lime"=>0x00ff00,"blue"=>0x0000ff,
        "cyan"|"aqua"=>0x00ffff,"magenta"|"fuchsia"=>0xff00ff,"yellow"=>0xffff00,"orange"=>0xffa500,
        "gray"=>0xbebebe,"dimgray"=>0x696969,"darkgray"=>0xa9a9a9,"lightgray"=>0xd3d3d3,
        "gainsboro"=>0xdcdcdc,"whitesmoke"=>0xf5f5f5,"silver"=>0xc0c0c0,"snow"=>0xfffafa,
        "navy"|"navyblue"=>0x000080,"deepskyblue"=>0x00bfff,"lightblue"=>0xadd8e6,"skyblue"=>0x87ceeb,
        "steelblue"=>0x4682b4,"royalblue"=>0x4169e1,"darkblue"=>0x00008b,"darkcyan"=>0x008b8b,
        "teal"=>0x008080,"olive"=>0x808000,"springgreen"=>0x00ff7f,"chartreuse"=>0x7fff00,
        "lightgreen"=>0x90ee90,"darkgreen"=>0x006400,"forestgreen"=>0x228b22,"limegreen"=>0x32cd32,
        "gold"=>0xffd700,"khaki"=>0xf0e68c,"coral"=>0xff7f50,"pink"=>0xffc0cb,"hotpink"=>0xff69b4,
        "violet"=>0xee82ee,"purple"=>0xa020f0,"maroon"=>0xb03060,"brown"=>0xa52a2a,
        "darkred"=>0x8b0000,"darkmagenta"=>0x8b008b,"tan"=>0xd2b48c,"beige"=>0xf5f5dc,
        _=>{
            let n = name.strip_prefix("gray").and_then(|v| v.parse::<u32>().ok()).filter(|&n| n<=100)
                .ok_or_else(|| limit("unknown XPM color name, use #RRGGBB"))?;
            let v = ((n*255+50)/100-u32::from(matches!(n,50|90))) as u8;
            return Ok(rgba([v,v,v,255]));
        }
    };
    let [_,r,g,b] = code.to_be_bytes();
    Ok(rgba([r,g,b,255]))
}

fn palette_entry(s:&str) -> R<[f32;4]> {
    let mut values:[String;5] = std::array::from_fn(|_| String::new());
    let mut current = None;
    for token in s.split_ascii_whitespace() {
        let key = ["c","g","g4","m","s"].iter().position(|&key| key==token);
        if let Some(i) = key {
            if !values[i].is_empty() { return Err(bad("duplicate XPM color field")); }
            current = Some(i);
        } else {
            let i = current.ok_or_else(|| bad("missing XPM color key"))?;
            if values[i].len()>256 { return Err(limit("oversized XPM color value")); }
            values[i].push_str(token);
        }
    }
    let v = values[..4].iter().find(|v| !v.is_empty()).ok_or_else(|| bad("XPM color lacks a visual value"))?;
    color(&v.to_ascii_lowercase())
}

fn pixmap(mut t:Text<'_>) -> R<Image> {
    t.0 = t.0.trim_ascii_start();
    if !t.0.starts_with("/* XPM */") { return Err(bad("missing XPM signature")); }
    loop {
        match t.word()? {
            "static"|"const"=>continue,"char"=>break,
            _=>return Err(bad("invalid XPM string array type")),
        }
    }
    t.require("*")?;
    if t.word()?=="const" { t.word()?; }
    t.array()?;
    let mut fields = t.sample(false)?.split_ascii_whitespace();
    let mut next = || fields.next().and_then(|v| v.parse::<usize>().ok()).ok_or_else(|| bad("invalid XPM dimension or palette"));
    let (width,height,n,cpp) = (next()?,next()?,next()?,next()?);
    let pixels_count = count(width,height)?;
    if n==0 || cpp==0 || cpp>t.0.len()/pixels_count || n>t.0.len()/cpp { return Err(bad("invalid XPM palette size or key width")); }
    let mut tail = fields.next();
    if let Some(v) = tail.filter(|&v| v!="XPMEXT") {
        if v.parse::<usize>().is_err() || fields.next().and_then(|s| s.parse::<usize>().ok()).is_none() {
            return Err(bad("invalid XPM hotspot"));
        }
        tail = fields.next();
    }
    if tail.is_some_and(|v| v!="XPMEXT") || fields.next().is_some() { return Err(bad("extra XPM fields")); }
    let mut colors = BTreeMap::new();
    for _ in 0..n {
        let (key,desc) = t.sample(true)?.split_at_checked(cpp).ok_or_else(|| bad("short XPM palette entry"))?;
        if colors.insert(key,palette_entry(desc)?).is_some() { return Err(bad("duplicate XPM palette key")); }
    }
    let mut pixels = Vec::new();
    for _ in 0..height {
        let row = t.sample(true)?;
        if row.len()!=width*cpp { return Err(bad("incorrect XPM row length")); }
        for key in row.as_bytes().chunks_exact(cpp) {
            pixels.push(*colors.get(std::str::from_utf8(key).map_err(|_| bad("invalid XPM key"))?).ok_or_else(|| bad("undefined XPM color"))?);
        }
    }
    if tail.is_some() {
        let mut first = true;
        loop {
            let ext = t.sample(true)?;
            if ext=="XPMENDEXT" { break; }
            if first && ext.split_ascii_whitespace().next()!=Some("XPMEXT") { return Err(bad("invalid XPM extension")); }
            first = false;
        }
    }
    t.finish()?;
    Ok(Image {width,height,pixels})
}

fn key(out:&mut String,mut id:usize,cpp:usize) {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-";
    for _ in 0..cpp {
        out.push(char::from(alphabet[id%64]));
        id/=64;
    }
}

fn export_pixmap(im:&Image,bits:u8) -> R<Vec<u8>> {
    if !matches!(bits,4|8|12|16) { return Err(limit("choose 4, 8, 12 or 16 bits per XPM color component")); }
    let max = ((1u32<<bits)-1) as f32;
    let quantize = |p:[f32;4]| if p[3]==0.0 { [0u16;4] } else { p.map(|x| (x*max).round() as u16) };
    let mut palette = BTreeMap::new();
    for &p in &im.pixels {
        if p[3]!=0.0 && p[3]!=1.0 { return Err(limit("XPM requires fully transparent or opaque pixels")); }
        let id = palette.len();
        palette.entry(quantize(p)).or_insert(id);
    }
    let n = palette.len();
    let mut cpp = 1;
    while 64usize.pow(cpp)<n { cpp+=1; }
    let cpp = cpp as usize;
    let (w,h) = (im.width,im.height);
    let mut out = format!("/* XPM */\nstatic char *pic[] = {{\n\"{w} {h} {n} {cpp}\",\n");
    let digits = usize::from(bits/4);
    for ([r,g,b,a],&id) in &palette {
        out.push('"');
        key(&mut out,id,cpp);
        if *a==0 { out.push_str(" c None"); }
        else {
            write!(out," c #{r:0digits$X}{g:0digits$X}{b:0digits$X}").map_err(|_| bad("XPM output error"))?;
        }
        out.push_str("\",\n");
    }
    for (i,row) in im.pixels.chunks_exact(im.width).enumerate() {
        out.push('"');
        for &p in row { key(&mut out,palette[&quantize(p)],cpp); }
        out.push_str(if i+1<h { "\",\n" } else { "\"\n};\n" });
    }
    Ok(out.into_bytes())
}

pub(super) fn read(f:Format,data:&[u8]) -> R<Image> {
    let text = Text(std::str::from_utf8(data).map_err(|_| bad("invalid X11 text encoding"))?);
    if f==Format::Xbm { bitmap(text) } else { pixmap(text) }
}

pub(super) fn write(f:Format,image:&Image,o:Options) -> R<Vec<u8>> {
    if f==Format::Xbm { export_bitmap(image) } else { export_pixmap(image,o.bits) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_padding_and_words() {
        let h = "#define test_width 9\n#define test_height 2\n#define test_x_hot 0\n";
        let bytes = format!("{h}static unsigned char test_bits[] = {{ 1,255, /* pad */ 0x02,0, }};");
        let words = format!("{h}static short test_bits[] = {{0xFF01,2}};");
        let img = read(Format::Xbm,bytes.as_bytes()).unwrap();
        assert_eq!(img,read(Format::Xbm,words.as_bytes()).unwrap());
        for (i,p) in img.pixels.iter().enumerate() {
            assert_eq!(p[0]==0.0,matches!(i,0|8|10));
        }
        assert!(read(Format::Xbm,bytes.replace("255","256").as_bytes()).is_err());
    }

    #[test]
    fn literal_keys() {
        let src = br##"/* XPM */
            static const char *p[] = {
                "3 1 3 2 1 0 XPMEXT",
                "   m white c None",
                "a  m black c Light Blue",
                " b g #000 c #0000FFFF8000",
                "  a  b",
                "XPMEXT example", "XPMENDEXT"
            };"##;
        let img = read(Format::Xpm,src).unwrap();
        assert_eq!(img.pixels,[[0.0;4],rgba([173,216,230,255]),[0.0,1.0,32768.0/65535.0,1.0]]);
        let out = export_pixmap(&img,16).unwrap();
        assert_eq!(read(Format::Xpm,&out).unwrap(),img);
        for cut in 0..out.len()-1 { assert!(read(Format::Xpm,&out[..cut]).is_err()); }
    }
}
