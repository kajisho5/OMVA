use super::*;

fn boxed(id:&[u8;4],p:&[u8]) -> Vec<u8> {
    let mut v = (8+p.len() as u32).to_be_bytes().to_vec();
    v.extend(id);
    v.extend(p);
    v
}

fn movie(name:Option<&str>) -> Vec<u8> {
    let mut values = Vec::new();
    if let Some(name) = name {
        let mut v = vec![0,0,0,2,0,0,0,17];
        v.extend(name.encode_utf16().flat_map(u16::to_be_bytes));
        values.extend(boxed(b"data",&v));
    }
    values.extend(boxed(b"data",b"\0\0\0\x01\0\0\0\x19other"));
    let mut list = boxed(b"\xa9nam",&values);
    list.extend(boxed(b"test",b"unknown"));
    let udta = boxed(b"udta",&boxed(b"meta",&boxed(b"ilst",&list)));
    let mut addresses = vec![0,0,0,0,0,0,0,1];
    addresses.extend((udta.len() as u64+40).to_be_bytes());
    let mut moov = udta;
    moov.extend(boxed(b"co64",&addresses));
    let mut file = boxed(b"moov",&moov);
    file.extend(boxed(b"mdat",b"samples"));
    file
}

#[test]
fn locale_and_absolute_offsets() {
    let file = movie(Some("Title"));
    let m = MovieMetadata::read(&file).unwrap();
    assert_eq!(m.items()[0].locale,Some(17));
    let new = m.edit_title(0,Some("字幕 🐈")).unwrap();
    assert_eq!(new,movie(Some("字幕 🐈")));
    let n = MovieMetadata::read(&new).unwrap();
    assert!(matches!(&n.items()[0].value,MovieValue::Title(t) if t=="字幕 🐈"));
    assert_eq!(n.edit_title(0,None).unwrap(),movie(None));
}

fn segment(title:Option<&str>) -> Vec<u8> {
    let mut file = b"\x1aE\xdf\xa3\x80\x18\x53\x80\x67\xff\x15\x49\xa9\x66".to_vec();
    let mut body = b"\x4d\x80\x83abc".to_vec();
    if let Some(t) = title {
        body.extend([0x7b,0xa9,128+t.len() as u8]);
        body.extend(t.as_bytes());
    }
    file.extend([134+body.len() as u8,0xbf,0x84]);
    file.extend(crc32(&body).to_le_bytes());
    file.extend(body);
    file.extend(b"\x1f\x43\xb6\x75\xff\xe7\x81\x04");
    file
}

#[test]
fn crc_and_live_sizes() {
    assert_eq!(crc32(b"123456789"),0xcbf43926);
    let file = segment(Some("Title"));
    let m = MovieMetadata::read(&file).unwrap();
    assert_eq!(m.edit_title(0,Some("Test 2")).unwrap(),segment(Some("Test 2")));
    assert_eq!(m.edit_title(0,None).unwrap(),segment(None));
}

#[test]
fn damaged_files() {
    let gps = Exif::read(b"II*\0\x08\0\0\0\0\0\0\0\0\0").unwrap().set_coordinates(3123,-4280).unwrap();
    let mut jpeg = vec![255,216,255,225];
    jpeg.extend(((gps.len()+8) as u16).to_be_bytes());
    jpeg.extend(b"Exif\0\0");
    jpeg.extend(&gps);
    jpeg.extend([255,217]);
    let mut icc = vec![0;132];
    icc[..4].copy_from_slice(&132u32.to_be_bytes());
    icc[36..40].copy_from_slice(b"acsp");
    let icc = Icc::read(&icc).unwrap().edit(*b"cprt",Some(b"text\0\0\0\0copy\0")).unwrap();
    let id3 = Id3Tag::read(b"ID3\x04\0\0\0\0\0\0").unwrap().append("TIT2",&Id3Value::text(Encoding::Utf16Le,"é 字")).unwrap();
    let xml = br#"<x xmlns:a="urn:test"><a:y z="1">A&amp;B</a:y></x>"#;
    let brotli = vec![27,173,6,248,69,79,150,234,115,253,248,70,160,120,17,22,134,8,169,242,126,93,114,7,70,102,210,4];
    assert_eq!(compression::brotli(&brotli,2048).unwrap(),b"synthetic metadata ".repeat(90));
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind,p) in [(b"eXIf",&gps[..]),(b"IEND",&[])] {
        png.extend((p.len() as u32).to_be_bytes());
        png.extend(kind);
        png.extend(p);
        png.extend(crc32(&png[png.len()-p.len()-4..]).to_be_bytes());
    }
    let seeds = [movie(Some("Title")),segment(Some("Title")),id3,gps,jpeg,icc,xml.to_vec(),
        compression::zlib_store(xml),brotli,png,boxed(b"jumb",&boxed(b"jumd",b"c2pa\0\x11\0\x10\x80\0\0\xaa\x00\x38\x9bq\x03c2pa\0")),
        b"\xd2\x84\x43\xa1\x01\x26\xa0\xf6\x44code".to_vec(),b"RIFF\x10\0\0\0WEBPXMP \x04\0\0\0<x/>".to_vec(),
        b"\x30\x0b\x30\x09\x02\x01\x07\x30\0\x30\0\x30\0".to_vec()];
    let mut state = 9129087u32;
    let mut random = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state>>5) as usize
    };
    for i in 0..16384 {
        let mut file = seeds[i%seeds.len()].clone();
        for _ in 0..=random()%5 {
            let j = random()%file.len();
            file[j]^=1+(random()%255) as u8;
        }
        match random()%5 {
            0 => file.truncate(random()%file.len()),
            1 => file.extend((i as u32).to_be_bytes()),
            2 => file.splice(random()%file.len().., [255;9]).for_each(drop),
            _ => (),
        }
        let p = file.as_slice();
        if let Ok(t) = Id3Tag::read(p) { let _ = t.value(0); let _ = t.edit(0,None); }
        if let Ok(t) = Exif::read(p) { let _ = t.gps(); let _ = t.remove_gps(); }
        if let Ok(t) = Icc::read(p) { let _ = t.edit(*b"cprt",None); }
        if let Ok(t) = Xmp::read(p) { let _ = t.edit(0,None); }
        if let Ok(t) = ImageMetadata::read(p) { let _ = t.edit(0,None); }
        if let Ok(t) = MovieMetadata::read(p) { let _ = t.edit_title(0,Some("new")); let _ = t.edit_picture(0,None); }
        let _ = Manifest::read(p);
        let _ = manifest_stores(p);
        let _ = ClaimSignature::read(p);
        let _ = certificate_key(p);
        let _ = compression::inflate(p,65536);
        let _ = compression::brotli(p,65536);
    }
}
