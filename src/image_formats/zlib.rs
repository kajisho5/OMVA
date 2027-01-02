// RFC 1950 and RFC 1951 §3.2. A raster layout supplies the exact inflation budget.
use super::*;

const LENGTH:[usize;29] = [3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258];
const DISTANCE:[usize;30] = [1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577];
fn extra(i:usize) -> usize { if i==28 { 0 } else { (i/4).saturating_sub(1) } }

fn adler(data:&[u8]) -> [u8;4] {
    let (mut a,mut b) = (1u32,0);
    for &v in data {
        a = (a+u32::from(v))%65521;
        b = (b+a)%65521;
    }
    ((b<<16)|a).to_be_bytes()
}

struct Bits<'a>(&'a [u8],usize);
impl Bits<'_> {
    fn get(&mut self,n:usize) -> R<usize> {
        let mut v = 0;
        for i in 0..n {
            let b = *self.0.get(self.1/8).ok_or_else(|| bad("short DEFLATE block"))?;
            v |= usize::from((b>>(self.1%8))&1)<<i;
            self.1 += 1;
        }
        Ok(v)
    }
}

struct Tree {
    first:[usize;16],
    symbols:[Vec<usize>;16],
}

impl Tree {
    fn new(lengths:&[usize]) -> R<Self> {
        let mut t = Self {first:[0;16],symbols:Default::default()};
        for (s,&len) in lengths.iter().enumerate() {
            if len!=0 { t.symbols[len].push(s); }
        }
        for i in 1..16 {
            t.first[i] = (t.first[i-1]+t.symbols[i-1].len())*2;
            if t.first[i]+t.symbols[i].len()>1<<i { return Err(bad("oversubscribed DEFLATE tree")); }
        }
        Ok(t)
    }

    fn symbol(&self,b:&mut Bits) -> R<usize> {
        let mut v = 0;
        for i in 1..16 {
            v = 2*v+b.get(1)?;
            if let Some(&s) = self.symbols[i].get(v.wrapping_sub(self.first[i])) { return Ok(s); }
        }
        Err(bad("unassigned DEFLATE code"))
    }
}

fn trees(b:&mut Bits,fixed:bool) -> R<(Tree,Tree)> {
    if fixed {
        let mut lengths = [8;288];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        return Ok((Tree::new(&lengths)?,Tree::new(&[5;32])?));
    }
    let (l,d,k) = (257+b.get(5)?,1+b.get(5)?,4+b.get(4)?);
    if l>286 { return Err(bad("invalid HLIT")); }
    let mut code = [0;19];
    for &i in &[16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15][..k] { code[i] = b.get(3)?; }
    let table = Tree::new(&code)?;
    let mut lengths = Vec::new();
    while lengths.len()<l+d {
        let (v,n) = match table.symbol(b)? {
            16=>(*lengths.last().ok_or_else(|| bad("missing previous code length"))?,3+b.get(2)?),
            17=>(0,3+b.get(3)?),
            18=>(0,11+b.get(7)?),
            v=>(v,1),
        };
        lengths.resize(lengths.len()+n,v);
    }
    if lengths.len()!=l+d || lengths[256]==0 { return Err(bad("invalid dynamic code lengths")); }
    Ok((Tree::new(&lengths[..l])?,Tree::new(&lengths[l..])?))
}

pub(super) fn inflate(data:&[u8],expected:usize) -> R<Vec<u8>> {
    let (out,n) = inflate_prefix(data,expected)?;
    if expected!=out.len() || n!=data.len() { return Err(bad("zlib size mismatch")); }
    Ok(out)
}

pub(super) fn inflate_prefix(data:&[u8],expected:usize) -> R<(Vec<u8>,usize)> {
    if data.len()<6 || data[0]&15!=8 || data[0]>120 || data[1]&32!=0
        || !u16::from_be_bytes([data[0],data[1]]).is_multiple_of(31) {
        return Err(bad("invalid zlib header or preset dictionary"));
    }
    if expected>1<<28 { return Err(limit("inflated raster exceeds 256 MiB")); }
    let mut b = Bits(&data[2..data.len()-4],0);
    let mut out = Vec::new();
    loop {
        let end = b.get(1)?;
        let mode = b.get(2)?;
        if mode==3 { return Err(bad("reserved DEFLATE block type")); }
        if mode==0 {
            b.1 = b.1.next_multiple_of(8);
            let n = b.get(16)?;
            if n^b.get(16)?!=65535 || n>expected-out.len() { return Err(bad("invalid stored DEFLATE length")); }
            let start = b.1/8;
            out.extend(b.0.get(start..start+n).ok_or_else(|| bad("short stored block"))?);
            b.1 += n*8;
        } else {
            let (lit,dist) = trees(&mut b,mode==1)?;
            loop {
                match lit.symbol(&mut b)? {
                    256=>break,
                    v@0..=255 if out.len()<expected=>out.push(v as u8),
                    v@257..=285=>{
                        let n = LENGTH[v-257]+b.get(extra(v-257))?;
                        let i = dist.symbol(&mut b)?;
                        let d = DISTANCE.get(i).ok_or_else(|| bad("reserved distance code"))?+b.get((i/2).saturating_sub(1))?;
                        if n>expected-out.len() || d>out.len() || d>1<<(8+(data[0]>>4)) {
                            return Err(bad("DEFLATE copy outside window"));
                        }
                        for _ in 0..n { out.push(out[out.len()-d]); }
                    }
                    _=>return Err(bad("invalid DEFLATE symbol or excess data")),
                }
            }
        }
        if end==1 { break; }
    }
    let end = 2+b.1.div_ceil(8);
    if adler(&out)!=data[end..end+4] { return Err(bad("zlib checksum mismatch")); }
    Ok((out,end+4))
}

struct Encoder(Vec<u8>,usize);
impl Encoder {
    fn put(&mut self,value:usize,n:usize) {
        for i in 0..n {
            if self.1.is_multiple_of(8) { self.0.push(0); }
            self.0[self.1/8] |= (((value>>i)&1) as u8)<<(self.1%8);
            self.1 += 1;
        }
    }
    fn code(&mut self,v:usize,n:usize) { self.put(v.reverse_bits()>>(usize::BITS as usize-n),n); }
    fn literal(&mut self,v:usize) {
        match v {
            0..=143=>self.code(48+v,8),
            144..=255=>self.code(400+v-144,9),
            256..=279=>self.code(v-256,7),
            _=>self.code(192+v-280,8),
        }
    }
}

pub(super) fn deflate(data:&[u8]) -> R<Vec<u8>> {
    if data.len()>1<<28 { return Err(limit("DEFLATE input exceeds 256 MiB")); }
    let mut e = Encoder(vec![120,1],16);
    e.put(3,3);
    let mut window = vec![usize::MAX;65536];
    let mut p = 0;
    while p<data.len() {
        if p+3<=data.len() {
            let key = data[p..p+3].iter().fold(0usize,|v,&x| v*257+x as usize)&65535;
            let q = std::mem::replace(&mut window[key],p);
            if q<p && p-q<=32768 {
                let mut n = 0;
                while n<258 && p+n<data.len() && data[p+n]==data[q+n] { n += 1; }
                if n>=3 {
                    let l = LENGTH.partition_point(|&v| v<=n)-1;
                    e.literal(257+l);
                    e.put(n-LENGTH[l],extra(l));
                    let d = DISTANCE.partition_point(|&v| v<=p-q)-1;
                    e.code(d,5);
                    e.put(p-q-DISTANCE[d],(d/2).saturating_sub(1));
                    p += n;
                    continue;
                }
            }
        }
        e.literal(data[p].into());
        p += 1;
    }
    e.literal(256);
    e.0.extend(adler(data));
    Ok(e.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_back_reference() {
        let plain = b"abcabcabcabcabc".repeat(8000);
        let mut packed = deflate(&plain).unwrap();
        assert!(packed.len()<2000);
        assert_eq!(inflate(&packed,plain.len()).unwrap(),plain);
        assert!(inflate(&packed,plain.len()-1).is_err());
        packed[4] ^= 1;
        assert!(inflate(&packed,plain.len()).is_err());
    }
}
