//! XMP Part 1 section 7. Keep ranges in the original XML serialization,
//! including whitespace and entity spellings outside the selected value.
use std::collections::{BTreeMap,BTreeSet};
use std::ops::Range;
use super::{R,bad,no,LIMIT};

const RDF:&str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML:&str = "http://www.w3.org/XML/1998/namespace";

#[derive(Clone,Copy)]
enum Coding { Utf8,Utf16(bool),Utf32(bool) }
impl Coding {
    fn read(bytes:&[u8]) -> R<(Self,String)> {
        if bytes.len()>LIMIT { return Err(no("oversized XMP packet")); }
        let coding = match bytes {
            [255,254,0,0,..]|[1..=127,0,0,0,..] => Self::Utf32(true),
            [0,0,254,255,..]|[0,0,0,1..=127,..] => Self::Utf32(false),
            [255,254,..]|[1..=127,0,..] => Self::Utf16(true),
            [254,255,..]|[0,1..=127,..] => Self::Utf16(false),
            _ => Self::Utf8,
        };
        let text = match coding {
            Self::Utf8 => std::str::from_utf8(bytes).map_err(|_| bad("invalid XMP UTF-8"))?.to_owned(),
            Self::Utf16(le) if bytes.len()%2==0 => char::decode_utf16(bytes.chunks_exact(2).map(|p| {
                if le { u16::from_le_bytes([p[0],p[1]]) } else { u16::from_be_bytes([p[0],p[1]]) }
            })).collect::<Result<_,_>>().map_err(|_| bad("invalid XMP UTF-16"))?,
            Self::Utf32(le) if bytes.len()%4==0 => bytes.chunks_exact(4).map(|p| {
                let a = p.try_into().unwrap();
                char::from_u32(if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
                    .ok_or_else(|| bad("invalid XMP UTF-32"))
            }).collect::<R<String>>()?,
            _ => return Err(bad("misaligned XMP character")),
        };
        if !text.chars().all(xml_char) { return Err(bad("invalid character in XMP")); }
        Ok((coding,text))
    }
    fn write(self,text:&str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16(le) => text.encode_utf16().flat_map(|c| if le { c.to_le_bytes() } else { c.to_be_bytes() }).collect(),
            Self::Utf32(le) => text.chars().flat_map(|c| if le { (c as u32).to_le_bytes() } else { (c as u32).to_be_bytes() }).collect(),
        }
    }
}
fn xml_char(c:char) -> bool { matches!(c,'\t'|'\r'|'\n'|' '..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}') }
fn unquote(mut text:&str) -> R<String> {
    let mut s = String::new();
    while let Some((before,rest)) = text.split_once('&') {
        s.push_str(before);
        let (name,after) = rest.split_once(';').ok_or_else(|| bad("unterminated XML entity"))?;
        let ch = match name {
            "lt" => '<',"gt" => '>',"amp" => '&',"apos" => '\'',"quot" => '"',
            _ => {
                let n = if let Some(digits) = name.strip_prefix("#x") { u32::from_str_radix(digits,16).ok() }
                    else { name.strip_prefix('#').and_then(|v| v.parse().ok()) };
                n.and_then(char::from_u32).filter(|&c| xml_char(c)).ok_or_else(|| bad("invalid XMP entity reference"))?
            },
        };
        s.push(ch);
        text = after;
    }
    s.push_str(text);
    Ok(s)
}

#[derive(Debug)]
pub struct XmpField {
    pub name:String,pub namespace:String,pub parent:Option<usize>,pub language:Option<String>,
    /// None represents a structured property or an array.
    pub value:Option<String>,
    full:Range<usize>,content:Range<usize>,empty:bool,attribute:bool,
}
impl XmpField {
    pub fn local_name(&self) -> &str { self.name.rsplit(':').next().unwrap_or("") }
}

pub struct Xmp {
    xml:String,coding:Coding,fields:Vec<XmpField>,
}
struct Node<'a> {
    name:&'a str,uri:String,bindings:BTreeMap<&'a str,String>,index:Option<usize>,
    resource:bool,language:Option<String>,
}

fn skip(text:&str,p:&mut usize) {
    while text.as_bytes().get(*p).is_some_and(u8::is_ascii_whitespace) { *p+=1; }
}
fn name<'a>(text:&'a str,p:&mut usize) -> R<&'a str> {
    let start = *p;
    while text.as_bytes().get(*p).is_some_and(|b| !b.is_ascii_whitespace() && !b"=/>".contains(b)) { *p+=1; }
    let s = &text[start..*p];
    if s.len()>1024 || s.matches(':').count()>1 || s.split(':').any(|part| {
        !part.starts_with(|c:char| c=='_' || c.is_alphabetic()) ||
            !part.chars().all(|c| c.is_alphanumeric() || matches!(c,'_'|'-'|'.'|'\u{b7}'|'\u{300}'..='\u{36f}'))
    }) { return Err(bad("invalid XML qualified name")); }
    Ok(s)
}
fn namespace(q:&str,nodes:&[Node<'_>],attribute:bool) -> R<String> {
    let prefix = match q.split_once(':') {
        Some(("xml",_)) => return Ok(XML.into()),
        Some((p,_)) => p,
        None if attribute => return Ok(String::new()),
        None => "",
    };
    for n in nodes.iter().rev() {
        if let Some(uri) = n.bindings.get(prefix) { return Ok(uri.clone()); }
    }
    if prefix.is_empty() { Ok(String::new()) } else { Err(bad("undeclared XML namespace")) }
}
fn add(fields:&mut Vec<XmpField>,budget:&mut usize,field:XmpField) -> R<usize> {
    let bytes = field.name.len()+field.namespace.len()+field.language.as_ref().map_or(0,String::len);
    if fields.len()>=65536 || bytes>*budget { return Err(no("too many expanded XMP names")); }
    *budget-=bytes;
    fields.push(field);
    Ok(fields.len()-1)
}

impl Xmp {
    pub fn read(bytes:&[u8]) -> R<Self> {
        let (coding,xml) = Coding::read(bytes)?;
        let mut p = if xml.starts_with('\u{feff}') { 3 } else { 0 };
        let mut stack:Vec<Node<'_>> = Vec::new();
        let mut fields:Vec<XmpField> = Vec::new();
        let mut budget = LIMIT;
        let mut root = false;
        let mut rdf = false;
        while p<xml.len() {
            let rest = &xml[p..];
            if rest.starts_with("<!--") || rest.starts_with("<?") {
                let end = if rest.starts_with("<?") { "?>" } else { "-->" };
                p+=rest.find(end).ok_or_else(|| bad("unclosed XML comment or instruction"))?+end.len();
                continue;
            }
            if !rest.starts_with('<') || rest.starts_with("<![CDATA[") {
                let s = if let Some(body) = rest.strip_prefix("<![CDATA[") {
                    let end = body.find("]]>").ok_or_else(|| bad("unclosed XMP CDATA"))?;
                    p+=12+end;
                    body[..end].to_owned()
                } else {
                    let n = rest.find('<').unwrap_or(rest.len());
                    p+=n;
                    unquote(&rest[..n])?
                };
                if let Some(node) = stack.last() {
                    if let Some(i) = node.index {
                        if node.resource && !s.trim().is_empty() { return Err(bad("text inside RDF resource")); }
                        if !node.resource {
                            if let Some(v) = &mut fields[i].value { v.push_str(&s); }
                        }
                    }
                } else if !s.trim().is_empty() { return Err(bad("text outside XMP root")); }
                continue;
            }
            if rest.starts_with("<!") { return Err(bad("DTD or declaration in XMP packet")); }
            let start = p;
            if rest.starts_with("</") {
                p+=2;
                let q = name(&xml,&mut p)?;
                skip(&xml,&mut p);
                let node = stack.pop().ok_or_else(|| bad("stray XML closing tag"))?;
                if node.name!=q || xml.as_bytes().get(p)!=Some(&b'>') { return Err(bad("unmatched XMP end tag")); }
                p+=1;
                if let Some(i) = node.index {
                    fields[i].full.end = p;
                    if !node.resource { fields[i].content.end = start; }
                }
                continue;
            }
            if stack.len()>=64 { return Err(no("XMP XML depth limit")); }
            if stack.is_empty() {
                if root { return Err(bad("multiple XMP root elements")); }
                root = true;
            }
            p+=1;
            let q = name(&xml,&mut p)?;
            let mut seen = BTreeSet::new();
            let mut attrs = Vec::new();
            let mut bindings = BTreeMap::new();
            let mut language = stack.last().and_then(|n| n.language.clone());
            let empty = loop {
                let a = p;
                skip(&xml,&mut p);
                if xml[p..].starts_with("/>") { p+=2; break true; }
                if xml[p..].starts_with('>') { p+=1; break false; }
                if p==a || seen.len()>=4096 { return Err(bad("missing XML attribute separator or too many attributes")); }
                let key = name(&xml,&mut p)?;
                if !seen.insert(key) { return Err(bad("duplicate XMP attribute")); }
                skip(&xml,&mut p);
                if xml.as_bytes().get(p)!=Some(&b'=') { return Err(bad("missing XML attribute assignment")); }
                p+=1;
                skip(&xml,&mut p);
                let quote = *xml.as_bytes().get(p).filter(|&&v| matches!(v,b'"'|b'\'')).ok_or_else(|| bad("unquoted XML attribute"))?;
                p+=1;
                let end = xml[p..].find(char::from(quote)).ok_or_else(|| bad("unterminated XML attribute"))?+p;
                if xml[p..end].contains('<') { return Err(bad("markup in XMP attribute")); }
                let value = unquote(&xml[p..end])?;
                let range = p..end;
                p = end+1;
                if key=="xmlns" || key.starts_with("xmlns:") {
                    if value.len()>4096 { return Err(no("XMP namespace URI too long")); }
                    bindings.insert(key.strip_prefix("xmlns:").unwrap_or(""),value);
                } else if key=="xml:lang" {
                    if value.len()>128 { return Err(bad("invalid XMP language")); }
                    language = Some(value);
                } else { attrs.push((key,value,a..p,range)); }
            };
            let parent = stack.iter().rev().find_map(|n| n.index);
            let inside = stack.iter().any(|n| n.uri==RDF && n.name.rsplit(':').next()==Some("RDF"));
            stack.push(Node { name:q,uri:String::new(),bindings,index:None,resource:false,language:language.clone() });
            let uri = namespace(q,&stack,false)?;
            let local = q.rsplit(':').next().unwrap_or("");
            let structural = uri==RDF && matches!(local,"RDF"|"Description"|"Seq"|"Bag"|"Alt");
            if uri==RDF && local=="RDF" { rdf = true; }
            let mut index = None;
            if inside {
                if let Some(i) = parent { fields[i].value = None; }
                if !structural {
                    index = Some(add(&mut fields,&mut budget,XmpField { name:q.into(),namespace:uri.clone(),parent,
                        language:language.clone(),value:Some(String::new()),full:start..p,
                        content:if empty { p-2..p } else { p..p },empty,attribute:false })?);
                }
            }
            let mut resource = false;
            if inside {
                for (key,v,full,range) in attrs {
                    let ns = namespace(key,&stack,true)?;
                    if ns==RDF && key.rsplit(':').next()==Some("resource") && index.is_some() {
                        let f = &mut fields[index.unwrap()];
                        f.value = Some(v);
                        f.content = range;
                        f.empty = false;
                        f.attribute = true;
                        resource = true;
                    } else if ns!=RDF && ns!=XML && !ns.is_empty() {
                        add(&mut fields,&mut budget,XmpField { name:key.into(),namespace:ns,parent:index.or(parent),
                            language:language.clone(),value:Some(v),full,content:range,empty:false,attribute:true })?;
                    }
                }
            }
            let node = stack.last_mut().unwrap();
            node.uri = uri;
            node.index = index;
            node.resource = resource;
            if empty { stack.pop(); }
        }
        if !rdf || !stack.is_empty() { return Err(bad("missing RDF or unclosed XMP element")); }
        Ok(Self { xml,coding,fields })
    }
    pub fn fields(&self) -> &[XmpField] { &self.fields }
    pub fn original(&self,index:usize) -> R<Vec<u8>> {
        let f = self.fields.get(index).ok_or_else(|| bad("XMP property index"))?;
        Ok(self.coding.write(&self.xml[f.full.clone()]))
    }
    /// Replace one value or delete the selected attribute, element or
    /// subtree. Array items are individually indexed with their language.
    pub fn edit(&self,index:usize,value:Option<&str>) -> R<Vec<u8>> {
        let f = self.fields.get(index).ok_or_else(|| bad("XMP property index"))?;
        let mut text = self.xml.clone();
        if let Some(v) = value {
            if f.value.is_none() { return Err(bad("select a leaf in this structured XMP field")); }
            if v.len()>LIMIT || !v.chars().all(xml_char) { return Err(bad("invalid XMP text")); }
            let mut s = String::new();
            for c in v.chars() {
                match c {
                    '&' => s.push_str("&amp;"),'<' => s.push_str("&lt;"),'>' => s.push_str("&gt;"),
                    '"' if f.attribute => s.push_str("&quot;"),'\'' if f.attribute => s.push_str("&apos;"),
                    '\r' => s.push_str("&#13;"),'\n' if f.attribute => s.push_str("&#10;"),
                    '\t' if f.attribute => s.push_str("&#9;"),_ => s.push(c),
                }
                if s.len()>LIMIT { return Err(no("XMP escaped value too large")); }
            }
            if f.empty { s = format!(">{s}</{}>",f.name); }
            text.replace_range(f.content.clone(),&s);
        } else { text.replace_range(f.full.clone(),""); }
        let result = self.coding.write(&text);
        Self::read(&result)?;
        Ok(result)
    }
}
