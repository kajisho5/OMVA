//! NAL framing, bit reading and SEI message boundaries (§§7.2–4).

use super::*;

pub(super) struct Reader<'a>(BitReader<'a>);

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self { Self(BitReader::new(data)) }
    pub fn pos(&self) -> usize { self.0.position() }
    pub fn left(&self) -> usize { self.0.remaining() }

    pub fn u(&mut self, n: u32) -> R<u32> {
        check(n <= 32,"VVC field wider than 32 bits")?;
        self.0.read(n).map_err(|_| bad(&format!("truncated VVC field at bit {}",self.pos())))
    }

    pub fn flag(&mut self) -> R<bool> { Ok(self.u(1)? != 0) }

    pub fn skip(&mut self, n: usize) -> R<()> {
        self.0.skip(n).map_err(|_| bad(&format!("short VVC payload at bit {}",self.pos())))
    }

    pub fn ue(&mut self, max: u32) -> R<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            check(zeros <= 31,"oversized VVC Exp-Golomb prefix")?;
        }
        let n = (1u32 << zeros)-1+self.u(zeros)?;
        if n > max { return Err(bad(&format!("VVC value {n} above {max} at bit {}",self.pos()))); }
        Ok(n)
    }

    pub fn se(&mut self, lo: i32, hi: i32) -> R<i32> {
        let v = self.ue(u32::MAX)?;
        let n = if v&1 != 0 { (v/2+1) as i32 } else { -((v/2) as i32) };
        if !(lo..=hi).contains(&n) { return Err(bad(&format!("VVC signed value {n} at bit {}",self.pos()))); }
        Ok(n)
    }

    pub fn align(&mut self) -> R<()> {
        let n = (8-self.pos()%8)%8;
        check(self.u(n as u32)? == 0,"nonzero VVC alignment bits")
    }

    pub fn end(&mut self) -> R<()> {
        check(self.flag()?,"missing VVC RBSP stop bit")?;
        self.align()?;
        check(self.left() == 0,"extra bytes at end of VVC RBSP")
    }

    pub fn part(&mut self, n: usize) -> R<Self> {
        self.0.part(n).map(Self).map_err(|_| bad("short VVC substream"))
    }

    pub fn extension(&mut self) -> R<()> {
        if self.flag()? { self.tail() } else { self.end() }
    }

    pub fn tail(&mut self) -> R<()> {
        // Unspecified extension bits end at the least significant
        // set bit of the last byte, which must still be present.
        self.skip(self.left().saturating_sub(8))?;
        let n = self.left() as u32;
        let tail = self.u(n)?;
        check(tail != 0,"missing VVC extension stop bit")
    }
}

pub(super) struct Nal {
    pub kind: u8,
    pub layer: u8,
    pub tid: u8,
    pub data: Vec<u8>,
    pub escapes: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Messages {
    pub hash: Option<Vec<u8>>,
    pub bottom: Option<bool>,
}

impl Nal {
    pub fn read(unit: &[u8]) -> R<Option<Self>> {
        let &[a,b,ref rest @ ..] = unit else { return Err(bad("short VVC NAL header")); };
        check(a&128 == 0,"VVC forbidden_zero_bit set")?;
        let (kind,layer) = (b >> 3,a&63);
        // §7.4.2.2 requires discarding future header and type values.
        if a&64 != 0 || layer > 55 || matches!(kind,4..=6|11|26..) { return Ok(None); }
        check(b&7 != 0,"zero VVC nuh_temporal_id_plus1")?;
        let tid = (b&7)-1;
        check(tid == 0 || !matches!(kind,7..=15|21|22),"nonzero VVC temporal id on a base NAL unit")?;
        check(unit.last() != Some(&0),"zero final VVC NAL byte")?;
        check(rest.is_empty() == matches!(kind,21|22),"unexpected size of VVC NAL payload")?;
        let mut data = Vec::with_capacity(rest.len());
        let mut escapes = Vec::new();
        let mut zeros = 0;
        for (i,&byte) in rest.iter().enumerate() {
            if zeros == 2 {
                check(byte >= 3,"unescaped VVC start code in payload")?;
                if byte == 3 {
                    check(rest.get(i+1).is_none_or(|&v| v <= 3),"unnecessary VVC emulation prevention byte")?;
                    escapes.push(i);
                    zeros = 0;
                    continue;
                }
            }
            data.push(byte);
            zeros = if byte == 0 { zeros+1 } else { 0 };
        }
        Ok(Some(Self { kind,layer,tid,data,escapes }))
    }

    pub fn bits(&self) -> Reader<'_> { Reader::new(&self.data) }

    // H.274 §8.8. Preserve component order and the hash type. The
    // comparison uses reconstructed samples before output cropping.
    pub fn sei(&self) -> R<Messages> {
        fn number(data: &mut &[u8]) -> R<usize> {
            let mut sum = 0usize;
            loop {
                let (&v,tail) = data.split_first().ok_or_else(|| bad("short VVC SEI header"))?;
                *data = tail;
                sum = sum.checked_add(v as usize).ok_or_else(|| bad("VVC SEI size overflow"))?;
                if v != 255 { return Ok(sum); }
            }
        }
        let mut data = self.data.as_slice();
        let mut out = Messages::default();
        while data.len() > 1 {
            let kind = number(&mut data)?;
            let size = number(&mut data)?;
            check(size < data.len(),"short VVC SEI payload")?;
            let (body,tail) = data.split_at(size);
            data = tail;
            if kind == 168 {
                let mut b = Reader::new(body);
                if b.flag()? {
                    out.bottom = Some(b.flag()?);
                    if b.flag()? { b.skip(1)?; }
                } else {
                    if b.flag()? { b.skip(1)?; }
                    b.skip(8)?;
                }
                b.skip(3)?;
                if b.left() != 0 { b.tail()?; }
            }
            if kind == 132 {
                check(self.kind == 24 && size >= 2,"misplaced or short VVC picture hash")?;
                let components = if body[1]&128 != 0 { 1 } else { 3 };
                let bytes = match body[0] { 0 => 16,1 => 2,2 => 4,_ => continue };
                check(size == 2+bytes*components,"wrong VVC picture hash length")?;
                check(out.hash.is_none(),"duplicate VVC picture hash")?;
                out.hash = Some(body.to_vec());
            }
        }
        check(data == [128],"missing VVC SEI trailing bits")?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_codes_and_stop() {
        let mut r = Reader::new(&[0b10100110,0b01000011]);
        for v in [0,1,-1,2] { assert_eq!(r.se(-2,2).unwrap(),v); }
        assert!(r.end().is_err());
        assert!(Reader::new(&[0;5]).ue(42).is_err());
        assert!(Reader::new(&[0x80]).end().is_ok());
        assert!(Reader::new(&[0xc0]).end().is_err());
    }

    #[test]
    fn escapes_and_layer_ids() {
        let n = Nal::read(&[55,1,0,0,3,0,0,3,3,128]).unwrap().unwrap();
        assert_eq!((n.layer,n.tid,n.kind),(55,0,0));
        assert_eq!(n.data,[0,0,0,0,3,128]);
        assert_eq!(n.escapes,[2,5]);
        for a in [56,63,64] { assert!(Nal::read(&[a,1,8]).unwrap().is_none()); }
        for data in [&[128,1,2][..],&[0,0,2],&[0,58,8],&[0,1,0,0,3,4],&[0,1,0,0,2],&[0,1,0]] {
            assert!(Nal::read(data).is_err());
        }
    }

    #[test]
    fn distinguish_field_locations() {
        for (byte,bottom) in [(0x82,false),(0xc2,true)] {
            let n = Nal::read(&[0,185,168,1,byte,128]).unwrap().unwrap();
            assert_eq!(n.sei().unwrap().bottom,Some(bottom));
        }
    }

    #[test]
    fn single_component_crc() {
        let mut n = Nal::read(&[0,193,132,4,1,128,20,25,128]).unwrap().unwrap();
        assert_eq!(n.sei().unwrap().hash.unwrap(),[1,128,20,25]);
        n.data[3] = 0;
        assert!(n.sei().is_err());
    }
}
