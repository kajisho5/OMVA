//! TIFF 6.0 §13. LZW operates
//! on the stored bytes, including the unused bits at the end of a row.
use super::{bad,R};

pub(super) struct Bits<'a> {
    data:&'a [u8],
    used:usize,
}

impl<'a> Bits<'a> {
    pub fn new(data:&'a [u8]) -> Self { Self { data,used:0 } }

    pub fn take(&mut self,mut n:usize) -> R<u32> {
        if self.used==0 && n==8 {
            let (&byte,rest) = self.data.split_first().ok_or_else(|| bad("truncated TIFF bit stream"))?;
            self.data = rest;
            return Ok(u32::from(byte));
        }
        let mut value = 0;
        while n>0 {
            let &byte = self.data.first().ok_or_else(|| bad("truncated TIFF bit stream"))?;
            let len = n.min(8-self.used);
            value = (value<<len) | u32::from((byte<<self.used)>>(8-len));
            self.used += len;
            n -= len;
            if self.used==8 { self.align(); }
        }
        Ok(value)
    }

    pub fn align(&mut self) {
        if self.used!=0 {
            self.data = &self.data[1..];
            self.used = 0;
        }
    }
}

#[derive(Default)]
pub(super) struct Packed {
    pub data:Vec<u8>,
    used:usize,
}

impl Packed {
    pub fn put(&mut self,value:u32,mut n:usize) {
        while n>0 {
            let len = n.min(8-self.used);
            let part = ((value>>(n-len)) as u8 & (255>>(8-len))) << (8-self.used-len);
            if self.used==0 { self.data.push(part); }
            else if let Some(last) = self.data.last_mut() { *last |= part; }
            self.used = (self.used+len)%8;
            n -= len;
        }
    }

    pub fn align(&mut self) { self.used = 0; }
}

/// The codes of the strings, found by the code of all bytes but the last one, and that
/// byte. An entry has both of them in its upper 20 bits. There are at most 3,837 entries
/// in the 8,192 places.
struct Strings([u32;8192]);

impl Strings {
    const FREE:u32 = u32::MAX;

    /// The code of the string, or the place where it belongs.
    fn find(&self,prefix:u32,byte:u8) -> Result<u32,usize> {
        let key = prefix<<8 | u32::from(byte);
        let mut place = (key.wrapping_mul(0x9E37_79B1)>>19) as usize;
        loop {
            match self.0[place] {
                Self::FREE=>return Err(place),
                entry if entry>>12==key=>return Ok(entry & 4095),
                _=>place = (place+1)%self.0.len(),
            }
        }
    }

    fn insert(&mut self,place:usize,prefix:u32,byte:u8,code:u32) {
        self.0[place] = prefix<<20 | u32::from(byte)<<12 | code;
    }
}

/// Codes of up to 12 bits, from the highest bit on.
#[derive(Default)]
struct Codes {
    data:Vec<u8>,
    bits:u32,
    count:usize,
}

impl Codes {
    fn put(&mut self,code:u32,width:usize) {
        self.bits = self.bits<<width | code;
        self.count += width;
        while self.count>=8 {
            self.count -= 8;
            self.data.push((self.bits>>self.count) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count>0 { self.put(0,8-self.count); }
        self.data
    }
}

pub(super) fn lzw_encode(input:&[u8]) -> Vec<u8> {
    let mut table = Strings([Strings::FREE;8192]);
    let mut output = Codes::default();
    let (mut width,mut next) = (9,258u32);
    output.put(256,width);
    if let Some((&first,rest)) = input.split_first() {
        let mut prefix = u32::from(first);
        for &byte in rest {
            let place = match table.find(prefix,byte) {
                Ok(code)=>{
                    prefix = code;
                    continue;
                }
                Err(place)=>place,
            };
            output.put(prefix,width);
            table.insert(place,prefix,byte,next);
            next += 1;
            if next==1<<width { width+=1; }
            if next==4095 {
                output.put(256,width);
                table.0.fill(Strings::FREE);
                (width,next) = (9,258);
            }
            prefix = u32::from(byte);
        }
        output.put(prefix,width);
        // The final data code also advances the decoder's dictionary.
        if next+1==1<<width { width+=1; }
    }
    output.put(257,width);
    output.finish()
}

pub(super) fn lzw_decode(data:&[u8],expected:usize) -> R<Vec<u8>> {
    let mut src = Bits::new(data);
    let mut table = [(0usize,0u8);4096];
    let mut output = Vec::new();
    let mut stack = Vec::new();
    let (mut width,mut next,mut prev) = (9,258usize,None);
    if src.take(9)?!=256 { return Err(bad("missing TIFF LZW clear code")); }
    loop {
        let code = src.take(width)? as usize;
        if code==257 { break; }
        if code==256 {
            (width,next,prev) = (9,258,None);
            continue;
        }
        if code>next || next>=4096 { return Err(bad("invalid TIFF LZW code")); }
        let mut index = if code==next { prev.ok_or_else(|| bad("missing TIFF LZW prefix"))? } else { code };
        stack.clear();
        while index>=258 {
            let (prefix,byte) = table[index];
            stack.push(byte);
            index = prefix;
        }
        let first = index as u8;
        let length = 1+stack.len()+usize::from(code==next);
        if length>expected-output.len() { return Err(bad("TIFF LZW code exceeds segment")); }
        output.push(first);
        output.extend(stack.iter().rev());
        if code==next { output.push(first); }
        if let Some(previous) = prev {
            table[next] = (previous,first);
            next+=1;
            if next+1==1<<width && width<12 { width+=1; }
        }
        prev = Some(code);
    }
    if output.len()!=expected { return Err(bad("short TIFF LZW output")); }
    Ok(output)
}
