use super::*;

pub(super) fn write(image:&Image) -> Vec<u8> {
    let mut b = b"II*\0\x08\0\0\0".to_vec();
    let (w,h) = (image.width as u32,image.height as u32);
    let fields:[(u16,u16,u32,u32);12] = [
        (256,4,1,w),(257,4,1,h),(258,3,3,158),(259,3,1,1),(262,3,1,2),(273,4,1,180),
        (277,3,1,3),(278,4,1,h),(279,4,1,3*w*h),(282,5,1,164),(283,5,1,172),(296,3,1,2),
    ];
    b.extend(12u16.to_le_bytes());
    for (tag,t,n,value) in fields {
        b.extend(tag.to_le_bytes());
        b.extend(t.to_le_bytes());
        b.extend(n.to_le_bytes());
        b.extend(value.to_le_bytes());
    }
    b.extend([0;4]);
    b.extend([8,0,8,0,8,0]);
    for _ in 0..2 {
        b.extend(72u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
    }
    for &p in &image.pixels { b.extend(&byte(p)[..3]); }
    b
}

pub(super) fn read(b:&[u8]) -> R<Image> {
    let mut r = Reader(b);
    let le = match r.take(2)? { b"II"=>true,b"MM"=>false,_=>return Err(bad("TIFF byte order")) };
    let short = |b| if le {u16::from_le_bytes(b)} else {u16::from_be_bytes(b)};
    let long = |b| if le {u32::from_le_bytes(b)} else {u32::from_be_bytes(b)};
    if short(r.word()?)!=42 { return Err(limit("expected classic TIFF")); }
    let offset = |i:u32| b.get(i as usize..).ok_or_else(|| bad("TIFF offset past end"));
    let mut dir = Reader(offset(long(r.word()?))?);
    let entries = short(dir.word()?);
    let mut fields = std::collections::BTreeMap::new();
    for _ in 0..entries {
        let tag = short(dir.word()?);
        let t = short(dir.word()?);
        let n = long(dir.word()?);
        let v = dir.word()?;
        if !matches!(tag,256..=259|262|266|273|274|277..=279|284|317|339) { continue; }
        if !matches!(t,3|4) { return Err(limit("unexpected TIFF field type")); }
        let value = if n==1 && !matches!(tag,258|339) {
            if t==3 { u32::from(short([v[0],v[1]])) } else { long(v) }
        } else if matches!(tag,258|339) && n==3 && t==3 {
            let mut x = Reader(offset(long(v))?);
            let value = short(x.word()?);
            if short(x.word()?)!=value || short(x.word()?)!=value { return Err(limit("mixed TIFF component types")); }
            u32::from(value)
        } else { return Err(limit("only single-strip TIFF is supported")); };
        if fields.insert(tag,value as usize).is_some() { return Err(bad("repeated TIFF field")); }
    }
    if long(dir.word()?)!=0 { return Err(limit("multi-image TIFF")); }
    let field = |t| fields.get(&t).copied().unwrap_or(0);
    let (width,height) = (field(256),field(257));
    let n = count(width,height)?;
    if field(258)!=8 || field(262)!=2 || field(277)!=3 || field(273)==0 ||
        [259,266,274,284,317,339].iter().any(|t| fields.get(t).is_some_and(|&x| x!=1)) {
        return Err(limit("expected top-left uncompressed chunky RGB8 TIFF"));
    }
    if field(279)!=3*n || fields.get(&278).is_some_and(|&x| x<height) { return Err(bad("TIFF strip size mismatch")); }
    let data = Reader(offset(field(273) as u32)?).take(3*n)?;
    let pixels = data.chunks_exact(3).map(|p| rgba([p[0],p[1],p[2],255])).collect();
    Ok(Image {width,height,pixels})
}

#[test]
fn rgb_field_counts_and_fill_order() {
    let image = Image {width:1,height:1,pixels:vec![rgba([1,2,4,255])]};
    let bytes = write(&image);
    for tag in [258u16,339] {
        let mut data = bytes.clone();
        let pos = if tag==258 {34} else {142};
        data[pos..pos+2].copy_from_slice(&tag.to_le_bytes());
        data[pos+4] = 1;
        data[pos+8] = if tag==258 {8} else {1};
        assert!(read(&data).is_err());
    }
    // Insert a FillOrder field in place of the optional resolution unit.
    let mut data = bytes;
    data[142..144].copy_from_slice(&266u16.to_le_bytes());
    data[70..154].rotate_right(12);
    assert!(read(&data).is_err());
    data[78] = 1;
    assert_eq!(read(&data).unwrap(),image);
}
