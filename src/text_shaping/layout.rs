//! OpenType font selection, glyph substitution and design-unit positioning.
use super::*;
use crate::font::{Font,Contour};
use std::collections::BTreeMap;

type Tag = [u8;4];
fn tail(d:&[u8],p:usize) -> R<&[u8]> { d.get(p..).ok_or_else(|| bad("font offset out of bounds")) }
fn u(d:&[u8],p:usize) -> R<usize> { Ok(word(d,p)? as usize) }
fn tag(d:&[u8],p:usize) -> R<Tag> { bytes(d,p,4)?.try_into().map_err(|_| bad("missing tag")) }
fn sub(d:&[u8],p:usize) -> R<&[u8]> { offset(d,p,2) }

pub struct Face {
    data:Vec<u8>,
    tables:BTreeMap<Tag,(usize,usize)>,
    font:Option<Font>,
    pub name:String,
    pub ascent:f64,
    pub descent:f64,
    pub em:f64,
    pub bold:bool,
    pub italic:bool,
}

#[derive(Clone,Debug)]
pub struct Positioned {
    pub glyph:u16,pub cluster:usize,pub advance:f64,pub x:f64,pub y:f64,
    form:Tag,
}

impl Face {
    pub fn underline(&self) -> R<(f64,f64)> {
        let Some(t)=self.table(*b"post") else { return Ok((-self.em/16.,self.em/20.)); };
        Ok((word(t,8)? as i16 as f64,(word(t,10)? as i16 as f64).abs()))
    }

    /// The first face in a TTC has number one, as in Font::read.
    pub fn read(data:Vec<u8>,number:usize) -> R<Self> {
        Self::instance(data,number,&[])
    }
    pub fn instance(data:Vec<u8>,number:usize,axes:&[(Tag,f64)]) -> R<Self> {
        if data.len()>64<<20 || number==0 || number>4096 { return Err(no("font file or face number outside limits")); }
        let dir = if data.starts_with(b"ttcf") {
            if number>long(&data,8)? as usize { return Err(bad("collection face missing")); }
            tail(&data,long(&data,8+number*4)? as usize)?
        } else {
            if number!=1 { return Err(bad("single face font")); }
            &data[..]
        };
        let count = u(dir,4)?;
        if count>512 { return Err(no("over 512 font tables")); }
        let mut tables = BTreeMap::new();
        let mut sum=0usize;
        for r in bytes(dir,12,16*count)?.chunks_exact(16) {
            let p = long(r,8)? as usize;
            let len = long(r,12)? as usize;
            bytes(&data,p,len)?;
            sum+=len;
            if sum>128<<20 { return Err(no("oversized font table set")); }
            if tables.insert(tag(r,0)?,(p,len)).is_some() { return Err(bad("duplicate font table")); }
        }
        if tables.contains_key(b"fvar") {
            let static_data=variation::instantiate(&data,&tables,axes)?;
            return Self::read(static_data,1);
        }
        if !axes.is_empty() { return Err(no("design axes require a variable font")); }
        let get = |k:&Tag| -> R<&[u8]> {
            let &(p,len) = tables.get(k).ok_or_else(|| bad("missing font metrics"))?;
            bytes(&data,p,len)
        };
        let em = word(get(b"head")?,18)? as f64;
        if !(16.0..=16384.).contains(&em) { return Err(bad("invalid units per em")); }
        let h = get(b"hhea")?;
        let mut ascent = word(h,4)? as i16 as f64;
        let mut descent = -(word(h,6)? as i16 as f64);
        let mut selection = 0;
        if let Ok(os) = get(b"OS/2") {
            selection = word(os,62)?;
            let a = u(os,74)?;
            let b = u(os,76)?;
            if a+b!=0 { ascent=a as f64; descent=b as f64; }
        }
        if ascent<=0. || descent<0. { return Err(bad("invalid font height")); }
        let bitmap = tables.contains_key(b"CBDT") && !tables.contains_key(b"glyf");
        let font = if bitmap { None } else { Some(Font::read(data.clone(),number)?) };
        let name = font.as_ref().and_then(|f| f.name.clone()).or_else(|| {
            let d = get(b"name").ok()?;
            for r in bytes(d,6,12*u(d,2).ok()?).ok()?.chunks_exact(12) {
                if word(r,0).ok()?==3 && word(r,6).ok()?==1 {
                    let s = bytes(d,u(d,4).ok()?+u(r,10).ok()?,u(r,8).ok()?).ok()?;
                    return char::decode_utf16(s.chunks_exact(2).map(|x| u16::from_be_bytes([x[0],x[1]]))).collect::<Result<String,_>>().ok();
                }
            }
            None
        }).unwrap_or_default();
        Ok(Self{data,tables,font,name,em,ascent,descent,bold:selection&32!=0,italic:selection&1!=0})
    }
    pub fn table(&self,t:Tag) -> Option<&[u8]> {
        self.tables.get(&t).map(|&(p,n)| &self.data[p..p+n])
    }
    pub fn glyph(&self,c:char) -> R<Option<u16>> {
        if let Some(f) = &self.font {
            return f.glyph(c)?.filter(|&g| g!=0).map(|g| u16::try_from(g).map_err(|_| bad("glyph id overflow"))).transpose();
        }
        let d = self.table(*b"cmap").ok_or_else(|| bad("missing bitmap font cmap"))?;
        for r in bytes(d,4,u(d,2)?*8)?.chunks_exact(8).take(64) {
            let t = tail(d,long(r,4)? as usize)?;
            if word(t,0)?!=12 { continue; }
            let n = long(t,12)? as usize;
            if n>1_114_112 { return Err(bad("too many cmap ranges")); }
            let code = c as u32;
            let mut lo=0;
            let mut hi=n;
            while lo<hi {
                let mid = (lo+hi)/2;
                let p = 16+mid*12;
                let start = long(t,p)?;
                if code<start { hi=mid; }
                else if code>long(t,p+4)? { lo=mid+1; }
                else {
                    let id = long(t,p+8)? as u64+(code-start) as u64;
                    return Ok(Some(u16::try_from(id).map_err(|_| bad("invalid cmap id"))?));
                }
            }
            return Ok(None);
        }
        Err(no("bitmap font lacks full Unicode mapping"))
    }
    pub fn outline(&self,g:u16) -> R<Vec<Contour>> {
        let f = self.font.as_ref().ok_or_else(|| no("bitmap glyph has no outline"))?;
        Ok(f.outline(g as usize)?.0)
    }
    fn advance(&self,g:u16,vertical:bool) -> R<f64> {
        let (hdr,metrics) = if vertical { (*b"vhea",*b"vmtx") } else { (*b"hhea",*b"hmtx") };
        if vertical && self.table(hdr).is_none() { return Ok(self.em); }
        let h = self.table(hdr).ok_or_else(|| bad("missing metrics header"))?;
        let m = self.table(metrics).ok_or_else(|| bad("missing advances"))?;
        let n = u(h,34)?;
        if n==0 { return Err(bad("empty advances")); }
        Ok(word(m,4*(g as usize).min(n-1))? as f64)
    }
    pub fn colors(&self,g:u16,foreground:[u8;4]) -> R<Vec<(u16,[u8;4])>> {
        let Some(colr) = self.table(*b"COLR") else { return Ok(vec![]); };
        let palette = self.table(*b"CPAL").ok_or_else(|| bad("missing palette"))?;
        let base = long(palette,8)? as usize;
        let first = u(palette,12)?;
        let entries = u(palette,2)?;
        let mut out = Vec::new();
        for (id,k) in layers(colr,g)? {
            let color = if k==65535 { foreground } else {
                if k as usize>=entries { return Err(bad("invalid palette index")); }
                let b = bytes(palette,base+4*(first+k as usize),4)?;
                [b[2],b[1],b[0],((b[3] as u16*foreground[3] as u16+127)/255) as u8]
            };
            if out.len()>=256 { return Err(no("too many color layers")); }
            out.push((id,color));
        }
        Ok(out)
    }
}

// Binary search the sorted Coverage and ClassDef ranges.
fn ranges(d:&[u8],g:u16,coverage:bool) -> R<Option<usize>> {
    let mut a = 0;
    let mut z = u(d,2)?;
    while a<z {
        let m = (a+z)/2;
        let p = 4+6*m;
        let start = word(d,p)?;
        if g<start { z=m; }
        else if g>word(d,p+2)? { a=m+1; }
        else { return Ok(Some(u(d,p+4)?+if coverage {(g-start) as usize} else {0})); }
    }
    Ok(None)
}
fn covered(d:&[u8],g:u16) -> R<Option<usize>> {
    match word(d,0)? {
        1 => {
            let (mut a,mut z)=(0,u(d,2)?);
            while a<z {
                let m = (a+z)/2;
                match word(d,4+2*m)?.cmp(&g) {
                    std::cmp::Ordering::Less => a=m+1,
                    std::cmp::Ordering::Greater => z=m,
                    _=>return Ok(Some(m)),
                }
            }
            Ok(None)
        }
        2=>ranges(d,g,true),
        _=>Err(bad("invalid coverage format")),
    }
}
fn class(d:&[u8],g:u16) -> R<usize> {
    match word(d,0)? {
        1 => {
            let start = word(d,2)?;
            if g>=start && g-start<word(d,4)? { u(d,6+2*(g-start) as usize) } else { Ok(0) }
        }
        2=>Ok(ranges(d,g,false)?.unwrap_or(0)),
        _=>Err(bad("invalid class definition")),
    }
}

struct Layout<'a> { lookups:&'a [u8],selected:BTreeMap<usize,Tag>,budget:usize }
impl<'a> Layout<'a> {
    fn load(d:&'a [u8],script:Tag,vertical:bool,pos:bool) -> R<Self> {
        let scripts = sub(d,4)?;
        let features = sub(d,6)?;
        let mut layout = Self{lookups:sub(d,8)?,selected:BTreeMap::new(),budget:2_000_000};
        let mut chosen = None;
        for i in 0..u(scripts,0)? {
            let t = tag(scripts,2+i*6)?;
            if t==script || t==*b"DFLT" { chosen=Some(sub(scripts,6+i*6)?); }
            if t==script { break; }
        }
        let Some(sc) = chosen else { return Ok(layout) };
        if word(sc,0)?==0 { return Ok(layout); }
        let lang = sub(sc,0)?;
        let count = u(lang,4)?;
        for j in 0..=count {
            let i = if j==0 {u(lang,2)?} else {u(lang,4+2*j)?};
            if j==0 && i==65535 { continue; }
            if i>=u(features,0)? { return Err(bad("invalid script feature index")); }
            let t = tag(features,2+i*6)?;
            let enable = if pos {
                (t==*b"kern" && !vertical) || (t==*b"vkrn" && vertical) || matches!(&t,b"mark"|b"mkmk")
            } else {
                matches!(&t,b"ccmp"|b"locl"|b"liga"|b"rlig"|b"clig"|b"calt"|b"isol"|b"init"|b"medi"|b"fina")
                    || (vertical && matches!(&t,b"vert"|b"vrt2"))
            };
            if j!=0 && !enable { continue; }
            let f = sub(features,6+i*6)?;
            let n = u(f,2)?;
            layout.spend(n+1)?;
            for k in 0..n { layout.selected.insert(u(f,4+2*k)?,t); }
        }
        Ok(layout)
    }
    fn spend(&mut self,n:usize) -> R<()> {
        self.budget=self.budget.checked_sub(n).ok_or_else(|| no("layout operation budget exceeded"))?;
        Ok(())
    }
    fn lookup(&self,k:usize) -> R<&'a [u8]> {
        if k>=u(self.lookups,0)? { return Err(bad("bad lookup index")); }
        sub(self.lookups,2+2*k)
    }
}

fn extension(kind:u16,d:&[u8],ext:u16) -> R<(u16,&[u8])> {
    if kind!=ext { return Ok((kind,d)); }
    if word(d,0)?!=1 || word(d,2)?==ext { return Err(bad("bad extension lookup")); }
    Ok((word(d,2)?,tail(d,long(d,4)? as usize)?))
}

impl Layout<'_> {
    // Context formats share a matching engine. Backtrack is in nearest-first order.
    fn context(&mut self,d:&[u8],chain:bool,g:&[Positioned],i:usize) -> R<Option<Vec<(usize,usize)>>> {
        let fmt = word(d,0)?;
        let set = if fmt==3 { None } else {
            let Some(c) = covered(sub(d,2)?,g[i].glyph)? else { return Ok(None) };
            let (j,p) = match fmt {
                1 => (c,4),
                2 => (class(sub(d,if chain {6} else {4})?,g[i].glyph)?,if chain {10} else {6}),
                _=>return Err(bad("bad context format")),
            };
            if j>=u(d,p)? { return Ok(None); }
            let at = u(d,p+2+j*2)?;
            if at==0 { return Ok(None); }
            Some(tail(d,at)?)
        };
        let n = match set { Some(t)=>u(t,0)?,None=>1 };
        'rule: for k in 0..n {
            self.spend(1)?;
            let r = match set {Some(t)=>sub(t,2+2*k)?,None=>d};
            let mut p = if fmt==3 {2} else {0};
            let mut count=0;
            let mut input=0;
            for part in 0..3 {
                if !chain && part!=1 { continue; }
                let len = u(r,p)?;
                p+=2;
                if part==1 {
                    if len==0 { return Err(bad("empty contextual input")); }
                    input=len;
                    if !chain { count=u(r,p)?; p+=2; }
                }
                if len>g.len() { continue 'rule; }
                let skip = usize::from(part==1 && fmt!=3);
                for j in skip..len {
                    self.spend(1)?;
                    let idx = match part {0=>i.checked_sub(j+1),1=>Some(i+j),_=>Some(i+input+j)};
                    let Some(glyph) = idx.and_then(|x| g.get(x)).map(|q| q.glyph) else { continue 'rule };
                    let ok = match fmt {
                        1=>glyph==word(r,p)?,
                        2=>class(sub(d,if chain {4+2*part} else {4})?,glyph)?==u(r,p)?,
                        _=>covered(sub(d,p)?,glyph)?.is_some(),
                    };
                    if !ok { continue 'rule; }
                    p+=2;
                }
            }
            if chain { count=u(r,p)?; p+=2; }
            if count>128 { return Err(no("too many nested lookups")); }
            let mut actions=Vec::new();
            for j in 0..count {
                let at = u(r,p+4*j)?;
                if at>=input { return Err(bad("context target outside sequence")); }
                actions.push((i+at,u(r,p+4*j+2)?));
            }
            return Ok(Some(actions));
        }
        Ok(None)
    }

    fn apply(&mut self,k:usize,g:&mut Vec<Positioned>,i:usize,depth:usize) -> R<bool> {
        if depth>8 { return Err(no("recursive OpenType lookups")); }
        self.spend(1)?;
        let lookup = self.lookup(k)?;
        let Some(first) = g.get(i).map(|x| x.glyph) else { return Ok(false) };
        for j in 0..u(lookup,4)? {
            self.spend(1)?;
            let (kind,d) = extension(word(lookup,0)?,sub(lookup,6+2*j)?,7)?;
            if matches!(kind,5|6) {
                if let Some(actions) = self.context(d,kind==6,g,i)? {
                    for (idx,action) in actions { self.apply(action,g,idx,depth+1)?; }
                    return Ok(true);
                }
                continue;
            }
            let Some(c) = covered(sub(d,2)?,first)? else { continue };
            match kind {
                1=>g[i].glyph=match word(d,0)? {
                    1=>first.wrapping_add(word(d,4)?),
                    2 if c<u(d,4)?=>word(d,6+2*c)?,
                    _=>return Err(bad("bad single substitution")),
                },
                2|3 => {
                    if c>=u(d,4)? { return Err(bad("substitution coverage overflow")); }
                    let seq = sub(d,6+c*2)?;
                    let n = if kind==3 {1} else {u(seq,0)?};
                    if n==0 || g.len()+n>8193 { return Err(no("invalid or oversized substitution")); }
                    let mut repl = Vec::new();
                    for l in 0..n { repl.push(Positioned{glyph:word(seq,2+2*l)?,..g[i].clone()}); }
                    g.splice(i..i+1,repl);
                }
                4=>{
                    if c>=u(d,4)? { return Err(bad("bad ligature index")); }
                    let set = sub(d,6+c*2)?;
                    'choice: for a in 0..u(set,0)? {
                        self.spend(1)?;
                        let rec = sub(set,2+2*a)?;
                        let n = u(rec,2)?;
                        if n<2 { return Err(bad("bad ligature length")); }
                        if i+n>g.len() { continue; }
                        for j in 1..n {
                            self.spend(1)?;
                            if g[i+j].glyph!=word(rec,2+2*j)? { continue 'choice; }
                        }
                        g[i].glyph=word(rec,0)?;
                        g.drain(i+1..i+n);
                        return Ok(true);
                    }
                    continue;
                }
                8=>{
                    let mut p=4;
                    let mut yes=true;
                    for back in [true,false] {
                        let n=u(d,p)?;
                        p+=2;
                        self.spend(n)?;
                        for a in 0..n {
                            let pos=if back {i.checked_sub(1+a)} else {Some(i+1+a)};
                            if let Some(x)=pos.and_then(|x| g.get(x)) {
                                yes &= covered(sub(d,p)?,x.glyph)?.is_some();
                            } else { yes=false; }
                            p+=2;
                        }
                    }
                    if !yes { continue; }
                    if c>=u(d,p)? { return Err(bad("bad reverse substitution")); }
                    g[i].glyph=word(d,p+2+c*2)?;
                }
                _=>return Err(no("unknown GSUB lookup")),
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn position(&mut self,g:&mut [Positioned],vertical:bool) -> R<()> {
        for k in self.selected.keys().copied().collect::<Vec<_>>() {
            let l = self.lookup(k)?;
            for i in 0..g.len() {
                for j in 0..u(l,4)? {
                    self.spend(1)?;
                    let (kind,d)=extension(word(l,0)?,sub(l,6+j*2)?,9)?;
                    if !matches!(kind,1|2|4|6) { continue; }
                    let Some(c) = covered(sub(d,2)?,g[i].glyph)? else { continue };
                    if kind==4 || kind==6 {
                        if i==0 { continue; }
                        let mut b=i-1;
                        if kind==4 {
                            while b>0 && g[b].advance==0. { self.spend(1)?; b-=1; }
                        }
                        let Some(base) = covered(sub(d,4)?,g[b].glyph)? else { continue };
                        let marks=sub(d,8)?;
                        let bases=sub(d,10)?;
                        let n=u(d,6)?;
                        let cl=u(marks,2+4*c)?;
                        if cl>=n || base>=u(bases,0)? || c>=u(marks,0)? { return Err(bad("bad mark index")); }
                        let p=2+2*(base*n+cl);
                        if word(bases,p)?==0 { continue; }
                        let a=sub(bases,p)?;
                        let m=sub(marks,4+4*c)?;
                        let dx=word(a,2)? as i16 as f64-word(m,2)? as i16 as f64;
                        let dy=word(a,4)? as i16 as f64-word(m,4)? as i16 as f64;
                        g[i].x=g[b].x+dx-g[b].advance;
                        g[i].y=g[b].y+dy;
                        break;
                    }
                    let fmt=word(d,0)?;
                    let f=word(d,4)?;
                    let a=2*f.count_ones() as usize;
                    if kind==1 {
                        let at=if fmt==1 {6} else {8+c*a};
                        adjust(&mut g[i],d,at,f,vertical)?;
                        break;
                    }
                    if i+1==g.len() { continue; }
                    let right=g[i+1].glyph;
                    let f2=word(d,6)?;
                    let stride=a+2*f2.count_ones() as usize;
                    let (r,at)=if fmt==1 {
                        if c>=u(d,8)? { return Err(bad("pair coverage overflow")); }
                        let set=sub(d,10+2*c)?;
                        let mut found=None;
                        for z in 0..u(set,0)? {
                            self.spend(1)?;
                            let p=2+z*(stride+2);
                            if word(set,p)?==right { found=Some(p+2); break; }
                        }
                        let Some(p)=found else { continue };
                        (set,p)
                    } else if fmt==2 {
                        let x=class(sub(d,8)?,g[i].glyph)?;
                        let y=class(sub(d,10)?,right)?;
                        if x>=u(d,12)? || y>=u(d,14)? { return Err(bad("invalid GPOS class")); }
                        let index=x*u(d,14)?+y;
                        if index>d.len() { return Err(bad("oversized pair matrix")); }
                        (d,16+index*stride)
                    } else { return Err(bad("invalid pair positioning format")); };
                    adjust(&mut g[i],r,at,f,vertical)?;
                    adjust(&mut g[i+1],r,at+a,f2,vertical)?;
                    break;
                }
            }
        }
        Ok(())
    }
}

fn adjust(g:&mut Positioned,d:&[u8],mut p:usize,fmt:u16,vertical:bool) -> R<()> {
    if fmt>255 { return Err(bad("invalid GPOS value format")); }
    for bit in 0..8 {
        if fmt&(1<<bit)==0 { continue; }
        let x=word(d,p)? as i16 as f64;
        p+=2;
        match bit {
            0=>g.x+=x,1=>g.y+=x,2 if !vertical=>g.advance+=x,3 if vertical=>g.advance-=x,_=>(),
        }
    }
    Ok(())
}

fn script(c:char) -> Tag {
    match c as u32 {
        0x590..=0x5ff=>*b"hebr",0x600..=0x8ff|0xfb50..=0xfdff|0xfe70..=0xfeff=>*b"arab",
        0x3000..=0x30ff=>*b"kana",0x3400..=0x9fff|0xff00..=0xffef=>*b"hani",
        0x400..=0x52f=>*b"cyrl",0x370..=0x3ff=>*b"grek",0x900..=0x97f=>*b"deva",
        _ if c.is_alphabetic()=>*b"latn",_=>*b"DFLT",
    }
}

impl Face {
    /// Logical clusters are byte offsets. Advances and offsets are in font units.
    pub fn shape(&self,text:&str,vertical:bool,kerning:bool) -> R<Vec<Positioned>> {
        if text.len()>8192 { return Err(no("shaping run too long")); }
        let mut out=Vec::new();
        let rtl=text.chars().find_map(|c| match prop(data::B,c) {
            "L"=>Some(false),"R"|"AL"=>Some(true),_=>None,
        }).unwrap_or(false);
        let mut runs:Vec<(Tag,usize,usize)>=Vec::new();
        let mut selected=*b"DFLT";
        let mut start=0;
        for (i,c) in text.char_indices() {
            let t=script(c);
            if t==*b"DFLT" { continue; }
            if selected!=*b"DFLT" && t!=selected { runs.push((selected,start,i)); start=i; }
            selected=t;
        }
        runs.push((selected,start,text.len()));
        if runs.len()>256 { return Err(no("too many script runs")); }
        let mut order=vec![0;text.len()];
        let mut labels=String::new();
        let mut indexes=Vec::new();
        for (i,c) in text.char_indices() {
            indexes.push(i);
            labels.push(match prop(data::B,c) {
                "R"|"AL"=>'א',"L"=>'a',"AN"|"EN"=>'0',_=>' ',
            });
        }
        let mut byte_to_index=vec![0;labels.len()];
        for (k,(i,_)) in labels.char_indices().enumerate() { byte_to_index[i]=indexes[k]; }
        for (rank,i) in visual_order(&labels,rtl)?.into_iter().enumerate() { order[byte_to_index[i]]=rank; }
        for (sc,start,end) in runs {
            let chars:Vec<_>=text[start..end].char_indices().collect();
            let mut g=Vec::new();
            let mut prev="";
            let mut next=vec!["";chars.len()];
            let mut right="";
            for (i,&(_,c)) in chars.iter().enumerate().rev() {
                next[i]=right;
                let t=prop(data::JOIN,c);
                if t!="T" { right=t; }
            }
            for (i,&(byte,c)) in chars.iter().enumerate() {
                if matches!(c,'\u{fe0e}'|'\u{fe0f}') { continue; }
                let t=prop(data::JOIN,c);
                let before=matches!(prev,"L"|"D"|"C") && matches!(t,"R"|"D"|"C");
                let after=matches!(t,"L"|"D"|"C") && matches!(next[i],"R"|"D"|"C");
                if t!="T" { prev=t; }
                let form=match (before,after) {
                    (true,true)=>*b"medi",(true,false)=>*b"fina",(false,true)=>*b"init",_=>*b"isol",
                };
                let glyph=self.glyph(c)?.ok_or_else(|| no(&format!("font lacks U+{:04X}",c as u32)))?;
                g.push(Positioned{glyph,cluster:start+byte,advance:0.,x:0.,y:0.,form});
            }
            if let Some(d)=self.table(*b"GSUB") {
                let mut sub=Layout::load(d,sc,vertical,false)?;
                for (k,t) in sub.selected.clone() {
                    let rev=word(sub.lookup(k)?,0)?==8;
                    let mut p=0;
                    while p<g.len() {
                        let i=if rev {g.len()-1-p} else {p};
                        let old=g.len();
                        if !matches!(&t,b"fina"|b"medi"|b"init"|b"isol") || g[i].form==t {
                            sub.apply(k,&mut g,i,0)?;
                        }
                        p+=1+g.len().saturating_sub(old);
                    }
                }
            }
            for v in &mut g { v.advance=self.advance(v.glyph,vertical)?; }
            if let Some(d)=self.table(*b"GPOS") {
                let mut pos=Layout::load(d,sc,vertical,true)?;
                if !kerning { pos.selected.retain(|_,t| !matches!(&*t,b"kern"|b"vkrn")); }
                pos.position(&mut g,vertical)?;
            }
            out.extend(g);
        }
        if !vertical { out.sort_by_key(|v| order[v.cluster]); }
        Ok(out)
    }
}

mod variation;
mod bitmap;
pub use bitmap::Bitmap;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_and_truncations() {
        // Format 3. Match glyphs 17 and 21 and dispatch lookup 3 at glyph 21.
        let words=[3u16,2,1,14,20,1,3,1,1,17,1,1,21];
        let b:Vec<u8>=words.into_iter().flat_map(u16::to_be_bytes).collect();
        let mut layout=Layout{lookups:&[],selected:BTreeMap::new(),budget:500};
        let g=[17,21].map(|glyph| Positioned{glyph,cluster:0,advance:0.,x:0.,y:0.,form:*b"isol"});
        assert_eq!(layout.context(&b,false,&g,0).unwrap(),Some(vec![(1,3)]));
        assert_eq!(layout.context(&b,false,&g,1).unwrap(),None);
        for n in 0..b.len() { assert!(layout.context(&b[..n],false,&g,0).is_err()); }
    }
}
