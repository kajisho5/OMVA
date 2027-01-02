mod primer;
pub(crate) mod pcm;
pub use pcm::write_pcm;

use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self,n:usize) -> R<&'a [u8]> {
        let (part,rest) = self.0.split_at_checked(n).ok_or_else(|| bad("truncated field or chunk payload"))?;
        self.0 = rest;
        Ok(part)
    }

    fn word<const N:usize>(&mut self) -> R<[u8;N]> {
        self.take(N)?.try_into().map_err(|_| bad("invalid field length"))
    }

    fn be32(&mut self) -> R<u32> { Ok(u32::from_be_bytes(self.word()?)) }
    fn be64(&mut self) -> R<u64> { Ok(u64::from_be_bytes(self.word()?)) }
    fn ber(&mut self) -> R<(usize,u8)> {
        let x = self.take(1)?[0];
        if x<128 { return Ok((usize::from(x),0)); }
        let count = x&127;
        if count==0 || count>8 { return Err(limit("MXF requires a definite BER length through 64 bits")); }
        let mut n = 0u64;
        for &v in self.take(usize::from(count))? { n = (n<<8)|u64::from(v); }
        Ok((usize::try_from(n).map_err(|_| limit("KLV length exceeds address space"))?,count))
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Pattern { Op1a, OpAtom }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Essence { Picture, Sound }

#[derive(Debug)]
pub struct Item<'a> {
    pub key:[u8;16],
    pub value:&'a [u8],
    pub offset:usize,
    width:u8,
}

impl Item<'_> {
    pub fn essence(&self) -> Option<Essence> {
        if self.key[..7]!=[6,14,43,52,1,2,1] || self.key[8..12]!=[13,1,3,1] { return None; }
        match self.key[12] {
            5|21=>Some(Essence::Picture),6|22=>Some(Essence::Sound),_=>None,
        }
    }

    fn partition(&self) -> bool {
        self.key[..7]==[6,14,43,52,2,5,1] && self.key[8..13]==[13,1,2,1,1] && matches!(self.key[13],2..=4)
    }
}

#[derive(Debug)]
pub struct File<'a> {
    pattern:Pattern,
    items:Vec<Item<'a>>,
}

impl<'a> File<'a> {
    pub fn pattern(&self) -> Pattern { self.pattern }
    pub fn items(&self) -> &[Item<'a>] { &self.items }

    /// Replace essence without invalidating partition and index offsets.
    /// Caller must supply the same codec, edit units and sample layout.
    pub fn replace(&mut self,index:usize,data:&'a [u8]) -> R<()> {
        let item = self.items.get_mut(index).ok_or_else(|| bad("unknown MXF item"))?;
        if item.essence().is_none() || item.value.len()!=data.len() {
            return Err(limit("only equal-size picture or sound replacements are supported"));
        }
        item.value = data;
        Ok(())
    }

    /// Re-encode every KLV, retaining the original BER widths so that
    /// opaque header metadata, filler and index segments stay in place.
    pub fn write(&self) -> R<Vec<u8>> {
        let mut out = Vec::new();
        for item in &self.items {
            if out.len()!=item.offset { return Err(bad("MXF layout changed")); }
            out.try_reserve(25+item.value.len()).map_err(|_| limit("MXF output allocation failed"))?;
            out.extend(item.key);
            if item.width==0 { out.push(item.value.len() as u8); }
            else {
                out.push(128|item.width);
                out.extend(&(item.value.len() as u64).to_be_bytes()[8-usize::from(item.width)..]);
            }
            out.extend(item.value);
        }
        Ok(out)
    }
}

fn pattern(ul:[u8;16]) -> R<Pattern> {
    if ul[..7]!=[6,14,43,52,4,1,1] || ul[8..12]!=[13,1,2,1] { return Err(bad("invalid operational pattern label")); }
    match ul[12..] {
        [1,1,0..=15,0]=>Ok(Pattern::Op1a),
        [16,0..=3,0,0]=>Ok(Pattern::OpAtom),
        _=>Err(limit("only OP1a and OPAtom are supported")),
    }
}

pub fn read(bytes:&[u8]) -> R<File<'_>> {
    let mut r = Reader(bytes);
    let mut items:Vec<Item<'_>> = vec![];
    let mut min_end = 0;
    let mut op = None;
    let mut previous = 0;
    let mut footer = None;
    let mut found_footer = false;
    let mut media = false;
    let mut body_sid = 0;
    while !r.0.is_empty() {
        let offset = bytes.len()-r.0.len();
        if items.len()>=1_000_000 { return Err(limit("MXF exceeds one million KLVs")); }
        let key:[u8;16] = r.word()?;
        if key[..4]!=[6,14,43,52] { return Err(limit("expected an SMPTE universal label without run-in")); }
        let (n,width) = r.ber()?;
        let item = Item { key,width,offset,value:r.take(n)? };
        if item.partition() {
            if (key[13]==2)!=(offset==0) || found_footer { return Err(bad("invalid MXF partition order")); }
            if !(1..=4).contains(&key[14]) || key[15]!=0 {
                return Err(bad("invalid MXF partition status or reserved byte"));
            }
            let mut p = Reader(item.value);
            p.take(8)?;
            if p.be64()?!=offset as u64 || p.be64()?!=previous { return Err(bad("inconsistent MXF partition offsets")); }
            previous = offset as u64;
            let target = p.be64()?;
            if target!=0 {
                if footer.is_some_and(|n| n!=target) { return Err(bad("conflicting footer offsets")); }
                footer = Some(target);
            }
            found_footer = key[13]==4;
            let header_size = p.be64()?;
            let index_size = p.be64()?;
            if (index_size==0)!=(p.be32()?==0) { return Err(bad("inconsistent partition index SID")); }
            if offset<min_end { return Err(bad("overlapping MXF partition data")); }
            min_end = (bytes.len()-r.0.len()).checked_add(
                header_size.checked_add(index_size).and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| bad("invalid partition sizes"))?
            ).filter(|&n| n<=bytes.len()).ok_or_else(|| bad("truncated partition metadata or index"))?;
            let body_offset = p.be64()?;
            body_sid = p.be32()?;
            // ST 377-1 sections 7.4.1 and 7.4.2 apply even without a RIP.
            if found_footer && (!matches!(key[14],2|4) || target!=offset as u64
                || body_offset!=0 || body_sid!=0) {
                return Err(bad("invalid MXF footer status, offset or body fields"));
            }
            let label = pattern(p.word()?)?;
            if op.is_some_and(|v| v!=label) { return Err(bad("operational pattern changed")); }
            op = Some(label);
            let count = p.be32()?;
            let size = p.be32()?;
            if size!=16 || u64::from(count)*16!=p.0.len() as u64 { return Err(bad("invalid essence container batch")); }
        } else if offset==0 { return Err(bad("MXF header partition required")); }
        if key[..7]==[6,14,43,52,2,5,1] && key[8..]==[13,1,2,1,1,17,1,0] {
            if !found_footer || !r.0.is_empty() || offset<min_end { return Err(bad("misplaced random index pack")); }
            let mut rip = Reader(item.value);
            for part in items.iter().filter(|p| p.partition()) {
                if rip.take(4)?!=&part.value[60..64] || rip.be64()?!=part.offset as u64 {
                    return Err(bad("random index entry disagrees with partition"));
                }
            }
            if rip.be32()? as usize!=bytes.len()-offset || !rip.0.is_empty() {
                return Err(bad("incorrect random index length"));
            }
        }
        if item.essence().is_some() {
            if body_sid==0 || offset<min_end {
                return Err(bad("MXF essence outside the declared body"));
            }
            media = true;
        }
        items.push(item);
    }
    if !found_footer || footer.is_some_and(|v| v!=previous) { return Err(bad("missing or misplaced footer")); }
    if !media { return Err(limit("no supported MXF picture or sound essence")); }
    Ok(File {pattern:op.ok_or_else(|| bad("missing operational pattern"))?,items})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lengths() {
        for (data,n) in [(&[127][..],127),(&[129,128],128),(&[131,0,1,0],256)] {
            assert_eq!(Reader(data).ber().unwrap().0,n);
        }
        for data in [&[128][..],&[130,1],&[255]] { assert!(Reader(data).ber().is_err()); }
    }

    #[test]
    fn labels() {
        let mut label = [6,14,43,52,4,1,1,1,13,1,2,1,1,1,9,0];
        assert_eq!(pattern(label).unwrap(),Pattern::Op1a);
        label[12..].copy_from_slice(&[16,3,0,0]);
        assert_eq!(pattern(label).unwrap(),Pattern::OpAtom);
        label[12] = 2;
        assert!(pattern(label).is_err());
    }
}
