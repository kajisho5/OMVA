//! Detached COSE_Sign1 from C2PA sections 13–14 and RFC 9052 section 4.
use super::{bad,no,Cbor,PublicKey,verify_signature,R,LIMIT};

struct Der<'a>(&'a [u8]);
impl<'a> Der<'a> {
    fn read(&mut self,tag:u8) -> R<&'a [u8]> {
        let p = self.0;
        if p.len()<2 || p[0]!=tag { return Err(bad("unexpected DER field in signing certificate")); }
        let (offset,n) = if p[1]<128 { (2,usize::from(p[1])) } else {
            let count = usize::from(p[1]&127);
            if !(1..=4).contains(&count) || p.len()<count+2 || p[2]==0 { return Err(bad("invalid DER length")); }
            let n = p[2..2+count].iter().fold(0usize,|x,&b| (x<<8)|usize::from(b));
            if n<128 { return Err(bad("nonminimal DER length")); }
            (2+count,n)
        };
        let (bytes,rest) = p[offset..].split_at_checked(n).ok_or_else(|| bad("truncated certificate field"))?;
        self.0 = rest;
        Ok(bytes)
    }
    fn seq(&mut self) -> R<Self> { Ok(Self(self.read(48)?)) }
    fn end(&self) -> R<()> { if self.0.is_empty() { Ok(()) } else { Err(bad("extra DER fields")) } }
    fn unsigned(&mut self) -> R<&'a [u8]> {
        let b = self.read(2)?;
        if b.is_empty() || b[0]>=128 || (b[0]==0 && b.len()>1 && b[1]<128) { return Err(bad("invalid positive DER integer")); }
        Ok(b.strip_prefix(&[0]).unwrap_or(b))
    }
}

fn check_pss(mut params:Der<'_>) -> R<()> {
    // RFC 4055 sections 3.1–3.3. An omitted parameter block imposes no
    // restrictions. An omitted hash inside a block would imply SHA-1.
    fn sha(mut d:Der<'_>) -> R<()> {
        let mut seq = d.seq()?;
        d.end()?;
        if seq.read(6)?!=[96,134,72,1,101,3,4,2,1] || !matches!(seq.0,[]|[5,0]) {
            return Err(bad("PSS certificate requires another hash"));
        }
        Ok(())
    }
    sha(Der(params.read(160)?))?;
    let mut outer = Der(params.read(161)?);
    let mut mgf = outer.seq()?;
    outer.end()?;
    if mgf.read(6)?!=[42,134,72,134,247,13,1,1,8] { return Err(bad("expected PSS MGF1")); }
    sha(mgf)?;
    if params.0.first()==Some(&162) {
        let mut n = Der(params.read(162)?);
        if !matches!(n.unsigned()?,[]|[0..=32]) { return Err(bad("PSS minimum salt exceeds 32 bytes")); }
        n.end()?;
    }
    if !params.0.is_empty() && params.read(163)?!=[2,1,1] { return Err(bad("PSS trailer field")); }
    params.end()
}

/// Extract the subject public key from a DER certificate. This does not
/// authenticate the certificate, establish trust, or check validity dates.
pub fn certificate_key(cert:&[u8]) -> R<PublicKey<'_>> {
    let mut bytes = Der(cert);
    let mut outer = bytes.seq()?;
    bytes.end()?;
    let mut tbs = outer.seq()?;
    outer.seq()?;
    outer.read(3)?;
    outer.end()?;
    if tbs.0.first()==Some(&160) { tbs.read(160)?; }
    tbs.read(2)?;
    for _ in 0..4 { tbs.seq()?; }
    let mut spki = tbs.seq()?;
    let mut id = spki.seq()?;
    let pk = spki.read(3)?.strip_prefix(&[0]).ok_or_else(|| bad("unaligned subject public key"))?;
    spki.end()?;
    match id.read(6)? {
        [43,101,112] if id.0.is_empty() && pk.len()==32 => Ok(PublicKey::Ed25519(pk)),
        [42,134,72,206,61,2,1] if id.read(6)?==[42,134,72,206,61,3,1,7] && id.0.is_empty() =>
            Ok(PublicKey::Es256(pk)),
        [42,134,72,134,247,13,1,1,kind @ (1|10)] => {
            if *kind==10 && !id.0.is_empty() { check_pss(id.seq()?)?; }
            if *kind==1 && id.0==[5,0] { id.read(5)?; }
            id.end()?;
            let mut raw = Der(pk);
            let mut rsa = raw.seq()?;
            raw.end()?;
            let modulus = rsa.unsigned()?;
            let exponent = rsa.unsigned()?;
            rsa.end()?;
            Ok(PublicKey::Ps256{modulus,exponent})
        },
        _ => Err(no("expected an Ed25519, P-256 or RSA signing certificate")),
    }
}

fn string(out:&mut Vec<u8>,bytes:&[u8]) {
    match bytes.len() {
        0..=23 => out.push(64+bytes.len() as u8),
        24..=255 => out.extend([88,bytes.len() as u8]),
        256..=65535 => { out.push(89); out.extend((bytes.len() as u16).to_be_bytes()); },
        _ => { out.push(90); out.extend((bytes.len() as u32).to_be_bytes()); },
    }
    out.extend(bytes);
}

#[derive(Debug)]
pub struct ClaimSignature {
    raw:Vec<u8>,protected:Cbor,unprotected:Cbor,signature:Vec<u8>,algorithm:i128,
}

impl ClaimSignature {
    pub fn read(bytes:&[u8]) -> R<Self> {
        Self::bounded(bytes,&mut 131072)
    }
    pub(super) fn bounded(bytes:&[u8],budget:&mut usize) -> R<Self> {
        use Cbor::*;
        let Tag(18,body) = Cbor::bounded(bytes,budget)? else { return Err(bad("expected tagged COSE_Sign1")); };
        let Array(fields) = *body else { return Err(bad("invalid COSE envelope")); };
        let Ok([Bytes(raw),unprotected @ Map(_),Simple(22),Bytes(signature)]) = <[_;4]>::try_from(fields)
            else { return Err(bad("expected COSE headers, detached payload and signature")); };
        let protected = Cbor::bounded(&raw,budget)?;
        let Some(Integer(alg)) = protected.lookup(&Integer(1)) else { return Err(bad("missing protected algorithm")); };
        let algorithm = *alg;
        let Map(ref extra) = unprotected else { return Err(bad("invalid unprotected headers")); };
        if extra.keys().any(|k| protected.lookup(k).is_some()) || extra.contains_key(&Integer(2)) {
            return Err(bad("duplicate COSE header or unprotected critical list"));
        }
        if let Some(critical) = protected.lookup(&Integer(2)) {
            let Array(keys) = critical else { return Err(bad("invalid COSE critical headers")); };
            if keys.is_empty() || keys.iter().any(|k| !matches!(k,Integer(1|33)) || protected.lookup(k).is_none()) {
                return Err(no("unknown or missing critical COSE header"));
            }
        }
        Ok(Self { raw,protected,unprotected,signature,algorithm })
    }
    pub fn algorithm(&self) -> i128 { self.algorithm }
    pub fn protected(&self) -> &Cbor { &self.protected }
    pub fn unprotected(&self) -> &Cbor { &self.unprotected }

    /// The first certificate supplies the claim signing key. Keep the
    /// remaining certificates for external trust and revocation checks.
    pub fn certificates(&self) -> R<Vec<&[u8]>> {
        let lookup = |key:&Cbor| self.protected.lookup(key).or_else(|| self.unprotected.lookup(key));
        let value = lookup(&Cbor::Integer(33)).or_else(|| lookup(&Cbor::Text("x5chain".into())));
        match value {
            Some(Cbor::Bytes(b)) if !b.is_empty() => Ok(vec![b]),
            Some(Cbor::Array(v)) if (1..=64).contains(&v.len()) =>
                v.iter().map(|item| item.bytes().filter(|p| !p.is_empty()).ok_or_else(|| bad("invalid x5chain entry"))).collect(),
            _ => Err(bad("missing or malformed x5chain")),
        }
    }
    /// Verify the signature on the original encoded claim. The result
    /// alone says nothing about signer trust or the asset binding.
    pub fn verify(&self,claim:&[u8]) -> R<bool> {
        let key = certificate_key(self.certificates()?[0])?;
        self.verify_with(key,claim)
    }
    pub fn verify_with(&self,key:PublicKey<'_>,claim:&[u8]) -> R<bool> {
        if claim.len()>LIMIT { return Err(no("oversized C2PA claim")); }
        if !matches!((key,self.algorithm),(PublicKey::Es256(_),-7)|(PublicKey::Ps256{..},-37)|(PublicKey::Ed25519(_),-8|-19)) {
            return Err(no("COSE algorithm and verification key do not match"));
        }
        let mut input = b"\x84\x6aSignature1".to_vec();
        string(&mut input,&self.raw);
        string(&mut input,&[]);
        string(&mut input,claim);
        Ok(verify_signature(key,&input,&self.signature))
    }
}
