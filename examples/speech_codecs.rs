use omva::speech_codecs::{Syntax::*,sbc_encode,sbc_decode};
fn main() {
    assert_eq!(G728.write(&[1023,0,0,1]).unwrap(),[255,192,0,0,1]);
    assert_eq!(Gsm.write(&[0;76]).unwrap()[0],208);
    assert_eq!(G729.read(&[255;10]).unwrap()[6],8191);
    assert!(G723(1).read(&[0;20]).is_err());
    for (fmt,n) in [(Lc3(20),160),(Ilbc20,304),(Ilbc30,400),(Amr{wide:false,mode:0,good:true},95),
        (Amr{wide:true,mode:8,good:true},477)] {
        let b = fmt.write(&vec![1;n]).unwrap();
        assert_eq!(fmt.read(&b).unwrap(),vec![1;n]);
        assert!(fmt.read(&b[1..]).is_err());
    }
    let mut p = [0;128];
    let mut b = sbc_encode(&p).unwrap();
    assert_eq!(&b[6..10],&[127,255,127,255]);
    assert_eq!(sbc_decode(&b).unwrap(),p);
    b[4]^=1;
    assert!(sbc_decode(&b).is_err());
    p[40]=16000;
    let data = sbc_encode(&p).unwrap();
    let y = sbc_decode(&data).unwrap();
    assert!((y[77] as i32-16000).abs()<100);
    if let Some(path) = std::env::args().nth(1) { std::fs::write(path,data).unwrap(); }
}
