//! Appendix A raw stream, with big-endian length-prefixed access units.
use super::{Reader,bad,no,Picture,Metadata,R};

pub(super) const LIMIT:usize = 128<<20;

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct AccessUnit {
    pub group:u16,
    pub picture:Picture,
    pub metadata:Vec<Metadata>,
    pub include_info:bool,
}

fn push(out:&mut Vec<u8>,kind:u8,group:u16,data:&[u8]) -> R<()> {
    if group==65535 || (group==0 && kind<=64) { return Err(bad("invalid APV group")); }
    if out.len()+8+data.len()>LIMIT+4 { return Err(no("APV access unit exceeds 128 MiB")); }
    out.extend(((4+data.len()) as u32).to_be_bytes());
    out.push(kind);
    out.extend(group.to_be_bytes());
    out.push(0);
    out.extend(data);
    Ok(())
}

impl AccessUnit {
    pub fn encode(&self) -> R<Vec<u8>> {
        let frame = self.picture.encode()?;
        let mut out = vec![0;4];
        out.extend(b"aPv1");
        if self.include_info {
            let mut info = vec![0,1,1];
            info.extend(self.group.to_be_bytes());
            info.push(0);
            info.extend(&frame[..12]);
            info.push(0);
            push(&mut out,65,0,&info)?;
        }
        push(&mut out,1,self.group,&frame)?;
        let mut items = 0;
        for meta in &self.metadata {
            items+=meta.payloads.len();
            if items>65535 { return Err(bad("APV access unit metadata count exceeded")); }
            push(&mut out,66,meta.group,&meta.encode()?)?;
        }
        let len = (out.len()-4) as u32;
        out[..4].copy_from_slice(&len.to_be_bytes());
        Ok(out)
    }
}

/// Decode a raw access unit, returning the unconsumed stream. All seven
/// defined profiles require a primary frame (RFC 9924 section 9.3).
pub fn read_unit(stream:&[u8]) -> R<(AccessUnit,&[u8])> {
    let mut input = Reader::new(stream);
    let size = input.get(32)? as usize;
    if size>LIMIT { return Err(no("APV access unit exceeds 128 MiB")); }
    let mut unit = Reader::new(input.take(size)?);
    if unit.take(4)?!=b"aPv1" { return Err(bad("wrong APV raw signature")); }
    let mut primary = None;
    let mut metadata = Vec::new();
    let mut info = None;
    let mut items = 0;
    while unit.pos/8<size {
        let first = unit.pos==32;
        let len = unit.get(32)? as usize;
        let mut pbu = Reader::new(unit.take(len)?);
        let kind = pbu.get(8)?;
        let group = pbu.get(16)? as u16;
        if pbu.get(8)?!=0 { continue; }
        if group==65535 || (group==0 && kind<=64) { return Err(bad("invalid APV PBU group")); }
        let data = pbu.take(len-4)?;
        match kind {
            1 if primary.is_none() => primary = Some((group,data)),
            1 => return Err(bad("duplicate primary APV frame")),
            65 if first => {
                let mut header = Reader::new(data);
                if header.get(16)?!=1 || header.get(8)?!=1 { return Err(bad("incorrect APV information frame count or type")); }
                let g = header.get(16)? as u16;
                // RFC 9924 §§5.3.6 and 5.3.9. A nonzero reserved
                // octet makes this optional PBU opaque. Its group
                // and frame copy must not affect the primary frame.
                if header.get(8)?!=0 { continue; }
                let frame = header.take(12)?;
                if frame[11]!=0 || header.get(8)?!=0 { continue; }
                info = Some((g,frame));
                if data[header.pos/8..].iter().any(|&v| v!=255) { return Err(bad("invalid APV information filler")); }
            },
            65 => return Err(bad("APV information must precede other units")),
            66 => {
                let meta = Metadata::decode(group,data)?;
                items+=meta.payloads.len();
                if items>65535 { return Err(bad("APV access unit metadata count exceeded")); }
                metadata.push(meta);
            },
            67 if data.iter().all(|&v| v==255) => {},
            67 => return Err(bad("incorrect APV filler byte")),
            _ => return Err(bad("unexpected PBU outside the seven primary frame profiles")),
        }
    }
    let (group,data) = primary.ok_or_else(|| bad("missing primary APV frame"))?;
    if info.is_some_and(|(g,d)| g!=group || data.get(..12)!=Some(d)) {
        return Err(bad("APV access unit information disagrees with primary"));
    }
    let picture = Picture::decode(data)?;
    Ok((AccessUnit { group,picture,metadata,include_info:info.is_some() },&stream[4+size..]))
}

// RFC 9924 Table 4. Rows alternate integral levels and their .1 sublevels.
const LEVELS:[(u64,[u32;4]);14] = [
    (3041280,[8,11,15,23]),(6082560,[16,21,30,45]),
    (15667200,[39,54,76,114]),(31334400,[78,108,152,227]),
    (66846720,[114,159,222,333]),(133693440,[227,317,444,666]),
    (265420800,[455,637,892,1338]),(530841600,[910,1274,1784,2675]),
    (1061683200,[1820,2548,3567,5350]),(2123366400,[3639,5095,7133,10699]),
    (4777574400,[7278,10189,14265,21397]),(8493465600,[14556,20378,28529,42793]),
    (16986931200,[29111,40756,57058,85586]),(33973862400,[58222,81511,114115,171172]),
];

impl AccessUnit {
    /// Encode and check level and band for a constant-rate sequence of
    /// units this size. The Appendix A length prefix is excluded.
    pub fn encode_at_rate(&self,num:u32,den:u32) -> R<Vec<u8>> {
        if num==0 || den==0 { return Err(bad("invalid APV frame rate")); }
        let data = self.encode()?;
        let p = &self.picture;
        let i = 2*(p.level/30-1)+u8::from(p.level%30!=0);
        let (samples,mbps) = LEVELS[i as usize];
        let (n,d) = (u128::from(num),u128::from(den));
        if (p.width*p.height) as u128*n>u128::from(samples)*d ||
            (data.len()-4) as u128*8*n>u128::from(mbps[p.band as usize])*1_000_000*d {
            return Err(bad("APV sample or coded bit rate exceeds level and band"));
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Format,Payload,Color,Frame};

    fn fixture() -> AccessUnit {
        let fmt = Format::for_profile(33).unwrap();
        let picture = Picture::new(18,17,fmt,vec![vec![512;306],vec![500;153],vec![524;153]],12).unwrap();
        AccessUnit { group:2,picture,include_info:true,metadata:vec![Metadata { group:2,payloads:vec![
            Payload::Mastering { primaries:[[13250,34500],[7500,3000],[34000,16000]],white:[15635,16450],maximum:10000000,minimum:50 },
            Payload::Light { maximum:900,average:120 },
            Payload::Filler(3),
            Payload::Registered { country:255,extension:Some(0),data:vec![1,2,3] },
            Payload::User { uuid:[0,0,0,1,2,3,0x41,0,0x81,9,8,7,6,5,4,3],data:vec![97;510] },
            Payload::Undefined { kind:517,data:vec![11;255] },
        ] }] }
    }

    #[test]
    fn reserved_info_units_are_not_frame_descriptions() {
        let wire = fixture().encode().unwrap();
        let reference = read_unit(&wire).unwrap().0;
        // PBU header, AU entry, frame_info and AU trailer respectively.
        for index in [15,21,33,34] {
            let mut opaque = wire.clone();
            opaque[index] = 1;
            opaque[20] ^= 1;
            let (decoded,rest) = read_unit(&opaque).unwrap();
            assert!(!decoded.include_info && rest.is_empty());
            assert_eq!(decoded.picture.planes,reference.picture.planes);
            assert_eq!(decoded.metadata,reference.metadata);
        }
        // The group and frame description still bind when not reserved.
        for index in [20,22,23,25] {
            let mut broken = wire.clone();
            broken[index] ^= 1;
            assert!(read_unit(&broken).is_err());
        }
    }

    #[test]
    fn typed_payloads_and_rates() {
        let mut unit = fixture();
        unit.picture.level = 30;
        unit.picture.band = 0;
        unit.picture.color = Some(Color { primaries:9,transfer:16,matrix:9,full_range:true });
        unit.picture.repeat_sizes = false;
        let bytes = unit.encode_at_rate(30000,1001).unwrap();
        assert!(unit.encode_at_rate(10000,1).is_err());
        assert!(unit.encode_at_rate(1,0).is_err());
        let pair = bytes.repeat(2);
        let (parsed,rest) = read_unit(&pair).unwrap();
        assert_eq!(rest,bytes);
        assert_eq!(parsed.metadata,unit.metadata);
        assert_eq!(parsed.picture.color,unit.picture.color);
        assert_eq!(parsed.picture.planes,unit.picture.planes);
        assert_eq!(parsed.encode().unwrap(),bytes);
        unit.metadata[0].payloads.push(Payload::Filler(usize::MAX));
        assert!(unit.encode().is_err());
    }

    #[test]
    fn coefficient_orientation_and_clipping() {
        let mut f = Frame::neutral(256,128,0).unwrap();
        f.blocks[0][0][0] = 32;
        f.blocks[0][1][1] = 32;
        f.blocks[0][2][2] = -32;
        f.blocks[0][3][4] = 32;
        let planes = f.pixels().unwrap();
        let y = &planes[0];
        let wave = [526,524,520,515,509,504,500,498];
        for i in 0..8 {
            assert_eq!(&y[i*256..i*256+8],&[522;8]);
            assert_eq!(&y[i*256+8..i*256+16],&wave);
            assert_eq!(&y[(8+i)*256..(8+i)*256+8],&[wave[7-i];8]);
        }
        assert_eq!(&y[2056..2064],&[531,528,523,516,508,501,496,493]);
        let (decoded,_) = read_unit(&f.encode().unwrap()).unwrap();
        assert_eq!(decoded.picture.planes.as_slice(),planes);
    }

    #[test]
    fn damaged_units_and_inputs() {
        let mut au = fixture();
        let wire = au.encode().unwrap();
        for n in 0..wire.len() { assert!(read_unit(&wire[..n]).is_err()); }
        let mut state = 9924u32;
        for i in 0..4096 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut copy = wire.clone();
            let pos = state as usize%copy.len();
            copy[pos]^=1<<(i%8);
            if i%2==0 {
                copy.truncate(pos);
                if pos>=4 { copy[..4].copy_from_slice(&((pos-4) as u32).to_be_bytes()); }
            }
            if let Ok((decoded,_)) = read_unit(&copy) {
                assert!(decoded.picture.planes.iter().flatten().all(|&x| x<1<<decoded.picture.format.depth));
            }
        }
        for bad_size in [0,usize::MAX,15,1<<20] { assert!(au.picture.set_tiles(bad_size,8,12).is_err()); }
        au.picture.matrices = Some(vec![[0;64];3]);
        assert!(au.encode().is_err());
        au.picture.matrices = None;
        au.picture.tile_qps[0][1] = 64;
        assert!(au.encode().is_err());
        au.picture.width = usize::MAX;
        assert!(au.encode().is_err());
    }

    #[test]
    fn partial_tiles_and_depths() {
        for (profile,chroma,depth) in [(44,2,11),(66,2,12),(77,3,10),(88,4,11),(99,0,10)] {
            let format = Format { profile,chroma,depth };
            let planes = (0..format.components().unwrap()).map(|c| {
                vec![1<<(depth-1);258*131/format.divisor(c)]
            }).collect();
            let mut pic = Picture::new(258,131,format,planes,12).unwrap();
            pic.set_tiles(16,8,12).unwrap();
            for (i,q) in pic.tile_qps.iter_mut().flatten().enumerate() { *q = i as u8; }
            let au = AccessUnit { picture:pic,group:1,include_info:false,metadata:vec![] };
            assert_eq!(read_unit(&au.encode().unwrap()).unwrap().0,au);
        }
    }
}
