use omva::lossless_sound::{Unit,WavPack,Framing};
fn main() {
    assert!(Framing::Tta.read(b"TTA1").is_err());
    assert!(Framing::Shorten.read(b"ajkg").is_err());
    let mut fields = [0;24];
    fields[..2].copy_from_slice(&[16,4]);
    let w = WavPack{fields,metadata:vec![(33,b"abc"),(0,&[0;512])]};
    let b = w.write().unwrap();
    assert_eq!(&b[32..42],&[97,2,97,98,99,0,128,0,1,0]);
    assert_eq!(WavPack::read(&b).unwrap(),w);
    for n in 0..b.len() { assert!(WavPack::read(&b[..n]).is_err()); }
    let mut bad = b;
    bad[33]=0;
    assert!(WavPack::read(&bad).is_err());
    let mut u = Unit{timing:0,major:None,streams:vec![(0,None,&[4,5])]};
    let mut x = u.write().unwrap();
    assert_eq!(x,[160,4,0,0,0,1,4,5]);
    assert_eq!(Unit::read(&x,1).unwrap(),u);
    x[3]^=1;
    assert!(Unit::read(&x,1).is_err());
    let mut sync = [0;28];
    sync[..4].copy_from_slice(&[248,114,111,186]);
    u.major=Some(&sync);
    u.streams.push((8,Some(7),&[6,7]));
    assert_eq!(Unit::read(&u.write().unwrap(),2).unwrap(),u);
}
