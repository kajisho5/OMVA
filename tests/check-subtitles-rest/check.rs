use omva::subtitles_rest::{read,write,Cue,Encoding::*,Format::*};
fn main() {
    let base=3_661*90_000;
    let mut first=Cue::new(base+90,base+270_000,"<b>一</b>\n二");
    first.id="a".into();
    first.settings="line:30% position:72% align:start".into();
    let second=Cue::new(base+180_000,base+360_000,"三");
    let text="WEBVTT\r\n\r\na\r\n01:01:01.001 --> 01:01:04.000 line:30% position:72% align:start\r\n<b>一</b>\r\n二\r\n\r\n01:01:03.000 --> 01:01:05.000\r\n三\r\n";
    let cues=read(text.as_bytes(),WebVtt,Utf8).unwrap();
    assert_eq!(cues,[first,second]);
    for enc in [Utf8,Utf8Bom] {
        assert_eq!(read(&write(&cues,WebVtt,enc).unwrap(),WebVtt,enc).unwrap(),cues);
    }
    for (src,dst) in [("01:01:01","01:01:02"),(".001",".002"),("72%","27%"),
                      ("<b>","<i>"),("二","四"),("align:start","align:end")] {
        assert_ne!(read(text.replace(src,dst).as_bytes(),WebVtt,Utf8).unwrap(),cues);
    }
    for i in 0..2048 {
        let data=format!("WEBVTT\n\n00:00.000 --> 00:01.{:04}\nx",i);
        assert!(read(data.as_bytes(),WebVtt,Utf8).is_err());
    }
    assert_eq!(read(b"WEBVTT\n\n00:00.001 --> 00:02.000\nx",WebVtt,Utf8).unwrap(),[Cue::new(90,180000,"x")]);
    let mut count=0;
    for stamp in ["01","00:01","00:1.000","0:01.000","00:01.","00:01.1","00:01.12"] {
        let data=format!("WEBVTT\n\n{stamp} --> 00:03.000\nx");
        if read(data.as_bytes(),WebVtt,Utf8).is_ok() {
            println!("accepted invalid start {stamp:?}");
            count+=1;
        }
    }
    assert_eq!(count,0);
}
