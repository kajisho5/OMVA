use omva::hls_dash::{Hls,Dash,cuts,fragment};
fn main() {
    let h = Hls{init:"init.mp4".into(),segments:vec![(2001,"1.m4s".into()),(50,"2.m4s".into())]};
    let text = h.write().unwrap();
    assert!(text.contains("TARGETDURATION:3\n"));
    assert_eq!(Hls::read(&text).unwrap(),h);
    assert!(Hls::read(&text.replace("1.m4s","../x")).is_err());
    let d = Dash{duration_ms:5300,segment_ms:2000,width:640,height:480,codecs:"avc1.640828".into(),bandwidth:900000};
    let xml = d.write().unwrap();
    assert!(xml.contains("PT5.300S"));
    assert_eq!(Dash::read(&xml).unwrap(),d);
    assert!(Dash::read(&xml.replace("static","dynamic")).is_err());
    assert_eq!(cuts(&[(40,true),(40,false),(40,true),(40,true)],60).unwrap(),[0,2,4]);
    let b = fragment([b"\0\0\0\x10mfhd\0\0\0\0\0\0\0\x01",b"\0\0\0\x10tfhd\0\0\0\0\0\0\0\x01",
        b"\0\0\0\x10tfdt\0\0\0\0\0\0\0\0"],&[(40,b"abc")]).unwrap();
    assert_eq!(&b[80..84],&[0,0,0,100]);
    assert_eq!(&b[96..],b"mdatabc");
}
