//! Adobe Action Message Format 0. References stay as indices, so cycles
//! never trigger recursive expansion of a peer-supplied graph.
use super::{bad,no,word,R};

#[derive(Debug,Clone,PartialEq)]
pub enum Value {
    Number(f64),Boolean(bool),Text(String),Object(Vec<(String,Value)>),
    Null,Undefined,Reference(u16),Map(Vec<(String,Value)>),Array(Vec<Value>),
    Date(f64,i16),Unsupported,Xml(String),Typed(String,Vec<(String,Value)>),
}
use Value::*;

impl Value {
    pub fn string(&self) -> Option<&str> { if let Text(s) = self { Some(s) } else { None } }
    pub fn get(&self,key:&str) -> Option<&Self> {
        match self {
            Object(p)|Map(p)|Typed(_,p) => p.iter().find(|(k,_)| k==key).map(|x| &x.1),
            _ => None,
        }
    }
}

struct Cursor<'a> { rest:&'a [u8],budget:usize }

impl<'a> Cursor<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (a,b) = self.rest.split_at_checked(n).ok_or_else(|| bad("truncated AMF field"))?;
        self.rest = b;
        Ok(a)
    }
    fn short(&mut self) -> R<u16> { Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap())) }
    fn float(&mut self) -> R<f64> { Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap())) }
    fn string(&mut self,long:bool) -> R<String> {
        let len = if long { word(self.take(4)?) as usize } else { self.short()? as usize };
        std::str::from_utf8(self.take(len)?).map(str::to_owned).map_err(|_| bad("invalid UTF-8 in AMF"))
    }
    fn fields(&mut self,depth:usize) -> R<Vec<(String,Value)>> {
        let mut fields = Vec::new();
        while !self.rest.starts_with(&[0,0,9]) {
            fields.push((self.string(false)?,self.value(depth+1)?));
        }
        self.take(3)?;
        Ok(fields)
    }
    fn value(&mut self,depth:usize) -> R<Value> {
        if depth>32 || self.budget==0 { return Err(no("AMF nesting or item limit")); }
        self.budget-=1;
        Ok(match self.take(1)?[0] {
            0 => Number(self.float()?),
            1 => Boolean(self.take(1)?[0]!=0),
            2 => Text(self.string(false)?),
            3 => Object(self.fields(depth)?),
            5 => Null,
            6 => Undefined,
            7 => Reference(self.short()?),
            8 => { self.take(4)?; Map(self.fields(depth)?) },
            10 => {
                let n = word(self.take(4)?) as usize;
                if n>self.budget || n>self.rest.len() { return Err(bad("excessive AMF array")); }
                let mut values = Vec::new();
                for _ in 0..n { values.push(self.value(depth+1)?); }
                Array(values)
            },
            11 => Date(self.float()?,self.short()? as i16),
            12 => Text(self.string(true)?),
            13 => Unsupported,
            15 => Xml(self.string(true)?),
            16 => Typed(self.string(false)?,self.fields(depth)?),
            _ => return Err(no("unknown or non-AMF0 marker")),
        })
    }
}

pub fn decode_amf(data:&[u8]) -> R<Vec<Value>> {
    if data.len()>4<<20 { return Err(no("AMF input exceeds 4 MiB")); }
    let mut cursor = Cursor { rest:data,budget:65536 };
    let mut out = Vec::new();
    while !cursor.rest.is_empty() { out.push(cursor.value(0)?); }
    Ok(out)
}

fn string(out:&mut Vec<u8>,s:&str,long:bool) -> R<()> {
    if out.len()>4<<20 || s.len()>4<<20 { return Err(no("AMF string budget")); }
    if long { out.extend((s.len() as u32).to_be_bytes()); }
    else { out.extend(u16::try_from(s.len()).map_err(|_| bad("AMF key too long"))?.to_be_bytes()); }
    out.extend(s.as_bytes());
    Ok(())
}
fn put(out:&mut Vec<u8>,value:&Value,depth:usize,budget:&mut usize) -> R<()> {
    if depth>32 || *budget==0 || out.len()>4<<20 { return Err(no("AMF output limit")); }
    *budget-=1;
    match value {
        Number(x) => { out.push(0); out.extend(x.to_be_bytes()); },
        Boolean(x) => out.extend([1,*x as u8]),
        Text(s) => { let long = s.len()>65535; out.push(if long { 12 } else { 2 }); string(out,s,long)?; },
        Object(p)|Map(p)|Typed(_,p) => {
            if let Typed(name,_) = value { out.push(16); string(out,name,false)?; }
            else if matches!(value,Map(_)) { out.push(8); out.extend((p.len() as u32).to_be_bytes()); }
            else { out.push(3); }
            for (key,v) in p { string(out,key,false)?; put(out,v,depth+1,budget)?; }
            out.extend([0,0,9]);
        },
        Null => out.push(5),
        Undefined => out.push(6),
        Reference(x) => { out.push(7); out.extend(x.to_be_bytes()); },
        Array(a) => {
            out.push(10);
            out.extend((a.len() as u32).to_be_bytes());
            for v in a { put(out,v,depth+1,budget)?; }
        },
        Date(d,t) => { out.push(11); out.extend(d.to_be_bytes()); out.extend(t.to_be_bytes()); },
        Unsupported => out.push(13),
        Xml(s) => { out.push(15); string(out,s,true)?; },
    }
    Ok(())
}

pub fn encode_amf(values:&[Value]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    let mut budget = 65536;
    for v in values { put(&mut out,v,0,&mut budget)?; }
    if out.len()>4<<20 { return Err(no("AMF message too large")); }
    Ok(out)
}
