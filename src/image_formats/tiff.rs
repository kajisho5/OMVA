use super::*;
use std::collections::BTreeMap;

mod codes;
mod fax;
mod packbits;
use codes::{Bits,Packed};

#[derive(Clone,Copy)]
struct Order(bool);

impl Order {
    fn short(self,d:[u8;2]) -> usize {
        usize::from(if self.0 {u16::from_le_bytes(d)} else {u16::from_be_bytes(d)})
    }
    fn long(self,d:[u8;4]) -> usize {
        (if self.0 {u32::from_le_bytes(d)} else {u32::from_be_bytes(d)}) as usize
    }
}

#[derive(Clone,Copy)]
struct Field<'a> {
    bytes:&'a [u8],
    word:usize,
    order:Order,
}

fn slice(data:&[u8],at:usize,n:usize) -> R<&[u8]> {
    data.get(at..).and_then(|d| d.get(..n)).ok_or_else(|| bad("TIFF field or segment outside file"))
}

impl Field<'_> {
    fn value(self,i:usize) -> usize {
        let d = &self.bytes[i*self.word..];
        match self.word {
            2=>self.order.short([d[0],d[1]]),
            _=>self.order.long([d[0],d[1],d[2],d[3]]),
        }
    }
}

struct Directory<'a>(BTreeMap<usize,Field<'a>>);

impl<'a> Directory<'a> {
    fn read(data:&'a [u8]) -> R<(Self,Order)> {
        let mut r = Reader(data);
        let order = Order(match r.take(2)? { b"II"=>true,b"MM"=>false,_=>return Err(bad("TIFF byte order")) });
        if order.short(r.word()?)!=42 { return Err(limit("expected classic TIFF")); }
        let at = order.long(r.word()?);
        if at<8 { return Err(bad("TIFF directory overlaps header")); }
        let mut dir = Reader(data.get(at..).ok_or_else(|| bad("TIFF directory outside file"))?);
        let entries = order.short(dir.word()?);
        let mut fields = BTreeMap::new();
        for _ in 0..entries {
            let tag = order.short(dir.word()?);
            let typ = order.short(dir.word()?);
            let n = order.long(dir.word()?);
            let inline = dir.take(4)?;
            if !matches!(tag,256..=259|262|266|273|274|277..=279|284|292|293|317|320|322..=325|338|339|529..=532) {
                continue;
            }
            let word = match typ {3=>2,4=>4,5 if matches!(tag,529|532)=>8,_=>return Err(bad("invalid TIFF field type"))};
            if word!=2 && matches!(tag,258|259|262|266|274|277|284|317|320|338|339) {
                return Err(bad("expected TIFF SHORT field"));
            }
            let len = n.checked_mul(word).ok_or_else(|| bad("TIFF field size overflow"))?;
            let bytes = if len<=4 { &inline[..len] }
                else { slice(data,order.long(Reader(inline).word()?),len)? };
            if fields.insert(tag,Field {bytes,word,order}).is_some() { return Err(bad("repeated TIFF field")); }
        }
        if order.long(dir.word()?)!=0 { return Err(limit("multi-image TIFF")); }
        Ok((Self(fields),order))
    }

    fn get(&self,tag:usize,n:usize) -> R<Field<'a>> {
        let f = *self.0.get(&tag).ok_or_else(|| bad(&format!("missing TIFF field {tag}")))?;
        if f.bytes.len()/f.word!=n { return Err(bad(&format!("invalid count in TIFF field {tag}"))); }
        Ok(f)
    }

    fn single(&self,tag:usize,default:usize) -> R<usize> {
        if !self.0.contains_key(&tag) { return Ok(default); }
        Ok(self.get(tag,1)?.value(0))
    }

    fn uniform(&self,tag:usize,samples:usize) -> R<usize> {
        if !self.0.contains_key(&tag) { return Ok(1); }
        let field = self.get(tag,samples)?;
        let first = field.value(0);
        if (1..samples).any(|i| field.value(i)!=first) { return Err(limit("mixed TIFF component types")); }
        Ok(first)
    }
}

struct Layout {
    width:usize,
    height:usize,
    samples:usize,
    bits:usize,
    planes:usize,
    columns:usize,
    per_plane:usize,
    tiled:bool,
    block:(usize,usize),
}

impl Layout {
    fn new(size:(usize,usize),samples:usize,bits:usize,planar:bool,tiled:bool,block:(usize,usize)) -> R<Self> {
        let (width,height) = size;
        let (w,h) = block;
        count(w,h)?;
        if tiled && (!w.is_multiple_of(16) || !h.is_multiple_of(16)) {
            return Err(bad("TIFF tile dimensions must be multiples of 16"));
        }
        let columns = width.div_ceil(w);
        let per_plane = columns*height.div_ceil(h);
        if per_plane>0x4000000/(w*h) { return Err(limit("excessive TIFF tile padding")); }
        let planes = if planar {samples} else {1};
        Ok(Self {width,height,samples,bits,planes,columns,per_plane,tiled,block})
    }

    fn segments(&self) -> usize { self.per_plane*self.planes }
    fn channels(&self) -> usize { self.samples/self.planes }
    fn stride(&self) -> usize { (self.block.0*self.channels()*self.bits).div_ceil(8) }

    fn region(&self,i:usize) -> (usize,usize,usize,usize) {
        let plane = i/self.per_plane;
        let position = i%self.per_plane;
        let x = (position%self.columns)*self.block.0;
        let y = (position/self.columns)*self.block.1;
        let h = if self.tiled { self.block.1 } else { self.block.1.min(self.height-y) };
        (plane,x,y,h)
    }
}

fn depth(bits:usize) -> R<()> {
    if !matches!(bits,1|2|4|8|10|12|16|32) { return Err(limit("unsupported TIFF bit depth")); }
    Ok(())
}

fn max_code(bits:usize) -> u32 { u32::MAX>>(32-bits) }

fn unpack(data:&[u8],layout:&Layout,rows:usize,codec:usize,options:usize,n:usize) -> R<Vec<u8>> {
    match codec {
        1 if data.len()!=n=>Err(bad("TIFF segment size mismatch")),
        1=>Ok(data.to_vec()),
        2..=4=>fax::decode(data,layout.block.0,rows,codec,options),
        5=>codes::lzw_decode(data,n),
        8|32946=>zlib::inflate(data,n),
        32773=>packbits::unpack(data,n),
        _=>Err(limit("unsupported TIFF compression")),
    }
}

fn position(mut x:usize,mut y:usize,w:usize,h:usize,orientation:usize) -> usize {
    if matches!(orientation,2|3|7|8) { x = w-1-x; }
    if matches!(orientation,3|4|6|7) { y = h-1-y; }
    if orientation<=4 { y*w+x } else { x*h+y }
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let (dir,order) = Directory::read(data)?;
    let (w,h) = (dir.single(256,0)?,dir.single(257,0)?);
    let pixels_count = count(w,h)?;
    let photo = dir.single(262,usize::MAX)?;
    let colors = match photo {0|1|3=>1,2|6=>3,_=>return Err(limit("TIFF photometric interpretation"))};
    let samples = dir.single(277,1)?;
    if !(colors..=colors+1).contains(&samples) { return Err(limit("TIFF component count")); }
    let alpha = dir.single(338,0)?;
    if (samples==colors && alpha!=0) || (samples>colors && !matches!(alpha,1|2)) {
        return Err(limit("TIFF extra sample is not declared as alpha"));
    }
    let bits = dir.uniform(258,samples)?;
    depth(bits)?;
    let floating = match dir.uniform(339,samples)? {
        1=>false,3 if bits==32=>true,_=>return Err(limit("TIFF sample format")),
    };
    let predictor = dir.single(317,1)?;
    if !matches!((predictor,floating),(1,_)|(2,false)|(3,true)) { return Err(limit("TIFF predictor")); }
    let palette = if photo==3 {
        if bits>16 || floating { return Err(limit("TIFF palette index depth")); }
        Some(dir.get(320,3<<bits)?)
    } else { None };
    let codec = dir.single(259,1)?;
    let fax = matches!(codec,2..=4);
    if fax && !(bits==1 && samples==1 && photo<=1) { return Err(bad("fax TIFF must be bilevel")); }
    let options = match codec {3=>dir.single(292,0)?,4=>dir.single(293,0)?,_=>0};
    let reverse = match dir.single(266,1)? {
        1=>false,2 if bits==1 && (fax || codec==1)=>true,_=>return Err(limit("TIFF fill order")),
    };
    let orientation = dir.single(274,1)?;
    if !(1..=8).contains(&orientation) { return Err(bad("TIFF orientation")); }
    let planar = match dir.single(284,1)? {1=>false,2=>true,_=>return Err(bad("TIFF planar configuration"))};
    let tiled = (322..=325).any(|tag| dir.0.contains_key(&tag));
    let block = if tiled {
        if dir.0.contains_key(&273) || dir.0.contains_key(&279) { return Err(bad("TIFF mixes tiles with strips")); }
        (dir.single(322,0)?,dir.single(323,0)?)
    } else { (w,dir.single(278,h)?.min(h)) };
    let layout = Layout::new((w,h),samples,bits,planar,tiled,block)?;
    let offsets = dir.get(if tiled {324} else {273},layout.segments())?;
    let lengths = dir.get(if tiled {325} else {279},layout.segments())?;
    let yuv = if photo==6 {
        if bits!=8 || samples!=3 || predictor!=1 { return Err(limit("unsupported TIFF YCbCr layout")); }
        Some(Yuv::new(&dir)?)
    } else { None };
    let mut pixels = Vec::new();
    let mask = max_code(bits);
    for i in 0..layout.segments() {
        let (plane,x,y,rows) = layout.region(i);
        let pos = offsets.value(i);
        let len = lengths.value(i);
        if pos<8 || len==0 { return Err(bad("invalid TIFF segment range")); }
        let mut data = slice(data,pos,len)?;
        let reversed;
        if reverse {
            reversed = data.iter().map(|v| v.reverse_bits()).collect::<Vec<_>>();
            data = &reversed;
        }
        let expected = yuv.as_ref().map_or_else(|| layout.stride()*rows,|yuv| yuv.bytes(&layout,rows,plane));
        let mut raw = unpack(data,&layout,rows,codec,options,expected)?;
        if raw.len()!=expected { return Err(bad("wrong TIFF decompressed length")); }
        if pixels.is_empty() { pixels.resize(pixels_count,[0.0,0.0,0.0,1.0]); }
        if let Some(color) = &yuv {
            color.unpack(&raw,&layout,i,&mut pixels,orientation);
            continue;
        }
        for (dy,row) in raw.chunks_exact_mut(layout.stride()).take(h-y).enumerate() {
            // Adobe TIFF Technical Note 3: reconstruct by byte significance,
            // preserving the distance between like channels across groups.
            if predictor==3 {
                let step = layout.channels();
                for j in step..row.len() { row[j] = row[j].wrapping_add(row[j-step]); }
            }
            let mut source = Bits::new(row);
            let mut previous = [0u32;4];
            for dx in 0..block.0.min(w-x) {
                let pixel = &mut pixels[position(x+dx,y+dy,w,h,orientation)];
                for (c,last) in previous.iter_mut().enumerate().skip(plane).take(layout.channels()) {
                    let mut v = if predictor==3 {
                        let j = dx*layout.channels()+c-plane;
                        u32::from_be_bytes(std::array::from_fn(|k| row[k*(row.len()/4)+j]))
                    } else { source.take(bits)? };
                    if order.0 && predictor!=3 {
                        if bits==16 { v = u32::from((v as u16).swap_bytes()); }
                        if bits==32 { v = v.swap_bytes(); }
                    }
                    if predictor==2 { v = v.wrapping_add(*last)&mask; *last = v; }
                    let f = if floating { f32::from_bits(v) } else { v as f32/mask as f32 };
                    if !f.is_finite() { return Err(bad("non-finite TIFF sample")); }
                    if c==colors {
                        if !(0.0..=1.0).contains(&f) { return Err(bad("invalid TIFF opacity")); }
                        pixel[3] = f;
                    } else if let Some(map) = palette {
                        for (k,color) in pixel[..3].iter_mut().enumerate() {
                            *color = map.value((k<<bits)+v as usize) as f32/65535.0;
                        }
                    } else if colors==1 {
                        pixel[..3].fill(if photo==0 {1.0-f} else {f});
                    } else { pixel[c] = f; }
                }
            }
        }
    }
    if let Some(color) = yuv {
        for p in &mut pixels { color.convert(p); }
    }
    if alpha==1 {
        for pixel in &mut pixels {
            let a = pixel[3];
            for v in &mut pixel[..3] {
                if a==0.0 && *v!=0.0 { return Err(limit("associated TIFF color at zero opacity")); }
                if a!=0.0 { *v/=a; }
                if !v.is_finite() { return Err(bad("TIFF associated color overflows")); }
            }
        }
    }
    let (width,height) = if orientation<=4 {(w,h)} else {(h,w)};
    Ok(Image {width,height,pixels})
}

#[derive(Default)]
struct Header(BTreeMap<u16,(u16,Vec<u8>)>);

impl Header {
    fn short(&mut self,tag:u16,value:usize,n:usize) {
        self.0.insert(tag,(3,(value as u16).to_le_bytes().repeat(n)));
    }

    fn long(&mut self,tag:u16,value:usize) {
        self.0.insert(tag,(4,(value as u32).to_le_bytes().to_vec()));
    }

    // Reserve offset and length tables, then fill them as strips or tiles
    // are appended. Tables of one value live in the directory entry itself.
    fn encode(mut self,layout:&Layout) -> (Vec<u8>,usize,usize) {
        let (positions,lengths) = if layout.tiled {(324,325)} else {(273,279)};
        for tag in [positions,lengths] { self.0.insert(tag,(4,vec![0;4*layout.segments()])); }
        let mut data = b"II*\0\x08\0\0\0".to_vec();
        data.extend((self.0.len() as u16).to_le_bytes());
        data.resize(14+self.0.len()*12,0);
        let (mut offsets,mut sizes) = (0,0);
        for (i,(tag,(kind,bytes))) in self.0.into_iter().enumerate() {
            let at = 10+12*i;
            let item = match kind {3=>2,4=>4,_=>8};
            data[at..at+2].copy_from_slice(&tag.to_le_bytes());
            data[at+2..at+4].copy_from_slice(&kind.to_le_bytes());
            data[at+4..at+8].copy_from_slice(&((bytes.len()/item) as u32).to_le_bytes());
            let pos = if bytes.len()<=4 {
                data[at+8..at+8+bytes.len()].copy_from_slice(&bytes);
                at+8
            } else {
                let pos = data.len();
                data[at+8..at+12].copy_from_slice(&(pos as u32).to_le_bytes());
                data.extend(bytes);
                pos
            };
            if tag==positions { offsets = pos; }
            if tag==lengths { sizes = pos; }
        }
        (data,offsets,sizes)
    }
}

fn key(p:[f32;4]) -> [u16;3] {
    [p[0],p[1],p[2]].map(|x| (x*65535.0).round() as u16)
}

fn pack(raw:Vec<u8>,layout:&Layout,codec:usize) -> R<Vec<u8>> {
    match codec {
        1=>Ok(raw),
        2..=4=>Ok(fax::encode(&raw,layout.block.0,codec)),
        5=>Ok(codes::lzw_encode(&raw)),
        8=>zlib::deflate(&raw),
        32773=>Ok(packbits::pack(&raw,layout.stride())),
        _=>Err(limit("TIFF compression")),
    }
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    if count(w,h)?!=image.pixels.len() { return Err(bad("TIFF image length mismatch")); }
    let bits = options.bits as usize;
    depth(bits)?;
    let floating = bits==32 && !options.uint;
    let codec = match options.compression {
        Compression::None=>1,Compression::Ccitt=>2,Compression::Group3=>3,Compression::Group4=>4,
        Compression::Lzw=>5,Compression::Deflate=>8,Compression::PackBits=>32773,
        _=>return Err(limit("unsupported TIFF compression")),
    };
    let mut gray = true;
    let mut alpha = false;
    for &[r,g,b,a] in &image.pixels {
        if ![r,g,b,a].iter().all(|v| v.is_finite()) { return Err(bad("non-finite TIFF sample")); }
        if !(0.0..=1.0).contains(&a) || (!floating && [r,g,b].iter().any(|x| !(0.0..=1.0).contains(x))) {
            return Err(limit("sample outside TIFF range"));
        }
        gray &= r==g && g==b;
        alpha |= a!=1.0;
    }
    let fax = matches!(codec,2..=4);
    if fax && (bits!=1 || alpha || !gray || options.palette) { return Err(limit("fax TIFF needs one-bit greyscale")); }
    let photo = if fax {0} else if options.palette {3} else if gray {1} else {2};
    let colors = if photo==2 {3} else {1};
    let samples = colors+usize::from(alpha);
    let block = if let Some(tile) = options.tile { tile } else {
        let stride = (w*bits*if options.planar {1} else {samples}).div_ceil(8);
        (w,(8192/stride).clamp(1,h))
    };
    let layout = Layout::new((w,h),samples,bits,options.planar,options.tile.is_some(),block)?;
    let mut header = Header::default();
    let mut palette = BTreeMap::new();
    if options.palette {
        if alpha || bits>16 { return Err(limit("palette TIFF needs opaque pixels and up to 16 bits")); }
        let size = 1<<bits;
        let mut table = vec![0;size*6];
        for &p in &image.pixels {
            let k = key(p);
            let index = palette.len();
            if let std::collections::btree_map::Entry::Vacant(slot) = palette.entry(k) {
                if index>=size { return Err(limit("too many colors for TIFF palette depth")); }
                slot.insert(index as u32);
                for (c,component) in k.into_iter().enumerate() {
                    let at = 2*(c*size+index);
                    table[at..at+2].copy_from_slice(&component.to_le_bytes());
                }
            }
        }
        header.0.insert(320,(3,table));
    }
    header.long(256,w);
    header.long(257,h);
    header.short(258,bits,samples);
    header.short(259,codec,1);
    header.short(262,photo,1);
    if fax { header.short(266,1,1); }
    header.short(277,samples,1);
    if layout.tiled {
        header.long(322,block.0);
        header.long(323,block.1);
    } else { header.long(278,block.1); }
    for tag in [282,283] { header.0.insert(tag,(5,vec![72,0,0,0,1,0,0,0])); }
    if options.planar { header.short(284,2,1); }
    if codec==3 { header.long(292,0); }
    if codec==4 { header.long(293,0); }
    header.short(296,2,1);
    if alpha { header.short(338,2,1); }
    if floating { header.short(339,3,samples); }
    let (mut out,offsets,sizes) = header.encode(&layout);
    for i in 0..layout.segments() {
        let (plane,x,y,rows) = layout.region(i);
        let mut raw = Packed::default();
        for dy in 0..rows {
            for dx in 0..block.0 {
                let pixel = if x+dx<w && y+dy<h { image.pixels[(y+dy)*w+x+dx] } else { [0.;4] };
                for c in plane..plane+layout.channels() {
                    let f = if c==colors {pixel[3]} else if photo==0 {1.0-pixel[0]} else {pixel[c]};
                    let v = if floating { f.to_bits() }
                        else if photo==3 { palette.get(&key(pixel)).copied().unwrap_or(0) }
                        // The same as the next line, and without a call of a function.
                        else if bits<=16 { (f64::from(f)*f64::from(max_code(bits))+0.5) as u32 }
                        else { (f64::from(f)*f64::from(max_code(bits))).round() as u32 };
                    match bits {
                        32=>raw.data.extend(v.to_le_bytes()),
                        16=>raw.data.extend((v as u16).to_le_bytes()),
                        8=>raw.data.push(v as u8),
                        _=>raw.put(v,bits),
                    }
                }
            }
            raw.align();
        }
        let segment = pack(raw.data,&layout,codec)?;
        let at = out.len();
        if at.checked_add(segment.len()).is_none_or(|end| end>u32::MAX as usize) {
            return Err(limit("classic TIFF offset overflow"));
        }
        let set = |dst:&mut [u8],start:usize,n:usize| {
            dst[start+4*i..start+4*i+4].copy_from_slice(&(n as u32).to_le_bytes());
        };
        set(&mut out,offsets,at);
        set(&mut out,sizes,segment.len());
        out.extend(segment);
    }
    Ok(out)
}

// TIFF 6.0 §§20–21. Subsampled chroma belongs to the whole data unit.
struct Yuv {
    x:usize,
    y:usize,
    weights:[f64;3],
    levels:[f64;6],
}

impl Yuv {
    fn new(d:&Directory) -> R<Self> {
        let (x,y) = if d.0.contains_key(&530) {
            let sub = d.get(530,2)?;
            (sub.value(0),sub.value(1))
        } else { (2,2) };
        if !matches!(x,1|2|4) || !matches!(y,1|2|4) || !matches!(d.single(531,1)?,1|2) {
            return Err(bad("invalid TIFF chroma sampling"));
        }
        let numbers = |tag,out:&mut [f64]| -> R<()> {
            let field = d.get(tag,out.len())?;
            if !matches!(field.word,4|8) { return Err(bad("invalid TIFF reference values")); }
            for (i,n) in out.iter_mut().enumerate() {
                let denom = if field.word==8 {
                    let b = &field.bytes[i*8+4..];
                    field.order.long([b[0],b[1],b[2],b[3]])
                } else { 1 };
                if denom==0 { return Err(bad("zero TIFF denominator")); }
                *n = field.value(i) as f64/denom as f64;
            }
            Ok(())
        };
        let mut weights = [0.299,0.587,0.114];
        if d.0.contains_key(&529) { numbers(529,&mut weights)?; }
        let mut levels = [0.,255.,128.,255.,128.,255.];
        if d.0.contains_key(&532) { numbers(532,&mut levels)?; }
        if levels.chunks_exact(2).any(|p| p[1]<=p[0]) || weights[1]<=0. || weights.iter().any(|&v| v>1.) {
            return Err(bad("invalid TIFF YCbCr matrix or levels"));
        }
        Ok(Self {x,y,weights,levels})
    }

    fn bytes(&self,l:&Layout,h:usize,plane:usize) -> usize {
        let w = l.block.0;
        let cells = w.div_ceil(self.x)*h.div_ceil(self.y);
        if l.planes==1 { cells*(self.x*self.y+2) } else if plane==0 { w*h } else { cells }
    }

    fn unpack(&self,d:&[u8],l:&Layout,i:usize,pixels:&mut [[f32;4]],orientation:usize) {
        let (plane,x,y,rows) = l.region(i);
        let area = self.x*self.y;
        for dy in 0..rows.min(l.height-y) {
            for dx in 0..l.block.0.min(l.width-x) {
                let dst = &mut pixels[position(x+dx,y+dy,l.width,l.height,orientation)];
                let cell = (dy/self.y)*l.block.0.div_ceil(self.x)+dx/self.x;
                if l.planes==1 {
                    let base = cell*(area+2);
                    dst[0] = d[base+dy%self.y*self.x+dx%self.x].into();
                    dst[1] = d[base+area].into();
                    dst[2] = d[base+area+1].into();
                } else if plane==0 { dst[0] = d[dy*l.block.0+dx].into(); }
                else { dst[plane] = d[cell].into(); }
            }
        }
    }

    fn convert(&self,p:&mut [f32;4]) {
        let level = |k:usize| {
            let base = self.levels[k*2];
            (f64::from(p[k])-base)/(self.levels[k*2+1]-base)
        };
        let [kr,kg,kb] = self.weights;
        let y = level(0);
        let r = y+level(2)*(127./255.)*(2.-2.*kr);
        let b = y+level(1)*(127./255.)*(2.-2.*kb);
        let g = (y-kr*r-kb*b)/kg;
        *p = [r,g,b,1.].map(|v| v.clamp(0.,1.) as f32);
    }
}

#[test]
fn rgb_field_counts_and_fill_order() {
    let image = Image {width:1,height:1,pixels:vec![rgba([1,2,4,255])]};
    let bytes = write(&image,Options::default()).unwrap();
    for tag in [258u16,339] {
        let mut data = bytes.clone();
        let pos = if tag==258 {34} else {142};
        data[pos..pos+2].copy_from_slice(&tag.to_le_bytes());
        data[pos+4] = 1;
        data[pos+8] = if tag==258 {8} else {1};
        assert!(read(&data).is_err());
    }
    // Insert a FillOrder field in place of the optional resolution unit.
    let mut data = bytes;
    data[142..144].copy_from_slice(&266u16.to_le_bytes());
    data[70..154].rotate_right(12);
    assert!(read(&data).is_err());
    data[78] = 1;
    assert_eq!(read(&data).unwrap(),image);
}
