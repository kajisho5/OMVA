use super::*;
use Format::*;
use Encoding::*;

fn roundtrip(cues:&[Cue],f:Format,e:Encoding) {
    let bytes=write(cues,f,e).unwrap_or_else(|err| panic!("{f:?} {e:?} {err:?}"));
    assert_eq!(read(&bytes,f,e).unwrap(),cues);
}
#[test]
fn unicode() {
    let t=3661*CLOCK;
    for f in [Srt,WebVtt,Mpl2,JacoSub,Pjs,SubViewer2,MpSub,RealText,SubViewer1,VPlayer,AqTitle(25)] {
        let mut cues=[Cue::new(t,t+3*CLOCK,"海と空\n二行目"),Cue::new(t+CLOCK,t+4*CLOCK,"月と星🌙")];
        if matches!(f,SubViewer1|VPlayer|AqTitle(_)) {
            assert!(write(&cues,f,Utf8).is_err());
            cues[1].start=t+3*CLOCK;
        }
        for enc in [Utf8,Utf8Bom,Utf16Le,Utf16Be] {
            if f==WebVtt && matches!(enc,Utf16Le|Utf16Be) { continue; }
            roundtrip(&cues,f,enc);
        }
        assert!(write(&cues,f,Latin1).is_err());
    }
    roundtrip(&[Cue::new(t,t+CLOCK,"éö")],Srt,Latin1);
}
#[test]
fn externally_spelled() {
    let v="WEBVTT\n\nlabel\n01:02:03.004 --> 01:03:00.007 line:10% position:30% align:start\n<b>海</b>\n<c.red>空</c>\n\n";
    let c=read(v.as_bytes(),WebVtt,Utf8).unwrap();
    assert_eq!(c[0].id,"label");
    assert_eq!(c[0].start,3723004*90);
    assert_eq!(c[0].settings,"line:10% position:30% align:start");
    assert_eq!(write(&c,WebVtt,Utf8).unwrap(),v.as_bytes());
    for (f,line) in [(Pjs,"11,  23, \"a|b\""),(Mpl2,"[11][23]a|b"),(JacoSub,"#T100\n@110 @230 JL a\\nb"),
        (SubViewer2,"00:00:01.10,00:00:02.30\na[br]b"),(MpSub,"FORMAT=TIME\n\n1.1 1.2\na\nb"),
        (Srt,"00:00:01,100 --> 00:00:02,300\na\nb")] {
        assert_eq!(read(line.as_bytes(),f,Utf8).unwrap(),[Cue::new(99000,207000,"a\nb")]);
    }
}
#[test]
fn stl_blocks() {
    let t=3661*CLOCK;
    let long = format!("{}\n{}","A".repeat(80),"B".repeat(80));
    for fps in [25,30] {
        let cues=[Cue::new(t+ticks(7,fps).unwrap(),t+2*CLOCK,&long),Cue::new(t+CLOCK,t+4*CLOCK,"B")];
        roundtrip(&cues,EbuStl(fps),Native);
        let b=write(&cues,EbuStl(fps),Native).unwrap();
        assert_eq!(&b[238..248],b"0000300002");
        assert_eq!(&b[1029..1033],[1,1,1,7]);
        assert_eq!(b[1027],0);
        assert_eq!(b[1155],255);
        assert_eq!(b[1120],0x8a);
        assert_eq!(b[1279],0x8f);
        for n in 0..b.len() { assert!(read(&b[..n],EbuStl(fps),Native).is_err()); }
    }
    assert!(write(&[Cue::new(0,CLOCK,"海")],EbuStl(25),Native).is_err());
}
#[test]
fn reject_loss() {
    let c=Cue::new(1,90001,"hi");
    for f in [Srt,WebVtt,Pjs,Mpl2,VPlayer,SubViewer2] { assert!(write(std::slice::from_ref(&c),f,Utf8).is_err()); }
    assert!(write(&[Cue::new(0,CLOCK,"a|b")],Mpl2,Utf8).is_err());
    assert!(read(b"[0][18446744073709551615]hi",Mpl2,Utf8).is_err());
    assert!(read(b"xxx",Mcc,Native).is_err());
    assert!(read(&[255,254,0,216],Srt,Utf16Le).is_err());
}
#[test]
fn malformed() {
    let mut seed=23u32;
    for _ in 0..2048 {
        let mut data=vec![];
        for _ in 0..(seed%193)+1 {
            seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
            data.push((seed>>24) as u8);
        }
        for f in [Srt,WebVtt,Mpl2,JacoSub,Pjs,SubViewer1,SubViewer2,VPlayer,AqTitle(0),RealText,MpSub] {
            let _=read(&data,f,Latin1);
        }
    }
}

#[test]
fn webvtt_clock_fields_and_comments() {
    for start in ["01","00:01","00:1.000","0:01.000","00:01.","00:01.1","00:01.12","0:00:01.000"] {
        let data=format!("WEBVTT\n\n{start} --> 00:03.000\nx");
        assert!(read(data.as_bytes(),WebVtt,Utf8).is_err(),"{start}");
    }
    for id in ["NOTE comment","NOTE\tcomment"] {
        let data=format!("WEBVTT\n\n{id}\n00:00.000 --> 00:01.000\nx");
        assert!(read(data.as_bytes(),WebVtt,Utf8).is_err(),"{id}");
    }
    let short=b"WEBVTT\n\n00:00.001 --> 00:02.000\nx";
    assert_eq!(read(short,WebVtt,Utf8).unwrap(),[Cue::new(90,180000,"x")]);
}
