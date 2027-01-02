//! Embedded OpenType color strikes. All PNG lengths are bounded by the
//! strike metrics and the actual bytes of a single glyph.
use super::*;

pub struct Bitmap {
    pub width:usize,pub height:usize,pub x:i8,pub y:i8,pub ppem:u8,
    pub pixels:Vec<[u8;4]>,
}

struct Bits<'a> { b:&'a [u8],p:usize }
impl Bits<'_> {
    fn take(&mut self,n:usize) -> R<usize> {
        if self.p+n>8*self.b.len() { return Err(bad("truncated compressed bitmap")); }
        let mut x=0;
        for i in 0..n {
            x|=(((self.b[self.p/8]>>(self.p%8))&1) as usize)<<i;
            self.p+=1;
        }
        Ok(x)
    }
}
struct Tree { start:[usize;16],symbols:[Vec<usize>;16] }
impl Tree {
    fn new(lengths:&[usize]) -> R<Self> {
        let mut t=Self{start:[0;16],symbols:std::array::from_fn(|_| Vec::new())};
        for (i,&n) in lengths.iter().enumerate() {
            if n>15 { return Err(bad("excessive Huffman length")); }
            if n>0 { t.symbols[n].push(i); }
        }
        for n in 1..=15 {
            t.start[n]=2*(t.start[n-1]+t.symbols[n-1].len());
            if t.start[n]+t.symbols[n].len()>1<<n { return Err(bad("oversubscribed Huffman tree")); }
        }
        Ok(t)
    }
    fn symbol(&self,b:&mut Bits) -> R<usize> {
        let mut v=0;
        for n in 1..=15 {
            v=v*2+b.take(1)?;
            if let Some(j)=v.checked_sub(self.start[n]) {
                if let Some(x)=self.symbols[n].get(j) { return Ok(*x); }
            }
        }
        Err(bad("invalid bitmap Huffman code"))
    }
}

fn trees(r:&mut Bits,mode:usize) -> R<(Tree,Tree)> {
    if mode==1 {
        let mut lengths=[8;288];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        return Ok((Tree::new(&lengths)?,Tree::new(&[5;32])?));
    }
    let nl=r.take(5)?+257;
    let nd=r.take(5)?+1;
    let nc=r.take(4)?+4;
    if nl>286 { return Err(bad("invalid literal code count")); }
    let mut c=[0;19];
    for k in [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15].into_iter().take(nc) { c[k]=r.take(3)?; }
    let code=Tree::new(&c)?;
    let mut v=Vec::new();
    while v.len()<nl+nd {
        let (n,x)=match code.symbol(r)? {
            16=>(3+r.take(2)?,*v.last().ok_or_else(|| bad("missing preceding Huffman length"))?),
            17=>(3+r.take(3)?,0),18=>(11+r.take(7)?,0),x=>(1,x),
        };
        if n+v.len()>nl+nd { return Err(bad("bad code repeat")); }
        v.resize(v.len()+n,x);
    }
    if v[256]==0 { return Err(bad("missing end code")); }
    Ok((Tree::new(&v[..nl])?,Tree::new(&v[nl..])?))
}
fn expand(b:&[u8],n:usize) -> R<Vec<u8>> {
    if b.len()<6 || b[0]&15!=8 || b[0]>127 || b[1]&32!=0 || word(b,0)?%31!=0 { return Err(bad("bad PNG zlib header")); }
    let mut r=Bits{b:&b[2..b.len()-4],p:0};
    let mut v=Vec::new();
    let mut blocks=0;
    loop {
        blocks+=1;
        if blocks>4096 { return Err(no("too many image blocks")); }
        let last=r.take(1)?;
        let mode=r.take(2)?;
        if mode==3 { return Err(bad("reserved DEFLATE block")); }
        if mode==0 {
            r.p=r.p.next_multiple_of(8);
            let size=r.take(16)?;
            if r.take(16)?+size!=65535 || v.len()+size>n { return Err(bad("invalid raw block")); }
            v.extend(bytes(r.b,r.p/8,size)?);
            r.p+=8*size;
        } else {
            let (lit,dist)=trees(&mut r,mode)?;
            loop {
                let s=lit.symbol(&mut r)?;
                if s==256 { break; }
                if v.len()==n { return Err(bad("excess image bytes")); }
                if s<256 { v.push(s as u8); continue; }
                let len=match s {
                    257..=264=>s-254,
                    265..=284=>{
                        let q=(s-265)/4+1;
                        3+((4+(s-265)%4)<<q)+r.take(q)?
                    }
                    285=>258,
                    _=>return Err(bad("reserved length code")),
                };
                let j=dist.symbol(&mut r)?;
                let back=match j {
                    0..=3=>j+1,
                    4..=29=>{let q=j/2-1; 1+((2+j%2)<<q)+r.take(q)?}
                    _=>return Err(bad("reserved distance code")),
                };
                if back>v.len() || len+v.len()>n { return Err(bad("invalid PNG copy range")); }
                for _ in 0..len { v.push(v[v.len()-back]); }
            }
        }
        if last!=0 { break; }
    }
    let (mut a,mut z)=(1u32,0u32);
    for &x in &v { a=(a+x as u32)%65521; z=(z+a)%65521; }
    if v.len()!=n || r.p.div_ceil(8)!=r.b.len() || long(b,b.len()-4)?!=z<<16|a { return Err(bad("bad bitmap length or Adler checksum")); }
    Ok(v)
}
fn png(mut b:&[u8],w:usize,h:usize) -> R<Vec<[u8;4]>> {
    b=b.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or_else(|| bad("invalid glyph PNG"))?;
    let mut pal:Vec<[u8;4]>=Vec::new();
    let mut idat=Vec::new();
    let mut channels=0;
    let mut index=0;
    loop {
        let n=long(b,0)? as usize;
        if n>1<<20 || index>1024 { return Err(no("oversized glyph PNG")); }
        let t=tag(b,4)?;
        let data=bytes(b,8,n)?;
        let mut crc=u32::MAX;
        for &x in &b[4..8+n] {
            crc^=x as u32;
            for _ in 0..8 { crc=(crc>>1)^if crc&1!=0 {0xedb88320} else {0}; }
        }
        if long(b,n+8)?!=!crc { return Err(bad("glyph chunk CRC mismatch")); }
        b=tail(b,n+12)?;
        match &t {
            b"IHDR" if index==0 && n==13 && long(data,0)? as usize==w && long(data,4)? as usize==h &&
                data[8]==8 && data[10..]==[0;3]=>{
                channels=match data[9] {3=>1,6=>4,_=>return Err(no("need palette or RGBA emoji"))};
            }
            b"PLTE" if n%3==0 && n<=768 && pal.is_empty()=>{
                pal.extend(data.chunks_exact(3).map(|x| [x[0],x[1],x[2],255]));
            }
            b"tRNS" if n<=pal.len()=>for (c,&a) in pal.iter_mut().zip(data) { c[3]=a; },
            b"IDAT"=>idat.extend(data),
            b"sRGB"=>(),
            b"IEND" if n==0 && b.is_empty() && channels!=0=>break,
            _=>return Err(no("unsupported or malformed embedded PNG chunk")),
        }
        index+=1;
    }
    let stride=w*channels;
    let raw=expand(&idat,(stride+1)*h)?;
    let mut prev=vec![0;stride];
    let mut out=Vec::new();
    for row in raw.chunks_exact(stride+1) {
        let mut v=vec![0;stride];
        for j in 0..stride {
            let a=if j>=channels {v[j-channels]} else {0};
            let b=prev[j];
            let c=if j>=channels {prev[j-channels]} else {0};
            let pred=match row[0] {
                0=>0,1=>a,2=>b,3=>((a as u16+b as u16)/2) as u8,
                4=>{
                    let t=a as i16+b as i16-c as i16;
                    [a,b,c].into_iter().min_by_key(|&x| (t-x as i16).abs()).unwrap_or(0)
                }
                _=>return Err(bad("invalid PNG filter")),
            };
            v[j]=row[j+1].wrapping_add(pred);
        }
        for pixel in v.chunks_exact(channels) {
            out.push(if channels==1 {*pal.get(pixel[0] as usize).ok_or_else(|| bad("missing PNG color"))?}
                else {[pixel[0],pixel[1],pixel[2],pixel[3]]});
        }
        prev=v;
    }
    Ok(out)
}

impl Face {
    pub fn bitmap(&self,g:u16) -> R<Option<Bitmap>> {
        let Some(loc)=self.table(*b"CBLC") else { return Ok(None) };
        let src=self.table(*b"CBDT").ok_or_else(|| bad("missing bitmap data"))?;
        let count=long(loc,4)? as usize;
        if count>256 { return Err(no("too many strikes")); }
        for size in bytes(loc,8,48*count)?.chunks_exact(48) {
            if g<word(size,40)? || g>word(size,42)? { continue; }
            let list=bytes(loc,long(size,0)? as usize,long(size,4)? as usize)?;
            let n=long(size,8)? as usize;
            if n>65536 || size[45]==0 { return Err(bad("invalid strike dimensions")); }
            for r in bytes(list,0,8*n)?.chunks_exact(8) {
                let start=word(r,0)?;
                if g<start || g>word(r,2)? { continue; }
                let sub=tail(list,long(r,4)? as usize)?;
                let i=(g-start) as usize;
                let offsets=|j:usize| match word(sub,0)? {
                    1=>Ok(long(sub,8+4*j)? as usize),3=>u(sub,8+2*j),
                    _=>Err(no("unsupported bitmap index format")),
                };
                let (x,y)=(offsets(i)?,offsets(i+1)?);
                if y<x || y-x>1<<20 { return Err(bad("invalid bitmap offsets")); }
                let d=bytes(tail(src,long(sub,4)? as usize)?,x,y-x)?;
                let p=match word(sub,2)? {17=>5,18=>8,_=>return Err(no("unsupported bitmap glyph format"))};
                let data=bytes(d,p+4,long(d,p)? as usize)?;
                let (width,height)=(d[1] as usize,d[0] as usize);
                if width*height==0 { return Err(bad("empty bitmap")); }
                return Ok(Some(Bitmap{width,height,x:d[2] as i8,y:d[3] as i8,ppem:size[45],pixels:png(data,width,height)?}));
            }
        }
        Ok(None)
    }
}
