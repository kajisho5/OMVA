use omva::metadata::{Id3,exif,edit_exif,xmp,rating,icc,edit_icc,c2pa_hints,Hint,preserve_manifest};
fn main() {
    let tag = Id3{title:Some("Example"),cover:Some(("image/png",&[5;140]))};
    let b = tag.write().unwrap();
    assert_eq!(&b[6..10],&[0,0,1,53]);
    assert_eq!(Id3::read(&b).unwrap(),tag);
    for i in 0..b.len() { assert!(Id3::read(&b[..i]).is_err()); }
    let t = b"II*\0\x08\0\0\0\x01\0\x3b\x01\x02\0\x04\0\0\0Ann\0\0\0\0\0";
    assert_eq!(exif(t,315).unwrap(),"Ann");
    assert_eq!(exif(&edit_exif(t,315,"Bob").unwrap(),315).unwrap(),"Bob");
    assert!(edit_exif(t,315,"Anna").is_err());
    for n in -1..=5 { assert_eq!(rating(&xmp(n).unwrap()).unwrap(),n); }
    assert!(xmp(6).is_err());
    let mut profile = vec![0;176];
    profile[3]=176;
    profile[8]=4;
    profile[36..40].copy_from_slice(b"acsp");
    profile[131]=1;
    profile[132..136].copy_from_slice(b"desc");
    profile[139]=144;
    profile[143]=32;
    profile[144..148].copy_from_slice(b"mluc");
    profile[155]=1;
    profile[159]=12;
    profile[160..164].copy_from_slice(b"enUS");
    profile[167]=4;
    profile[171]=28;
    profile[172..].copy_from_slice(&[0,65,0,66]);
    assert_eq!(icc(&profile).unwrap(),"AB");
    let new = edit_icc(&profile,"CD").unwrap();
    assert_eq!(&new[..172],&profile[..172]);
    assert_eq!(&new[172..],&[0,67,0,68]);
    profile[139]=128;
    assert!(icc(&profile).is_err());
    let uuid = b"c2pa\0\x11\0\x10\x80\0\0\xaa\0\x38\x9b\x71";
    assert_eq!(c2pa_hints(uuid).unwrap(),[(0,Hint::Store)]);
    assert!(preserve_manifest(uuid,&[]).is_err());
}
