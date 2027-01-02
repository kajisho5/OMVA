//! Bounded expansion of compressed metadata. RFC 7932 sections 3–9.
use super::{R,bad,no,tables::*};

struct Bits<'a> { bytes:&'a [u8],at:usize,work:usize }
impl<'a> Bits<'a> {
    fn charge(&mut self,n:usize) -> R<()> {
        self.work = self.work.checked_sub(n).ok_or_else(|| no("metadata expansion work limit"))?;
        Ok(())
    }
    fn get(&mut self,n:usize) -> R<usize> {
        let mut value = 0;
        let mut shift = 0;
        while shift<n {
            let b = self.bytes.get(self.at/8).ok_or_else(|| bad("truncated compressed metadata"))?;
            let k = (n-shift).min(8-self.at%8);
            value|=(usize::from(b>>(self.at%8))&((1<<k)-1))<<shift;
            self.at+=k;
            shift+=k;
        }
        Ok(value)
    }
    fn align(&mut self) -> R<()> {
        if self.get((8-self.at%8)%8)?!=0 { return Err(bad("nonzero Brotli alignment bits")); }
        Ok(())
    }
    fn bytes(&mut self,n:usize) -> R<&'a [u8]> {
        let i = self.at.div_ceil(8);
        let b = self.bytes.get(i..i+n).ok_or_else(|| bad("short uncompressed block"))?;
        self.at = (i+n)*8;
        Ok(b)
    }
    fn count(&mut self) -> R<usize> {
        if self.get(1)?==0 { return Ok(1); }
        let bits = self.get(3)?;
        Ok(1+(1<<bits)+self.get(bits)?)
    }
}

struct Code {
    counts:[usize;16],symbols:Vec<usize>,
}
impl Code {
    fn single(x:usize) -> Self { Self { counts:[0;16],symbols:vec![x] } }
    fn build(lengths:&[usize],implicit:bool) -> R<Self> {
        let mut counts = [0;16];
        let mut bins:[Vec<usize>;16] = std::array::from_fn(|_| Vec::new());
        let mut total = 0;
        for (i,&len) in lengths.iter().enumerate() {
            if len!=0 {
                bins[len].push(i);
                total+=32768>>len;
                counts[len]+=1;
            }
        }
        let symbols:Vec<_> = bins.into_iter().flatten().collect();
        if symbols.len()==1 && implicit { return Ok(Self::single(symbols[0])); }
        if total!=32768 && !(symbols.len()==1 && counts[1]==1) { return Err(bad("invalid prefix code space")); }
        Ok(Self { counts,symbols })
    }
    fn read(&self,b:&mut Bits<'_>) -> R<usize> {
        b.charge(1)?;
        if self.symbols.len()==1 && self.counts[1]==0 { return Ok(self.symbols[0]); }
        let mut code = 0;
        let mut start = 0;
        for &count in &self.counts[1..] {
            code = code*2+b.get(1)?;
            if code<count { return Ok(self.symbols[start+code]); }
            start+=count;
            code-=count;
        }
        Err(bad("unused prefix code"))
    }
    fn brotli(b:&mut Bits<'_>,size:usize) -> R<Self> {
        let skip = b.get(2)?;
        if skip==1 {
            let count = b.get(2)?+1;
            let bits = (usize::BITS-(size-1).leading_zeros()) as usize;
            let mut items = Vec::new();
            for _ in 0..count {
                let v = b.get(bits)?;
                if v>=size || items.contains(&v) { return Err(bad("invalid Brotli symbol")); }
                items.push(v);
            }
            if count==1 { return Ok(Self::single(items[0])); }
            let lens = match count {
                2 => [1,1,0,0],
                3 => [1,2,2,0],
                _ if b.get(1)?==0 => [2;4],
                _ => [1,2,3,3],
            };
            let mut lengths = vec![0;size];
            for (i,len) in items.into_iter().zip(lens) { lengths[i] = len; }
            return Self::build(&lengths,false);
        }
        let mut lens = [0;18];
        let mut sum = 0;
        for &i in &[1,2,3,4,0,5,17,6,16,7,8,9,10,11,12,13,14,15][skip..] {
            let len = match b.get(2)? {
                0 => 0,1 => 4,2 => 3,
                _ if b.get(1)?==0 => 2,
                _ if b.get(1)?==0 => 1,
                _ => 5,
            };
            lens[i] = len;
            if len!=0 { sum+=32>>len; }
            if sum>=32 { break; }
        }
        let tree = Self::build(&lens,true)?;
        let mut lengths = Vec::new();
        let (mut last,mut previous,mut run) = (8,0,0usize);
        sum = 0;
        while sum<32768 && lengths.len()<size {
            let code = tree.read(b)?;
            let (len,count) = if code<16 {
                if code>0 { last = code; }
                (code,1)
            } else {
                let bits = code-14;
                let prior = if previous==code { run } else { 0 };
                run = (prior.saturating_sub(2)<<bits)+3+b.get(bits)?;
                (if code==16 { last } else { 0 },run-prior)
            };
            if count>size-lengths.len() { return Err(bad("Brotli code run exceeds alphabet")); }
            lengths.resize(lengths.len()+count,len);
            if len!=0 { sum+=count*(32768>>len); }
            previous = code;
        }
        if sum!=32768 { return Err(bad("incomplete Brotli code")); }
        Self::build(&lengths,false)
    }
}

fn extra(b:&mut Bits<'_>,base:usize,index:usize,widths:&[usize]) -> R<usize> {
    let offset:usize = widths[..index].iter().map(|&n| 1usize<<n).sum();
    Ok(base+offset+b.get(widths[index])?)
}

struct Blocks { count:usize,kind:Code,len:Code,current:usize,previous:usize,left:usize }
impl Blocks {
    fn length(tree:&Code,b:&mut Bits<'_>) -> R<usize> {
        let symbol = tree.read(b)?;
        extra(b,1,symbol,&[2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,6,6,7,8,9,10,11,12,13,24])
    }
    fn new(b:&mut Bits<'_>) -> R<Self> {
        let count = b.count()?;
        let (kind,len,left) = if count==1 { (Code::single(0),Code::single(0),usize::MAX) } else {
            let types = Code::brotli(b,count+2)?;
            let lengths = Code::brotli(b,26)?;
            let first = Self::length(&lengths,b)?;
            (types,lengths,first)
        };
        Ok(Self { count,kind,len,current:0,previous:1,left })
    }
    fn next(&mut self,b:&mut Bits<'_>) -> R<usize> {
        if self.left==0 {
            let next = match self.kind.read(b)? {
                0 => self.previous,
                1 => (self.current+1)%self.count,
                n => n-2,
            };
            self.previous = self.current;
            self.current = next;
            self.left = Self::length(&self.len,b)?;
        }
        self.left-=1;
        Ok(self.current)
    }
}

fn contexts(b:&mut Bits<'_>,n:usize) -> R<(usize,Vec<usize>)> {
    let count = b.count()?;
    if count==1 { return Ok((1,vec![0;n])); }
    let max = if b.get(1)?==1 { 1+b.get(4)? } else { 0 };
    let code = Code::brotli(b,count+max)?;
    let mut map = Vec::new();
    while map.len()<n {
        let v = code.read(b)?;
        if v==0 || v>max { map.push(v.saturating_sub(max)); }
        else {
            let run = (1<<v)+b.get(v)?;
            if run>n-map.len() { return Err(bad("Brotli context map overflow")); }
            map.resize(map.len()+run,0);
        }
    }
    if b.get(1)?!=0 {
        let mut order:Vec<usize> = (0..count).collect();
        for v in &mut map {
            order[..=*v].rotate_right(1);
            *v = order[0];
        }
    }
    let mut seen = vec![false;count];
    for &v in &map { seen[v] = true; }
    if seen.contains(&false) { return Err(bad("unused Brotli context")); }
    Ok((count,map))
}

fn dictionary(out:&mut Vec<u8>,id:usize,n:usize) -> R<()> {
    // Appendix A as published, retaining its hexadecimal lines. Decode
    // once, allowing either line ending in a checkout.
    static DATA:std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let data = DATA.get_or_init(|| {
        let mut bytes = Vec::new();
        for line in include_str!("rfc7932.dict").lines() {
            for pair in line.as_bytes().chunks_exact(2) {
                let digit = |x:u8| if x<=b'9' { x-b'0' } else { x-b'a'+10 };
                bytes.push((digit(pair[0])<<4)|digit(pair[1]));
            }
        }
        bytes
    });
    const DEPTH:[usize;25] = [0,0,0,0,10,10,11,11,10,10,10,10,10,9,9,8,7,7,8,7,7,6,6,5,5];
    if !(4..=24).contains(&n) { return Err(bad("invalid Brotli dictionary length")); }
    let bits = DEPTH[n];
    let start = (4..n).map(|i| i<<DEPTH[i]).sum::<usize>()+(id&((1<<bits)-1))*n;
    let &(prefix,op,suffix) = FORMS.get(id>>bits).ok_or_else(|| bad("invalid Brotli word transform"))?;
    let mut word = data[start..start+n].to_vec();
    match op {
        1|2 => {
            let mut rest = word.as_mut_slice();
            while let Some(&ch) = rest.first() {
                let width = 1+usize::from(ch>=192)+usize::from(ch>=224);
                if width>rest.len() { break; }
                if width>1 || ch.is_ascii_lowercase() { rest[width-1]^=if width==3 { 5 } else { 32 }; }
                if op==1 { break; }
                rest = &mut rest[width..];
            }
        },
        3..=11 => word = word[usize::from(op-2).min(n)..].to_vec(),
        12..=20 => word.truncate(n.saturating_sub(usize::from(op-11))),
        _ => (),
    }
    out.extend(prefix);
    out.extend(word);
    out.extend(suffix);
    Ok(())
}

fn block(b:&mut Bits<'_>,out:&mut Vec<u8>,end:usize,window:usize,recent:&mut [usize;4]) -> R<()> {
    let mut literals = Blocks::new(b)?;
    let mut commands = Blocks::new(b)?;
    let mut distances = Blocks::new(b)?;
    let post = b.get(2)?;
    let direct = b.get(4)?<<post;
    let modes = (0..literals.count).map(|_| b.get(2)).collect::<R<Vec<_>>>()?;
    let (nl,lc) = contexts(b,literals.count*64)?;
    let (nd,dc) = contexts(b,distances.count*4)?;
    let mut trees = |n:usize,k| -> R<Vec<Code>> {
        b.charge(n*32)?;
        (0..n).map(|_| Code::brotli(b,k)).collect()
    };
    let lt = trees(nl,256)?;
    let ct = trees(commands.count,704)?;
    let dt = trees(nd,16+direct+(48<<post))?;
    let mut empty = 0;
    while out.len()<end {
        let start = out.len();
        let cmd = ct[commands.next(b)?].read(b)?;
        let group = cmd/64;
        let insert = [0,0,0,0,8,8,0,16,8,16,16][group]+((cmd>>3)&7);
        let copy = [0,8,0,8,0,8,16,0,16,8,16][group]+(cmd&7);
        let n = extra(b,0,insert,&[0,0,0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,7,8,9,10,12,14,24])?;
        let m = extra(b,2,copy,&[0,0,0,0,0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,7,8,9,10,24])?;
        if n>end-start { return Err(bad("Brotli insertion exceeds block")); }
        for _ in 0..n {
            let slot = literals.next(b)?;
            let a = out.last().copied().unwrap_or(0) as usize;
            let c = if out.len()>1 { out[out.len()-2] as usize } else { 0 };
            let context = match modes[slot] {
                0 => a&63,
                1 => a>>2,
                2 => usize::from(LUT0[a]|LUT1[c]),
                _ => usize::from((LUT2[a]<<3)|LUT2[c]),
            };
            out.push(lt[lc[slot*64+context]].read(b)? as u8);
        }
        if out.len()==end { break; }
        let code = if cmd<128 { 0 } else {
            let slot = distances.next(b)?;
            dt[dc[slot*4+(m-2).min(3)]].read(b)?
        };
        let distance = match code {
            0..=3 => recent[code],
            4..=15 => {
                let diff = [-1,1,-2,2,-3,3][(code-4)%6];
                recent[(code-4)/6].checked_add_signed(diff).filter(|&v| v!=0)
                    .ok_or_else(|| bad("nonpositive Brotli distance"))?
            },
            _ if code<16+direct => code-15,
            _ => {
                let v = code-16-direct;
                let h = v>>post;
                let bits = 1+(h>>1);
                let offset = ((2+(h&1))<<bits)-4;
                ((offset+b.get(bits)?)<<post)+(v&((1<<post)-1))+direct+1
            },
        };
        let limit = window.min(out.len());
        if distance>limit {
            dictionary(out,distance-limit-1,m)?;
            if out.len()>end { return Err(bad("Brotli word exceeds block")); }
        } else {
            if m>end-out.len() { return Err(bad("Brotli copy exceeds block")); }
            if code!=0 { recent.rotate_right(1); recent[0] = distance; }
            for _ in 0..m { out.push(out[out.len()-distance]); }
        }
        if out.len()==start {
            empty+=1;
            if empty>4096 { return Err(no("too many empty dictionary words")); }
        } else { empty = 0; }
    }
    Ok(())
}

pub(super) fn brotli(data:&[u8],limit:usize) -> R<Vec<u8>> {
    let mut b = Bits { bytes:data,at:0,work:1<<26 };
    let bits = if b.get(1)?==0 { 16 } else {
        match b.get(3)? {
            0 => match b.get(3)? {
                0 => 17,1 => return Err(bad("reserved Brotli window size")),
                k => k+8,
            },
            k => k+17,
        }
    };
    let mut out = Vec::new();
    let mut recent = [4,11,15,16];
    loop {
        b.charge(256)?;
        let last = b.get(1)?==1;
        if last && b.get(1)?==1 { break; }
        let n = b.get(2)?;
        if n==3 {
            if b.get(1)?!=0 { return Err(bad("reserved Brotli metadata bit")); }
            let k = b.get(2)?;
            let size = b.get(8*k)?;
            if k>1 && size>>(8*(k-1))==0 { return Err(bad("nonminimal Brotli metadata length")); }
            b.align()?;
            if k!=0 { b.bytes(size+1)?; }
        } else {
            let len = b.get(16+4*n)?;
            if n>0 && len>>(12+4*n)==0 { return Err(bad("nonminimal Brotli output length")); }
            let end = out.len()+len+1;
            if end>limit { return Err(no("expanded manifest exceeds limit")); }
            if !last && b.get(1)?==1 {
                b.align()?;
                out.extend(b.bytes(len+1)?);
            } else {
                block(&mut b,&mut out,end,(1<<bits)-16,&mut recent)?;
            }
        }
        if last { break; }
    }
    b.align()?;
    if b.at/8!=data.len() { return Err(bad("trailing bytes in Brotli stream")); }
    Ok(out)
}

// RFC 1950 and RFC 1951. ID3v2 and PNG wrap DEFLATE in zlib.
fn adler(p:&[u8]) -> u32 {
    let (mut a,mut b) = (1,0);
    for &x in p { a = (a+u32::from(x))%65521; b = (a+b)%65521; }
    (b<<16)|a
}
pub(super) fn zlib_store(p:&[u8]) -> Vec<u8> {
    let mut out = vec![0x78,1];
    if p.is_empty() { out.extend([1,0,0,255,255]); }
    for (i,b) in p.chunks(65535).enumerate() {
        let n = b.len() as u16;
        out.push(u8::from((i+1)*65535>=p.len()));
        out.extend(n.to_le_bytes());
        out.extend((!n).to_le_bytes());
        out.extend(b);
    }
    out.extend(adler(p).to_be_bytes());
    out
}

fn deflate_codes(b:&mut Bits<'_>,fixed:bool) -> R<(Code,Option<Code>)> {
    if fixed {
        let mut lens = [8;288];
        lens[144..256].fill(9);
        lens[256..280].fill(7);
        return Ok((Code::build(&lens,false)?,Some(Code::build(&[5;32],false)?)));
    }
    let n = b.get(5)?+257;
    let d = b.get(5)?+1;
    let k = b.get(4)?+4;
    if n>286 { return Err(bad("invalid DEFLATE literal alphabet size")); }
    let mut code = [0;19];
    for &i in &[16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15][..k] { code[i] = b.get(3)?; }
    let tree = Code::build(&code,false)?;
    let mut lens = Vec::new();
    while lens.len()<n+d {
        let (len,run) = match tree.read(b)? {
            16 => (*lens.last().ok_or_else(|| bad("missing DEFLATE previous length"))?,3+b.get(2)?),
            17 => (0,3+b.get(3)?),
            18 => (0,11+b.get(7)?),
            v => (v,1),
        };
        if run>n+d-lens.len() { return Err(bad("DEFLATE repeat exceeds alphabet")); }
        lens.resize(lens.len()+run,len);
    }
    if lens[256]==0 { return Err(bad("missing DEFLATE end code")); }
    let distance = if lens[n..]==[0] { None } else { Some(Code::build(&lens[n..],false)?) };
    Ok((Code::build(&lens[..n],false)?,distance))
}

pub(super) fn inflate(data:&[u8],limit:usize) -> R<Vec<u8>> {
    if data.len()<6 || data[0]&15!=8 || data[0]>>4>7 || data[1]&32!=0 ||
        u16::from_be_bytes([data[0],data[1]])%31!=0 { return Err(bad("invalid zlib header")); }
    let window = 1usize<<(8+(data[0]>>4));
    let mut b = Bits { bytes:&data[2..data.len()-4],at:0,work:1<<26 };
    let mut out = Vec::new();
    loop {
        b.charge(256)?;
        let last = b.get(1)?;
        let kind = b.get(2)?;
        match kind {
            0 => {
                let h = b.bytes(4)?;
                let n = u16::from_le_bytes([h[0],h[1]]);
                if n!=!u16::from_le_bytes([h[2],h[3]]) || usize::from(n)>limit-out.len() {
                    return Err(bad("invalid DEFLATE stored length"));
                }
                out.extend(b.bytes(usize::from(n))?);
            },
            1|2 => {
                let (tree,dist) = deflate_codes(&mut b,kind==1)?;
                loop {
                    match tree.read(&mut b)? {
                        256 => break,
                        v @ 0..=255 if out.len()<limit => out.push(v as u8),
                        v @ 257..=285 => {
                            let len = if v==285 { 258 } else {
                                extra(&mut b,3,v-257,&[0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5])?
                            };
                            let code = dist.as_ref().ok_or_else(|| bad("missing DEFLATE distance"))?.read(&mut b)?;
                            if code>=30 { return Err(bad("invalid DEFLATE distance code")); }
                            let d = extra(&mut b,1,code,&[0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13])?;
                            if d>window || d>out.len() || len>limit-out.len() { return Err(bad("DEFLATE copy exceeds limits")); }
                            for _ in 0..len { out.push(out[out.len()-d]); }
                        },
                        _ => return Err(bad("invalid or oversized DEFLATE output")),
                    }
                }
            },
            _ => return Err(bad("reserved DEFLATE block")),
        }
        if last!=0 { break; }
    }
    if b.at.div_ceil(8)!=b.bytes.len() || adler(&out) as usize!=super::word(&data[data.len()-4..]) {
        return Err(bad("zlib trailer mismatch"));
    }
    Ok(out)
}
