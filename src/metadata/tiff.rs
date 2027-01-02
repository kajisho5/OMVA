//! CIPA DC-008 sections 4.5 and 4.6. All TIFF offsets are relative to
//! the byte order marker, even inside an Exif APP1 payload.
use super::{bad,no,R,LIMIT};
use std::collections::{BTreeMap,BTreeSet};
use std::ops::Range;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum IfdKind { Primary,Page,Exif,Gps,Interoperability,SubImage }

#[derive(Debug)]
pub struct Ifd<'a> {
    pub kind:IfdKind,pub fields:Vec<ExifField<'a>>,
    link:usize,range:Range<usize>,
}

#[derive(Debug,Clone,Copy,PartialEq)]
pub enum Scalar { Unsigned(u32),Signed(i32),Rational(u32,u32),SignedRational(i32,i32),Float(f32),Double(f64) }

#[derive(Debug)]
pub struct ExifField<'a> {
    pub tag:u16,pub format:u16,pub bytes:&'a [u8],
    order:Order,offset:usize,entry:usize,
}

#[derive(Debug,PartialEq)]
pub struct Gps {
    /// Signed degrees. The original DMS fractions are available through the IFD.
    pub latitude:f64,pub longitude:f64,pub altitude_metres:Option<f64>,
}

#[derive(Clone,Copy,Debug)]
struct Order(bool);
impl Order {
    fn u16(self,p:&[u8]) -> u16 {
        if self.0 { u16::from_le_bytes([p[0],p[1]]) } else { u16::from_be_bytes([p[0],p[1]]) }
    }
    fn u32(self,p:&[u8]) -> u32 {
        let bytes = [p[0],p[1],p[2],p[3]];
        if self.0 { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) }
    }
    fn short(self,v:u16) -> [u8;2] { if self.0 { v.to_le_bytes() } else { v.to_be_bytes() } }
    fn long(self,v:u32) -> [u8;4] { if self.0 { v.to_le_bytes() } else { v.to_be_bytes() } }
}

fn width(format:u16) -> R<usize> {
    match format {
        1|2|6|7 => Ok(1),
        3|8 => Ok(2),
        4|9|11|13 => Ok(4),
        5|10|12 => Ok(8),
        _ => Err(no("unknown TIFF field type")),
    }
}

impl ExifField<'_> {
    pub fn ascii(&self) -> R<&str> {
        if self.format!=2 || !self.bytes.is_ascii() || self.bytes.last()!=Some(&0) {
            return Err(bad("expected terminated Exif ASCII"));
        }
        std::str::from_utf8(&self.bytes[..self.bytes.len()-1]).map_err(|_| bad("invalid Exif text"))
    }
    pub fn count(&self) -> usize { self.bytes.len()/width(self.format).unwrap_or(1) }
    pub fn scalar(&self,index:usize) -> R<Scalar> {
        use Scalar::*;
        let w = width(self.format)?;
        if index>=self.bytes.len()/w { return Err(bad("Exif component index out of range")); }
        let p = &self.bytes[w*index..w*(index+1)];
        let o = self.order;
        Ok(match self.format {
            1|2|7 => Unsigned(u32::from(p[0])),
            3 => Unsigned(u32::from(o.u16(p))),
            4|13 => Unsigned(o.u32(p)),
            5 => Rational(o.u32(p),o.u32(&p[4..])),
            6 => Signed(i32::from(p[0] as i8)),
            8 => Signed(i32::from(o.u16(p) as i16)),
            9 => Signed(o.u32(p) as i32),
            10 => SignedRational(o.u32(p) as i32,o.u32(&p[4..]) as i32),
            11 => Float(f32::from_bits(o.u32(p))),
            12 => {
                let b = p.try_into().unwrap();
                Double(if o.0 { f64::from_le_bytes(b) } else { f64::from_be_bytes(b) })
            },
            _ => return Err(bad("invalid TIFF scalar")),
        })
    }
    fn fraction(&self,index:usize) -> R<f64> {
        match self.scalar(index)? {
            Scalar::Rational(n,d) if d!=0 => Ok(f64::from(n)/f64::from(d)),
            _ => Err(bad("invalid GPS fraction")),
        }
    }
}
impl<'a> Ifd<'a> {
    pub fn field(&self,tag:u16) -> Option<&ExifField<'a>> { self.fields.iter().find(|f| f.tag==tag) }
    fn required(&self,tag:u16) -> R<&ExifField<'a>> {
        self.field(tag).ok_or_else(|| bad("missing GPS component"))
    }
}

pub struct Exif<'a> {
    prefix:&'a [u8],tiff:&'a [u8],order:Order,ifds:Vec<Ifd<'a>>,
}

fn pointer(tag:u16) -> Option<IfdKind> {
    Some(match tag {
        0x8769 => IfdKind::Exif,0x8825 => IfdKind::Gps,0xa005 => IfdKind::Interoperability,
        0x014a => IfdKind::SubImage,_ => return None,
    })
}

impl<'a> Exif<'a> {
    /// Read a classic TIFF file, detached Exif payload or TIFF header.
    pub fn read(data:&'a [u8]) -> R<Self> {
        let (prefix,tiff) = data.split_at(if data.starts_with(b"Exif\0\0") { 6 } else { 0 });
        if tiff.len()<8 || tiff.len()>u32::MAX as usize { return Err(bad("invalid classic TIFF size")); }
        let order = match &tiff[..4] {
            b"II*\0" => Order(true),b"MM\0*" => Order(false),_ => return Err(bad("missing TIFF byte order and magic")),
        };
        let mut ifds = Vec::new();
        let mut pending = vec![(IfdKind::Primary,4)];
        let mut seen = BTreeSet::new();
        let mut regions = vec![(0,8,true)];
        let mut total = 0usize;
        while let Some((kind,link)) = pending.pop() {
            let pos = order.u32(&tiff[link..]) as usize;
            if pos<8 || pos>tiff.len()-2 || !seen.insert(pos) { return Err(bad("cyclic or invalid IFD pointer")); }
            let count = usize::from(order.u16(&tiff[pos..]));
            total+=count;
            if total>65536 || ifds.len()>=256 { return Err(no("too many TIFF entries or directories")); }
            let end = pos.checked_add(6+12*count).filter(|&n| n<=tiff.len()).ok_or_else(|| bad("truncated TIFF directory"))?;
            regions.push((pos,end,true));
            if order.u32(&tiff[end-4..])!=0 { pending.push((IfdKind::Page,end-4)); }
            let mut fields = Vec::new();
            let mut ids = BTreeSet::new();
            for i in 0..count {
                let entry = pos+2+12*i;
                let p = &tiff[entry..entry+12];
                let tag = order.u16(p);
                if !ids.insert(tag) { return Err(bad("duplicate tag in TIFF directory")); }
                let format = order.u16(&p[2..]);
                let n = order.u32(&p[4..]) as usize;
                let bytes = n.checked_mul(width(format)?).ok_or_else(|| bad("TIFF count overflow"))?;
                let offset = if bytes<=4 { entry+8 } else { order.u32(&p[8..]) as usize };
                let stop = offset.checked_add(bytes).filter(|&v| v<=tiff.len()).ok_or_else(|| bad("TIFF value outside file"))?;
                if bytes>4 { regions.push((offset,stop,false)); }
                if let Some(k) = pointer(tag) {
                    if !matches!(format,4|13) || n==0 || (tag!=330 && n!=1) || n>256 || pending.len()+n>256 {
                        return Err(bad("invalid TIFF subdirectory reference"));
                    }
                    for j in (0..n).rev() { pending.push((k,offset+4*j)); }
                }
                fields.push(ExifField { tag,format,order,bytes:&tiff[offset..stop],offset,entry });
            }
            ifds.push(Ifd { kind,fields,link,range:pos..end });
        }
        regions.sort_unstable();
        for pair in regions.windows(2) {
            let (a,b) = (pair[0],pair[1]);
            if a.1>b.0 && (a!=b || a.2) { return Err(bad("overlapping TIFF values or directories")); }
        }
        Ok(Self { prefix,tiff,order,ifds })
    }
    pub fn directories(&self) -> &[Ifd<'a>] { &self.ifds }
    pub fn little_endian(&self) -> bool { self.order.0 }
    pub fn gps(&self) -> R<Option<Gps>> {
        let Some(d) = self.ifds.iter().find(|d| d.kind==IfdKind::Gps) else { return Ok(None); };
        if (1..=4).all(|i| d.field(i).is_none()) { return Ok(None); }
        let angle = |tag,max,plus,minus| {
            let v = d.required(tag)?;
            if v.count()!=3 { return Err(bad("expected three GPS fractions")); }
            let (m,s) = (v.fraction(1)?,v.fraction(2)?);
            let x = v.fraction(0)?+m/60.+s/3600.;
            if x>max || m>=60. || s>=60. { return Err(bad("GPS coordinate out of range")); }
            match d.required(tag-1)?.ascii()? {
                a if a==plus => Ok(x),a if a==minus => Ok(-x),_ => Err(bad("invalid GPS hemisphere")),
            }
        };
        let altitude_metres = if let Some(f) = d.field(6) {
            let x = f.fraction(0)?;
            Some(match d.field(5).map(|a| a.bytes) {
                None|Some([0]) => x,Some([1]) => -x,_ => return Err(bad("invalid GPS altitude reference")),
            })
        } else { None };
        Ok(Some(Gps { latitude:angle(2,90.,"N","S")?,longitude:angle(4,180.,"E","W")?,altitude_metres }))
    }

    fn finish(&self,mut bytes:Vec<u8>) -> R<Vec<u8>> {
        if !self.prefix.is_empty() { bytes.splice(..0,self.prefix.iter().copied()); }
        Exif::read(&bytes)?;
        Ok(bytes)
    }

    /// Replace, add or remove a tag. Component bytes use this TIFF's
    /// byte order. All unedited external data, including maker notes,
    /// stays at the original offset. No other field is reserialized.
    pub fn edit(&self,directory:usize,tag:u16,value:Option<(u16,&[u8])>) -> R<Vec<u8>> {
        let d = self.ifds.get(directory).ok_or_else(|| bad("unknown TIFF directory"))?;
        if pointer(tag).is_some() { return Err(bad("directory pointers are structural")); }
        let old = d.field(tag);
        if old.is_none() && value.is_none() { return Err(bad("TIFF tag absent")); }
        let mut out = self.tiff.to_vec();
        if let Some(f) = old {
            // Do not clear a value shared by a second field.
            if f.bytes.len()>4 && self.ifds.iter().flat_map(|x| &x.fields)
                .all(|g| g.entry==f.entry || g.offset!=f.offset) {
                out[f.offset..f.offset+f.bytes.len()].fill(0);
            }
        }
        let order = self.order;
        if let Some((format,p)) = value {
            let w = width(format)?;
            if p.is_empty() || p.len()>LIMIT || p.len()%w!=0 || (format==2 && (!p.is_ascii() || p.last()!=Some(&0))) {
                return Err(bad("invalid TIFF component bytes"));
            }
            let mut record = [0;12];
            record[..2].copy_from_slice(&order.short(tag));
            record[2..4].copy_from_slice(&order.short(format));
            record[4..8].copy_from_slice(&order.long((p.len()/w) as u32));
            if p.len()<=4 { record[8..8+p.len()].copy_from_slice(p); }
            else {
                let index = append(&mut out,p)?;
                record[8..].copy_from_slice(&order.long(index));
            }
            if let Some(f) = old { out[f.entry..f.entry+12].copy_from_slice(&record); }
            else { self.insert(d,&mut out,tag,record)?; }
        } else if let Some(f) = old {
            let pos = d.range.start;
            out.copy_within(f.entry+12..d.range.end,f.entry);
            out[d.range.end-12..d.range.end].fill(0);
            out[pos..pos+2].copy_from_slice(&order.short((d.fields.len()-1) as u16));
        }
        self.finish(out)
    }

    fn insert(&self,d:&Ifd<'_>,out:&mut Vec<u8>,tag:u16,record:[u8;12]) -> R<()> {
        let n = u16::try_from(d.fields.len()+1).map_err(|_| no("too many TIFF fields"))?;
        let mut entries = BTreeMap::new();
        for f in &d.fields { entries.insert(f.tag,&self.tiff[f.entry..f.entry+12]); }
        entries.insert(tag,&record);
        let mut table = self.order.short(n).to_vec();
        for bytes in entries.values() { table.extend_from_slice(bytes); }
        table.extend(&self.tiff[d.range.end-4..d.range.end]);
        let index = append(out,&table)?;
        out[d.link..d.link+4].copy_from_slice(&self.order.long(index));
        out[d.range.clone()].fill(0);
        Ok(())
    }

    /// Remove GPS directories and clear their unshared out-of-line data.
    /// Other location information, e.g. in XMP, is a separate field.
    pub fn remove_gps(&self) -> R<Vec<u8>> {
        let mut out = self.tiff.to_vec();
        let keep:BTreeSet<_> = self.ifds.iter().filter(|d| d.kind!=IfdKind::Gps)
            .flat_map(|d| d.fields.iter().map(|f| f.offset)).collect();
        for d in &self.ifds {
            if d.kind==IfdKind::Gps {
                if d.fields.iter().any(|f| pointer(f.tag).is_some()) || self.order.u32(&self.tiff[d.range.end-4..])!=0 {
                    return Err(bad("unexpected subdirectory below GPS IFD"));
                }
                for f in &d.fields {
                    if f.bytes.len()>4 && !keep.contains(&f.offset) { out[f.offset..f.offset+f.bytes.len()].fill(0); }
                }
                out[d.range.clone()].fill(0);
            } else if let Some(f) = d.field(0x8825) {
                out.copy_within(f.entry+12..d.range.end,f.entry);
                out[d.range.end-12..d.range.end].fill(0);
                let pos = d.range.start;
                out[pos..pos+2].copy_from_slice(&self.order.short((d.fields.len()-1) as u16));
            }
        }
        self.finish(out)
    }

    /// Use integer microdegrees so no floating-point rounding is needed
    /// to write DMS rationals. Existing altitude and time fields survive.
    pub fn set_coordinates(&self,latitude:i32,longitude:i32) -> R<Vec<u8>> {
        if latitude.unsigned_abs()>90_000_000 || longitude.unsigned_abs()>180_000_000 { return Err(bad("GPS degrees out of range")); }
        let order = self.order;
        let mut file = if self.ifds.iter().any(|d| d.kind==IfdKind::Gps) {
            [self.prefix,self.tiff].concat()
        } else {
            let mut out = self.tiff.to_vec();
            let mut record = [0;12];
            record[..2].copy_from_slice(&order.short(0x8825));
            record[2..4].copy_from_slice(&order.short(4));
            record[4..8].copy_from_slice(&order.long(1));
            let index = append(&mut out,&[0;6])?;
            record[8..].copy_from_slice(&order.long(index));
            self.insert(&self.ifds[0],&mut out,0x8825,record)?;
            self.finish(out)?
        };
        let update = |data:&[u8],tag,format,p:&[u8]| {
            let tagset = Exif::read(data)?;
            let index = tagset.ifds.iter().position(|d| d.kind==IfdKind::Gps).ok_or_else(|| bad("lost GPS directory"))?;
            tagset.edit(index,tag,Some((format,p)))
        };
        if !self.ifds.iter().any(|d| d.kind==IfdKind::Gps && d.field(0).is_some()) {
            file = update(&file,0,1,&[2,3,0,0])?;
        }
        for (tag,v,plus,minus) in [(1,latitude,b'N',b'S'),(3,longitude,b'E',b'W')] {
            let u = v.unsigned_abs();
            let minutes = (u%1_000_000)*60;
            let mut data = Vec::new();
            for n in [u/1_000_000,1,minutes/1_000_000,1,(minutes%1_000_000)*60,1_000_000] { data.extend(order.long(n)); }
            file = update(&file,tag,2,&[if v<0 { minus } else { plus },0])?;
            file = update(&file,tag+1,5,&data)?;
        }
        Ok(file)
    }
}

fn append(out:&mut Vec<u8>,p:&[u8]) -> R<u32> {
    if out.len()%2==1 { out.push(0); }
    let index = u32::try_from(out.len()).map_err(|_| bad("classic TIFF offset overflow"))?;
    if p.len()>u32::MAX as usize-out.len() { return Err(bad("classic TIFF size overflow")); }
    out.extend(p);
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gps_does_not_replace_existing_fields() {
        for le in [false,true] {
            let o = Order(le);
            let mut data = b"Exif\0\0".to_vec();
            data.extend(if le { b"II" } else { b"MM" });
            data.extend(o.short(42));
            data.extend(o.long(8));
            data.extend([0;6]);
            let file = Exif::read(&data).unwrap().edit(0,270,Some((2,b"Original\0"))).unwrap();
            let file = Exif::read(&file).unwrap().set_coordinates(-12123456,170999999).unwrap();
            let meta = Exif::read(&file).unwrap();
            let pos = meta.gps().unwrap().unwrap();
            assert!((pos.latitude+12.123456).abs()<1e-10 && (pos.longitude-170.999999).abs()<1e-10);
            let dir = meta.directories().iter().position(|d| d.kind==IfdKind::Gps).unwrap();
            let degrees = meta.directories()[dir].field(2).unwrap().bytes;
            let changed = meta.edit(0,270,Some((2,b"B\0"))).unwrap();
            let meta = Exif::read(&changed).unwrap();
            assert_eq!(meta.directories()[dir].field(2).unwrap().bytes,degrees);
            let clean = meta.remove_gps().unwrap();
            assert!(!clean.windows(degrees.len()).any(|w| w==degrees));
            let meta = Exif::read(&clean).unwrap();
            assert_eq!(meta.gps().unwrap(),None);
            assert_eq!(meta.directories()[0].field(270).unwrap().ascii().unwrap(),"B");
            let deleted = meta.edit(0,270,None).unwrap();
            assert!(Exif::read(&deleted).unwrap().directories()[0].fields.is_empty());
        }
    }
}
