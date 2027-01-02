//! PIZ. https://doi.org/10.3390/electronics15143019 §2, Tables 3–8
//! (bitmap ranks, integer Haar lifting, Huffman codes and repetitions).
//! The public EXR layout omits byte packing. We measured field boundaries
//! using OpenEXR 3.5.5 test images: repeated HALF words, two-row pairs
//! spanning gaps of 1..261 coefficients, and ramps crossing rank 16384.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

fn pair(a:u16,b:u16,wide:bool,inverse:bool) -> (u16,u16) {
    // For 0..16383 ranks both differences in a 2D stage fit signed
    // 16 bits. Larger alphabets use a biased difference modulo 65536.
    let bias = if wide {32768} else {0};
    let split = |d:u16| if wide {d>>1} else {((d as i16)>>1) as u16};
    if inverse {
        let y = a.wrapping_sub(split(b));
        (y.wrapping_add(b).wrapping_sub(bias),y)
    } else {
        let d = a.wrapping_sub(b).wrapping_add(bias);
        (b.wrapping_add(split(d)),d)
    }
}

fn transform(buf:&mut [u16],c:&Chunk,channels:&[Channel],wide:bool,inverse:bool) {
    let levels = c.w.min(c.h).ilog2();
    let mut base = 0;
    for ch in channels {
        let words = ch.size()/2;
        let stride = c.w*words;
        for k in 0..levels {
            let step = 1<<if inverse {levels-1-k} else {k};
            let w = c.w/step;
            let h = c.h/step;
            for vertical in [inverse,!inverse] {
                let (across,along,dx,dy) = if vertical {(h,w,step*stride,step*words)} else {(w,h,step*words,step*stride)};
                for j in 0..along {
                    for i in 0..across/2 {
                        let start = base+j*dy+2*i*dx;
                        for p in start..start+words {
                            (buf[p],buf[p+dx]) = pair(buf[p],buf[p+dx],wide,inverse);
                        }
                    }
                }
            }
        }
        base += stride*c.h;
    }
}

// Channel planes in the wavelet domain, scan lines in the file domain.
// FLOAT and UINT have two independent coefficient fields per pixel.
fn order(c:&Chunk,channels:&[Channel],mut visit:impl FnMut(usize)) {
    for y in 0..c.h {
        let mut base = 0;
        for ch in channels {
            let stride = c.w*(ch.size()/2);
            let first = base+y*stride;
            for i in first..first+stride { visit(i); }
            base += stride*c.h;
        }
    }
}

struct Input<'a> { bytes:&'a [u8],pos:usize,end:usize }
impl Input<'_> {
    fn read(&mut self,n:usize) -> R<usize> {
        if n>self.end-self.pos { return Err(bad("short EXR Huffman code")); }
        let mut word = 0;
        for _ in 0..n {
            word = word*2+usize::from((self.bytes[self.pos/8]>>(7-self.pos%8))&1);
            self.pos+=1;
        }
        Ok(word)
    }
}

#[derive(Default)]
struct Output { bytes:Vec<u8>,bits:usize }
impl Output {
    fn emit(&mut self,v:u64,n:usize) {
        for i in (0..n).rev() {
            let b = self.bits%8;
            if b==0 { self.bytes.push(0); }
            self.bytes[self.bits/8] |= ((v>>i) as u8&1)<<(7-b);
            self.bits+=1;
        }
    }
}

// Table 8 assigns the leftmost codes to the *longest* lengths. At
// equal length the lowest symbol gets the lowest available code.
struct Codes {
    first:[u64;59],
    count:[usize;59],
    offset:[usize;59],
    symbols:Vec<usize>,
    longest:usize,
}

impl Codes {
    fn new(min:usize,lengths:&[u8]) -> R<Self> {
        let mut count = [0usize;59];
        for &len in lengths { count[usize::from(len)]+=1; }
        let mut first = [0;59];
        let mut offset = [0;59];
        let mut next = 0u64;
        let mut size = 0;
        let longest = usize::from(*lengths.iter().max().ok_or_else(|| bad("empty EXR code table"))?);
        for n in (1..=longest).rev() {
            first[n] = next;
            offset[n] = size;
            next += count[n] as u64;
            if next%2!=0 { return Err(bad("incomplete EXR Huffman tree")); }
            next/=2;
            size += count[n];
        }
        if next!=1 { return Err(bad("invalid EXR Huffman tree")); }
        let mut at = offset;
        let mut symbols = vec![0;size];
        for (i,&len) in lengths.iter().enumerate() {
            if len==0 { continue; }
            let k = usize::from(len);
            symbols[at[k]] = min+i;
            at[k]+=1;
        }
        Ok(Self {first,count,offset,symbols,longest})
    }

    fn symbol(&self,src:&mut Input<'_>) -> R<usize> {
        let mut v = 0;
        for k in 1..=self.longest {
            v = 2*v+src.read(1)? as u64;
            let d = v.wrapping_sub(self.first[k]);
            if d<self.count[k] as u64 { return Ok(self.symbols[self.offset[k]+d as usize]); }
        }
        Err(bad("invalid EXR Huffman code"))
    }
}

fn huffman(data:&[u8],n:usize) -> R<Vec<u16>> {
    let mut r = Reader(data);
    let min = size(&mut r)?;
    let flag = size(&mut r)?;
    let len = size(&mut r)?;
    let bits = u32::from_le_bytes(r.word()?) as usize;
    if number(&mut r)?!=0 || min>=flag || flag>65536 || len>65536 { return Err(bad("invalid EXR Huffman bounds")); }
    let mut table = Input { bytes:r.take(len)?,pos:0,end:8*len };
    let mut lengths = Vec::new();
    let required = flag+1-min;
    while lengths.len()<required {
        let v = table.read(6)?;
        if v<59 { lengths.push(v as u8); }
        else {
            let zeros = if v==63 {6+table.read(8)?} else {v-57};
            if zeros>required-lengths.len() { return Err(bad("EXR code-length run too long")); }
            lengths.resize(lengths.len()+zeros,0);
        }
    }
    if table.pos.div_ceil(8)!=len || lengths[0]==0 || lengths[required-1]==0 || bits.div_ceil(8)!=r.0.len() {
        return Err(bad("EXR Huffman size mismatch"));
    }
    let codes = Codes::new(min,&lengths)?;
    let mut src = Input {bytes:r.0,pos:0,end:bits};
    let mut words = vec![];
    while src.pos<bits {
        if words.len()==n { return Err(bad("excess EXR coefficients")); }
        let symbol = codes.symbol(&mut src)?;
        if symbol==flag {
            let last = *words.last().ok_or_else(|| bad("EXR repetition without predecessor"))?;
            let extra = src.read(8)?;
            if extra==0 || extra>n-words.len() { return Err(bad("invalid EXR coefficient run")); }
            words.resize(words.len()+extra,last);
        } else { words.push(symbol as u16); }
    }
    if words.len()!=n { return Err(bad("missing EXR coefficients")); }
    Ok(words)
}

fn dictionary(start:usize,bitmap:&[u8]) -> Vec<u16> {
    let mut values = vec![0];
    for (i,&b) in bitmap.iter().enumerate() {
        let mut flags = b;
        while flags!=0 {
            values.push((((start+i)*8) as u16)+flags.trailing_zeros() as u16);
            flags&=flags-1;
        }
    }
    values
}

pub(super) fn decode(l:&Layout,c:&Chunk,data:&[u8]) -> R<Vec<u8>> {
    let mut r = Reader(data);
    let start = usize::from(u16::from_le_bytes(r.word()?));
    let end = usize::from(u16::from_le_bytes(r.word()?));
    if start>=8192 || end>=8192 || start>end && (start,end)!=(8191,0) { return Err(bad("invalid EXR PIZ bitmap bounds")); }
    let map = r.take((end+1).saturating_sub(start))?;
    if start==0 && map[0]&1!=0 { return Err(bad("EXR PIZ zero must be implicit")); }
    let values = dictionary(start,map);
    let len = size(&mut r)?;
    if len!=r.0.len() { return Err(bad("invalid EXR PIZ stream length")); }
    let mut words = huffman(r.0,l.bytes(c)/2)?;
    transform(&mut words,c,&l.channels,values.len()>16384,true);
    for word in &mut words {
        *word = *values.get(usize::from(*word)).ok_or_else(|| bad("EXR wavelet coefficient outside bitmap"))?;
    }
    let mut out = Vec::with_capacity(l.bytes(c));
    order(c,&l.channels,|i| out.extend(words[i].to_le_bytes()));
    Ok(out)
}

fn tree(words:&[u16],min:usize,flag:usize) -> Vec<u8> {
    let size = flag+1-min;
    let mut counts = vec![0usize;size];
    for &word in words { counts[usize::from(word)-min]+=1; }
    counts[flag-min] = 1;
    let mut queue = BinaryHeap::new();
    for (i,&n) in counts.iter().enumerate() {
        if n!=0 { queue.push(Reverse((n,i))); }
    }
    let mut branches = vec![];
    while let (Some(Reverse((a,i))),Some(Reverse((b,j)))) = (queue.pop(),queue.pop()) {
        queue.push(Reverse((a+b,size+branches.len())));
        branches.push((i,j));
    }
    let mut lengths = vec![0;size+branches.len()];
    for (parent,(i,j)) in branches.into_iter().enumerate().rev() {
        let n = lengths[size+parent]+1;
        lengths[i] = n;
        lengths[j] = n;
    }
    lengths.truncate(size);
    lengths
}

fn lengths_table(lengths:&[u8]) -> Vec<u8> {
    let mut table = Output::default();
    let mut i = 0;
    while i<lengths.len() {
        if lengths[i]!=0 {
            table.emit(lengths[i].into(),6);
            i+=1;
        } else {
            let n = lengths[i..].iter().take(261).take_while(|&&v| v==0).count();
            match n {
                1=>table.emit(0,6),
                2..=5=>table.emit(57+n as u64,6),
                _=>{ table.emit(63,6); table.emit((n-6) as u64,8); }
            }
            i+=n;
        }
    }
    table.bytes
}

pub(super) fn encode(l:&Layout,c:&Chunk,raw:&[u8]) -> R<Vec<u8>> {
    if raw.len()<=32 { return Ok(raw.to_vec()); }
    let mut words = vec![0;raw.len()/2];
    let mut bitmap = [0u8;8192];
    let mut pos = 0;
    order(c,&l.channels,|i| {
        let word = u16::from_le_bytes([raw[pos],raw[pos+1]]);
        pos+=2;
        words[i] = word;
        bitmap[usize::from(word)/8] |= 1<<(word%8);
    });
    bitmap[0] &= !1;
    let start = bitmap.iter().position(|&v| v!=0).unwrap_or(8191);
    let end = bitmap.iter().rposition(|&v| v!=0).unwrap_or(0);
    let used = &bitmap[start..(end+1).max(start)];
    if used.len()+32>=raw.len() { return Ok(raw.to_vec()); }
    let values = dictionary(start,used);
    let mut ranks = vec![0;65536];
    for (i,&v) in values.iter().enumerate() { ranks[usize::from(v)] = i as u16; }
    for word in &mut words { *word = ranks[usize::from(*word)]; }
    transform(&mut words,c,&l.channels,values.len()>16384,false);
    let min = usize::from(*words.iter().min().ok_or_else(|| bad("empty PIZ block"))?);
    let flag = usize::from(*words.iter().max().ok_or_else(|| bad("empty PIZ block"))?)+1;
    let lengths = tree(&words,min,flag);
    let codes = Codes::new(min,&lengths)?;
    let mut code = vec![0;lengths.len()];
    for (i,&symbol) in codes.symbols.iter().enumerate() {
        let k = usize::from(lengths[symbol-min]);
        code[symbol-min] = codes.first[k]+(i-codes.offset[k]) as u64;
    }
    let table = lengths_table(&lengths);
    let mut stream = Output::default();
    let mut i = 0;
    while i<words.len() {
        let v = words[i];
        let k = usize::from(v)-min;
        let length = usize::from(lengths[k]);
        let extra = words[i+1..].iter().take(255).take_while(|&&x| x==v).count();
        stream.emit(code[k],length);
        let marker = usize::from(lengths[flag-min]);
        if extra*length>marker+8 {
            stream.emit(code[flag-min],marker);
            stream.emit(extra as u64,8);
        } else {
            for _ in 0..extra { stream.emit(code[k],length); }
        }
        i+=extra+1;
    }
    let mut out = vec![];
    out.extend((start as u16).to_le_bytes());
    out.extend((end as u16).to_le_bytes());
    out.extend(used);
    for n in [20+table.len()+stream.bytes.len(),min,flag,table.len(),stream.bits,0] {
        out.extend(u32::try_from(n).map_err(|_| limit("oversized EXR Huffman block"))?.to_le_bytes());
    }
    out.extend(table);
    out.extend(stream.bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haar() {
        // Table 6 in the cited paper, plus full-width wrap points.
        let mut v = [31,34,38,39,30,37,42,40,32,35,44,41,33,36,45,43];
        let c = Chunk {x:0,y:0,w:4,h:4};
        transform(&mut v,&c,&[Channel {index:0,kind:1}],false,false);
        assert_eq!(v.map(|e| e as i16),[36,-5,-9,0,-1,4,-3,-3,-3,-3,3,2,-1,0,-2,1]);
        assert_eq!(pair(0,32768,true,false),(32768,0));
        assert_eq!(pair(0,32769,true,false),(0,65535));
        assert_eq!(pair(0,65535,true,true),(0,32769));
    }
}
