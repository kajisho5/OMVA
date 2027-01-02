//! RFC 8949 sections 3 and 5. Keep the exact float representation.
use super::{R,bad,no,LIMIT};
use std::collections::BTreeMap;

#[derive(Debug,Clone,PartialEq,Eq,PartialOrd,Ord)]
pub enum Cbor {
    Integer(i128),Bytes(Vec<u8>),Text(String),Array(Vec<Self>),Map(BTreeMap<Self,Self>),
    Tag(u64,Box<Self>),Simple(u8),Float16(u16),Float32(u32),Float64(u64),
}

impl Cbor {
    pub fn read(input:&[u8]) -> R<Self> {
        Self::bounded(input,&mut 131072)
    }
    pub(super) fn bounded(input:&[u8],budget:&mut usize) -> R<Self> {
        if input.len()>LIMIT { return Err(no("CBOR exceeds 16 MiB")); }
        let mut cursor = Cursor { input,budget:*budget };
        let result = cursor.value(0)?;
        if !cursor.input.is_empty() { return Err(bad("bytes after CBOR item")); }
        *budget = cursor.budget;
        Ok(result)
    }
    pub fn field(&self,key:&str) -> Option<&Self> { self.lookup(&Self::Text(key.to_owned())) }
    pub fn lookup(&self,key:&Self) -> Option<&Self> {
        if let Self::Map(map) = self { map.get(key) } else { None }
    }
    pub fn text(&self) -> Option<&str> { if let Self::Text(s) = self { Some(s) } else { None } }
    pub fn bytes(&self) -> Option<&[u8]> { if let Self::Bytes(b) = self { Some(b) } else { None } }
    pub fn unsigned(&self) -> Option<usize> { if let Self::Integer(i) = self { (*i).try_into().ok() } else { None } }
}

struct Cursor<'a> { input:&'a [u8],budget:usize }

impl<'a> Cursor<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (p,rest) = self.input.split_at_checked(n).ok_or_else(|| bad("truncated CBOR item"))?;
        self.input = rest;
        Ok(p)
    }
    fn header(&mut self) -> R<(u8,u8,u64)> {
        if self.budget==0 { return Err(no("too many CBOR items")); }
        self.budget-=1;
        let b = self.take(1)?[0];
        let n = b&31;
        let argument = match n {
            0..=23 => u64::from(n),
            24..=27 => self.take(1<<(n-24))?.iter().fold(0,|v,&x| (v<<8)|u64::from(x)),
            31 if (2..=5).contains(&(b>>5)) => 0,
            _ => return Err(bad("reserved CBOR argument or unexpected break")),
        };
        Ok((b>>5,n,argument))
    }
    fn more(&mut self,count:&mut u64,indefinite:bool) -> bool {
        if indefinite {
            if self.input.first()==Some(&255) { self.input = &self.input[1..]; return false; }
        } else {
            if *count==0 { return false; }
            *count-=1;
        }
        true
    }
    fn value(&mut self,depth:u8) -> R<Cbor> {
        use Cbor::*;
        if depth>32 { return Err(no("CBOR nesting exceeds 32")); }
        let (kind,info,mut n) = self.header()?;
        let length = |x:u64| usize::try_from(x).map_err(|_| bad("CBOR length overflow"));
        Ok(match kind {
            0 => Integer(i128::from(n)),
            1 => Integer(-1-i128::from(n)),
            2|3 => {
                let mut data = Vec::new();
                if info==31 {
                    while self.more(&mut n,true) {
                        let (t,i,v) = self.header()?;
                        if t!=kind || i==31 { return Err(bad("invalid CBOR string chunk")); }
                        let bytes = self.take(length(v)?)?;
                        if t==3 && std::str::from_utf8(bytes).is_err() { return Err(bad("invalid CBOR text chunk")); }
                        data.extend(bytes);
                    }
                } else { data.extend(self.take(length(n)?)?); }
                if kind==2 { Bytes(data) } else { Text(String::from_utf8(data).map_err(|_| bad("invalid CBOR UTF-8"))?) }
            },
            4 => {
                let mut values = Vec::new();
                while self.more(&mut n,info==31) { values.push(self.value(depth+1)?); }
                Array(values)
            },
            5 => {
                let mut values = BTreeMap::new();
                while self.more(&mut n,info==31) {
                    let key = self.value(depth+1)?;
                    let v = self.value(depth+1)?;
                    if values.insert(key,v).is_some() { return Err(bad("duplicate CBOR map key")); }
                }
                Map(values)
            },
            6 => Tag(n,Box::new(self.value(depth+1)?)),
            _ => match info {
                25 => Float16(n as u16),
                26 => Float32(n as u32),
                27 => Float64(n),
                24 if n<32 => return Err(bad("invalid extended CBOR simple value")),
                _ => Simple(n as u8),
            }
        })
    }
}
