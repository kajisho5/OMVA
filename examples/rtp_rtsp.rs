use omva::rtp_rtsp::{Rtp,Media::*,Control,report,parse_report};
fn main() {
    let h = Rtp{pt:96,seq:65535,timestamp:7,source:42,marker:true};
    for (m,p) in [(Avc,vec![101;45]),(Hevc,vec![38;45]),(Aac,vec![7,8]),(Opus,vec![248,255,254]),(Ts,vec![71;188])] {
        let mut packets = m.send(h,&p,if m==Ts {200} else {24}).unwrap();
        assert_eq!(&packets[0][2..4],&[255,255]);
        if m==Avc { assert_eq!(&packets[0][12..14],&[124,133]); }
        if m==Aac { assert_eq!(&packets[0][12..16],&[0,16,0,16]); }
        packets.reverse();
        assert_eq!(m.receive(65535,&packets).unwrap(),(h,p));
        if packets.len()>2 {
            let mut gap = packets.clone();
            gap.remove(1);
            assert!(m.receive(65535,&gap).is_err());
            packets.push(packets[1].clone());
            assert!(m.receive(65535,&packets).is_err());
        }
        let s = m.sdp(5004).unwrap();
        assert_eq!(omva::rtp_rtsp::Media::parse_sdp(&s).unwrap(),(m,5004));
        let msg = Control{line:"RTSP/1.0 200 OK",seq:1,body:&s};
        assert_eq!(Control::read(&msg.write().unwrap()).unwrap(),msg);
    }
    let b = report(42,"x@y").unwrap();
    assert_eq!(b[11],3);
    assert_eq!(parse_report(&b).unwrap(),(42,"x@y"));
    assert!(parse_report(&b[..19]).is_err());
    assert!(Control::read("OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n").is_ok());
}
