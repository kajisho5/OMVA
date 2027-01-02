//! C2PA 2.2 sections 8, 10, 11 and 13. Bind signatures to the original
//! CBOR bytes. Hash assertion superbox contents including the description.
use super::{atom,Atom,Cbor,ClaimSignature,bad,no,sha256,hash::{hash256,hash512},R,LIMIT};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Debug)]
pub struct Content {
    pub kind:[u8;4],pub bytes:Vec<u8>,
}

#[derive(Debug)]
pub struct Assertion {
    pub uuid:[u8;16],pub content:Vec<Content>,digest:[u8;32],long_digest:[u8;64],
}

#[derive(Debug)]
pub struct Manifest {
    label:String,update:bool,raw:Vec<u8>,claim:Cbor,signature:ClaimSignature,
    assertions:BTreeMap<String,Assertion>,
}

struct Super<'a> {
    uuid:[u8;16],label:&'a str,children:&'a [u8],bytes:&'a [u8],
}

impl<'a> Super<'a> {
    fn read(b:Atom<'a>) -> R<Self> {
        if &b.kind!=b"jumb" { return Err(bad("expected JUMBF superbox")); }
        let mut children = b.body;
        let desc = atom(&mut children)?;
        if &desc.kind!=b"jumd" || desc.body.len()<19 || desc.body[16]&3!=3 {
            return Err(bad("missing requestable JUMBF label"));
        }
        let rest = &desc.body[17..];
        let n = rest.iter().position(|&b| b==0).ok_or_else(|| bad("unterminated JUMBF label"))?;
        let label = std::str::from_utf8(&rest[..n]).map_err(|_| bad("invalid UTF-8 JUMBF label"))?;
        if label.is_empty() || label.contains('/') { return Err(bad("invalid JUMBF label")); }
        Ok(Self { uuid:desc.body[..16].try_into().unwrap(),label,children,bytes:b.body })
    }
    fn kind(&self) -> &[u8] {
        if self.uuid[4..]==[0,17,0,16,128,0,0,170,0,56,155,113] { &self.uuid[..4] } else { &[] }
    }
    fn single(&self,kind:&[u8;4]) -> R<&'a [u8]> {
        let mut input = self.children;
        let b = atom(&mut input)?;
        if &b.kind!=kind || !input.is_empty() { return Err(bad("unexpected JUMBF content box")); }
        Ok(b.body)
    }
    fn nested(&self) -> R<Vec<Self>> {
        let mut input = self.children;
        let mut labels = BTreeSet::new();
        let mut out = Vec::new();
        while !input.is_empty() {
            let b = atom(&mut input)?;
            if &b.kind!=b"jumb" { continue; }
            if out.len()>=8192 { return Err(no("too many JUMBF children")); }
            let sub = Self::read(b)?;
            if !labels.insert(sub.label) { return Err(bad("ambiguous JUMBF label")); }
            out.push(sub);
        }
        Ok(out)
    }
}

impl Manifest {
    /// Read a complete serialized C2PA Manifest Store in file order.
    pub fn read(store:&[u8]) -> R<Vec<Self>> {
        if store.len()>LIMIT { return Err(no("C2PA store exceeds 16 MiB")); }
        let mut input = store;
        let top = Super::read(atom(&mut input)?)?;
        if top.kind()!=b"c2pa" || top.label!="c2pa" || !input.is_empty() { return Err(bad("invalid C2PA store")); }
        let mut out = Vec::new();
        let mut remaining = LIMIT;
        // Limit the combined in-memory tree even for many compressed claims.
        let mut budget = 262144;
        for m in top.nested()? {
            if out.len()>=128 { return Err(no("too many C2PA manifests")); }
            match m.kind() {
                b"c2ma"|b"c2um" => out.push(Self::parse(m,&mut budget)?),
                b"c2cm" => {
                    let expanded = super::compression::brotli(m.single(b"brob")?,remaining)?;
                    remaining-=expanded.len();
                    let mut rest = expanded.as_slice();
                    let inner = Super::read(atom(&mut rest)?)?;
                    if !rest.is_empty() || inner.label!=m.label || !matches!(inner.kind(),b"c2ma"|b"c2um") {
                        return Err(bad("compressed manifest label or type mismatch"));
                    }
                    out.push(Self::parse(inner,&mut budget)?);
                },
                _ => (),
            }
        }
        if out.is_empty() { return Err(bad("empty C2PA store")); }
        Ok(out)
    }

    fn parse(m:Super<'_>,budget:&mut usize) -> R<Self> {
        let mut raw = None;
        let mut signature = None;
        let mut assertions = BTreeMap::new();
        let mut contents = 0usize;
        for sub in m.nested()? {
            match sub.kind() {
                b"c2cl" if raw.is_none() && matches!(sub.label,"c2pa.claim"|"c2pa.claim.v2") =>
                    raw = Some(sub.single(b"cbor")?),
                b"c2cs" if sub.label=="c2pa.signature" => signature = Some(ClaimSignature::bounded(sub.single(b"cbor")?,budget)?),
                b"c2as" if sub.label=="c2pa.assertions" => {
                    for a in sub.nested()? {
                        let mut rest = a.children;
                        let mut content = Vec::new();
                        while !rest.is_empty() {
                            contents+=1;
                            if contents>32768 { return Err(no("too many assertion content boxes")); }
                            let b = atom(&mut rest)?;
                            content.push(Content { kind:b.kind,bytes:b.body.to_vec() });
                        }
                        if content.is_empty() { return Err(bad("empty assertion")); }
                        assertions.insert(a.label.to_owned(),Assertion { uuid:a.uuid,content,
                            digest:sha256(a.bytes),long_digest:hash512(&[a.bytes]) });
                    }
                },
                b"c2cl"|b"c2cs"|b"c2as" => return Err(bad("invalid claim, signature or assertion store label")),
                _ => (),
            }
        }
        if assertions.is_empty() { return Err(bad("missing C2PA assertion store")); }
        let raw = raw.ok_or_else(|| bad("missing C2PA claim"))?;
        let claim = Cbor::bounded(raw,budget)?;
        let path = claim.field("signature").and_then(Cbor::text).ok_or_else(|| bad("claim has no signature URI"))?;
        if path!="self#jumbf=c2pa.signature" && path!=format!("self#jumbf=/c2pa/{}/c2pa.signature",m.label) {
            return Err(bad("claim signature URI does not resolve to this manifest"));
        }
        Ok(Self { label:m.label.into(),update:m.kind()==b"c2um",raw:raw.to_vec(),claim,assertions,
            signature:signature.ok_or_else(|| bad("missing C2PA claim signature"))? })
    }

    pub fn label(&self) -> &str { &self.label }
    pub fn is_update(&self) -> bool { self.update }
    pub fn claim(&self) -> &Cbor { &self.claim }
    pub fn claim_bytes(&self) -> &[u8] { &self.raw }
    pub fn signature(&self) -> &ClaimSignature { &self.signature }
    pub fn assertions(&self) -> &BTreeMap<String,Assertion> { &self.assertions }
    pub fn verify_signature(&self) -> R<bool> { self.signature.verify(&self.raw) }

    fn algorithm<'a>(&'a self,v:&'a Cbor) -> R<&'a str> {
        v.field("alg").or_else(|| self.claim.field("alg")).and_then(Cbor::text)
            .ok_or_else(|| bad("missing C2PA hash algorithm"))
    }

    /// Verify directly referenced local assertion hashes independently
    /// of the claim signature. Missing and unreferenced assertions fail.
    pub fn assertion_hashes_match(&self) -> R<bool> {
        let mut seen = BTreeSet::new();
        let absolute = format!("self#jumbf=/c2pa/{}/c2pa.assertions/",self.label);
        for group in ["assertions","created_assertions","gathered_assertions"] {
            let Some(list) = self.claim.field(group) else { continue; };
            let Cbor::Array(list) = list else { return Err(bad("expected C2PA assertion references")); };
            for entry in list {
                let uri = entry.field("url").and_then(Cbor::text).ok_or_else(|| bad("missing assertion URI"))?;
                let name = uri.strip_prefix("self#jumbf=c2pa.assertions/").or_else(|| uri.strip_prefix(&absolute))
                    .ok_or_else(|| bad("nonlocal assertion URI"))?;
                let Some(a) = self.assertions.get(name) else { return Ok(false); };
                if !seen.insert(name) { return Err(bad("duplicate assertion reference")); }
                let digest:&[u8] = match self.algorithm(entry)? {
                    "sha256" => &a.digest,
                    "sha512" => &a.long_digest,
                    _ => return Err(no("unknown C2PA assertion hash algorithm")),
                };
                if entry.field("hash").and_then(Cbor::bytes)!=Some(digest) { return Ok(false); }
            }
        }
        Ok(seen.len()==self.assertions.len())
    }

    /// Compare a c2pa.hash.data digest over the specified included ranges.
    /// The caller still has to check the exclusions against the file format.
    pub fn data_hash_matches(&self,name:&str,asset:&[u8]) -> R<bool> {
        let assertion = self.assertions.get(name).ok_or_else(|| bad("no such data hash"))?;
        if !matches!(name,"c2pa.hash.data") || assertion.content[0].kind!=*b"cbor" { return Err(bad("expected data hash assertion")); }
        let v = Cbor::read(&assertion.content[0].bytes)?;
        let mut at = 0;
        let mut parts = Vec::new();
        if let Some(ranges) = v.field("exclusions") {
            let Cbor::Array(ranges) = ranges else { return Err(bad("invalid data hash exclusions")); };
            for e in ranges {
                let index = |k| e.field(k).and_then(Cbor::unsigned).ok_or_else(|| bad("invalid exclusion extent"));
                let start = index("start")?;
                let end = start.checked_add(index("length")?).ok_or_else(|| bad("exclusion overflow"))?;
                if start<at || end>asset.len() { return Err(bad("unordered or out of bounds exclusion")); }
                parts.push(&asset[at..start]);
                at = end;
            }
        }
        parts.push(&asset[at..]);
        let expected = v.field("hash").and_then(Cbor::bytes).ok_or_else(|| bad("missing data hash"))?;
        match self.algorithm(&v)? {
            "sha256" => Ok(hash256(&parts)==expected),
            "sha512" => Ok(hash512(&parts)==expected),
            _ => Err(no("unknown C2PA data hash algorithm")),
        }
    }
}
