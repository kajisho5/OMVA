use super::*;
use std::io::{Read,Write};
use std::net::{TcpListener,TcpStream};

const H:Rtp = Rtp { pt:96,seq:65535,timestamp:72,source:33,marker:true };

#[test]
fn sequence_loss_and_reports() {
    let mut rx = Receiver::new(Opus,96,48000,Some(65535),8,1000).unwrap();
    let pkt = |seq| Rtp { seq,..H }.write(&[seq as u8]).unwrap();
    assert!(rx.push(&pkt(0),0).unwrap().is_empty());
    assert!(rx.push(&pkt(0),1).unwrap().is_empty());
    let got = rx.push(&pkt(65535),100).unwrap();
    assert_eq!(got.len(),2);
    assert_eq!(got[0].data,[255]);
    assert_eq!(got[1].data,[0]);
    assert_eq!((rx.stats().reordered,rx.stats().duplicates),(1,1));
    let rr = rx.receiver_report(12,"local",101).unwrap();
    assert!(matches!(parse_rtcp(&rr).unwrap()[0],Feedback::Reception { lost:-1,highest:65536,.. }));
    assert!(rx.push(&pkt(3),200).unwrap().is_empty());
    assert!(rx.drain(1199,false).unwrap().is_empty());
    assert_eq!(rx.drain(1200,false).unwrap()[0].data,[3]);
    assert_eq!(rx.stats().missing,2);
    let sr = sender_report(33,"remote",0xabcdef1122334455,77,22,100).unwrap();
    assert!(matches!(rx.feedback(&sr,2000).unwrap()[0],Feedback::Sender { timestamp:77,packets:22,octets:100,.. }));
    let report = rx.receiver_report(12,"local",502000).unwrap();
    assert!(matches!(parse_rtcp(&report).unwrap()[0],Feedback::Reception {
        highest:65539,lost:1,fraction:170,lsr:0xef112233,delay:32768,.. }));
    assert!(rx.push(&pkt(1),503000).unwrap().is_empty());
    assert_eq!(rx.stats().late,1);
    let mut jitter = Receiver::new(Opus,96,48000,None,4,1000).unwrap();
    jitter.push(&pkt(1),0).unwrap();
    jitter.push(&pkt(2),1000).unwrap();
    assert_eq!(jitter.stats().jitter,3);
}

#[test]
fn extensions_and_aggregation() {
    let mut p = H.write(&[120,0,2,103,5,0,1,104]).unwrap();
    p[0] = 0xb1;
    p.splice(12..12,[1,2,3,4,0xbe,0xde,0,1,0,0,0,0]);
    p.extend([0,2]);
    let mut rx = Receiver::new(Avc,96,90000,None,8,500).unwrap();
    let got = rx.push(&p,0).unwrap();
    assert_eq!(got[0],Unit { timestamp:72,marker:false,data:vec![103,5] });
    assert_eq!(got[1],Unit { timestamp:72,marker:true,data:vec![104] });
    let mut rx = Receiver::new(Hevc,96,90000,None,8,500).unwrap();
    let got = rx.push(&H.write(&[96,1,0,2,64,1,0,2,66,1]).unwrap(),0).unwrap();
    assert_eq!(got[1].data,[66,1]);
    let mut rx = Receiver::new(Aac,96,44100,None,8,500).unwrap();
    let got = rx.push(&H.write(&[0,32,0,16,0,8,41,42,43]).unwrap(),0).unwrap();
    assert_eq!(got[0].data,[41,42]);
    assert_eq!(got[1].timestamp,1096);
    assert_eq!(got[1].data,[43]);
}

#[test]
fn fragmented_units_and_recovery() {
    for (media,data) in [(Avc,vec![101;300]),(Hevc,vec![38;300]),(Aac,vec![1;300]),(Ts,vec![71;188*5])] {
        let packets = media.send(H,&data,if media==Ts {400} else {56}).unwrap();
        let (head,decoded) = media.receive(65535,&packets).unwrap();
        assert_eq!((head,decoded),(H,data.clone()));
        let mut rx = Receiver::new(media,96,90000,Some(H.seq),64,10000).unwrap();
        let mut out = Vec::new();
        for packet in packets.iter().rev() { out.extend(rx.push(packet,1).unwrap()); }
        assert_eq!(out.into_iter().flat_map(|u| u.data).collect::<Vec<_>>(),data);
        if media==Ts { continue; }
        let mut rx = Receiver::new(media,96,90000,None,8,100).unwrap();
        for (i,p) in packets.iter().enumerate() {
            if i!=1 { assert!(rx.push(p,1).unwrap().is_empty()); }
        }
        assert!(rx.drain(150,true).unwrap().is_empty());
        assert_eq!(rx.stats().missing,1);
        let head = Rtp { seq:H.seq.wrapping_add(packets.len() as u16),timestamp:123,..H };
        let p = media.send(head,&data,1200).unwrap();
        assert_eq!(rx.push(&p[0],200).unwrap()[0].data,data);
    }
}

#[test]
fn sdp_and_partial_message() {
    let list = [Avc,Hevc,Aac,Opus,Ts].into_iter().enumerate().map(|(i,m)| Track::new(m,96+i as u8)).collect::<Vec<_>>();
    let sdp = describe(&list).unwrap();
    assert_eq!(tracks(&sdp).unwrap(),list);
    let mut msg = format!("ANNOUNCE rtsp://127.0.0.1/demo RTSP/1.0\r\nCSeq: 3\r\nContent-Length: {}\r\n\r\n{sdp}",sdp.len()).into_bytes();
    for n in 0..msg.len() { assert!(parse_frame(&msg[..n]).unwrap().is_none()); }
    msg.extend(b"$\x02\0\x03abc");
    let (Frame::Message(m),n) = parse_frame(&msg).unwrap().unwrap() else { panic!() };
    assert_eq!(m.body,sdp);
    assert!(matches!(parse_frame(&msg[n..]).unwrap(),Some((Frame::Packet(2,p),7)) if p==b"abc"));
    assert!(parse_frame(b"OPTIONS * RTSP/1.0\r\nCSeq: 2\r\ncseq: 3\r\n\r\n").is_err());
    assert!(Transport::parse("RTP/AVP;client_port=1-2").is_err());
    assert!(Transport::parse("RTP/AVP/TCP;interleaved=250-256").is_err());
}

#[test]
fn playback_state_and_pause() {
    use std::time::Duration;
    let listener = TcpListener::bind(("127.0.0.1",0)).unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut session = Session::new(listener.accept().unwrap().0,vec![Track::new(Opus,96)],None,42).unwrap();
    let id = "Session: 000000000000002a\r\n";
    let mut seq = 0;
    let mut request = |session:&mut Session,verb:&str,extra:&str,expected:&str| {
        seq+=1;
        let text = format!("{verb} rtsp://127.0.0.1/demo/trackID=96 RTSP/1.0\r\nCSeq: {seq}\r\n{extra}\r\n");
        peer.write_all(text.as_bytes()).unwrap();
        session.poll(seq,0).unwrap();
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            peer.read_exact(&mut b).unwrap();
            answer.push(b[0]);
        }
        assert!(String::from_utf8(answer).unwrap().starts_with(&format!("RTSP/1.0 {expected}")));
    };
    request(&mut session,"PLAY","","455");
    request(&mut session,"SETUP","Transport: RTP/AVP/TCP;unicast;interleaved=4-5\r\n","200");
    request(&mut session,"PLAY","Session: bad\r\n","454");
    request(&mut session,"PLAY",id,"200");
    assert_eq!(session.state(),State::Playing);
    request(&mut session,"PAUSE",id,"200");
    assert_eq!(session.state(),State::Ready);
    assert!(session.send(0,&Unit { timestamp:42,marker:true,data:vec![1] }).is_err());
    request(&mut session,"PLAY",id,"200");
    assert_eq!(session.state(),State::Playing);
    request(&mut session,"TEARDOWN",id,"200");
    assert_eq!(session.state(),State::Closed);
}

#[test]
fn damaged_datagrams_and_control() {
    let mut seed = 91u32;
    let scripts = [describe(&[Track::new(Avc,96),Track::new(Opus,97)]).unwrap().into_bytes(),
        b"SETUP rtsp://127.0.0.1/t RTSP/1.0\r\nCSeq: 2\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n\r\n".to_vec(),
        sender_report(33,"sender",1,2,3,4).unwrap(),H.write(&[24,0,2,103,5,0,1,104]).unwrap()];
    for script in scripts {
        for i in 0..2048 {
            let mut p = script.clone();
            for _ in 0..=i%4 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let pos = seed as usize%p.len();
                p[pos]^=1+(seed>>25) as u8;
            }
            if i%5==0 { p.truncate(seed as usize%p.len()); }
            let _ = parse_frame(&p);
            let _ = parse_rtcp(&p);
            let _ = tracks(&String::from_utf8_lossy(&p));
            let mut rx = Receiver::new([Avc,Hevc,Aac,Opus,Ts][i%5],96,90000,None,32,1000).unwrap();
            let _ = rx.push(&p,i as u64);
            let _ = rx.drain(50000,true);
        }
    }
}

#[test]
fn authentication_and_replay() {
    let mut auth = Auth::new(Scheme::Digest,"unit","sample","0123456789abcdef").unwrap();
    let url = "rtsp://127.0.0.1/demo";
    let proof = r#"Digest username="unit", realm="OMVA", nonce="0123456789abcdef", uri="rtsp://127.0.0.1/demo", qop=auth, nc=00000001, cnonce="xyz", response="019a513ac0de5b3725de2ed3ee9c3e53""#;
    assert!(!auth.verify("SETUP",url,proof));
    assert!(!auth.verify("PLAY","*",proof));
    assert!(auth.verify("PLAY",url,proof));
    assert!(!auth.verify("PLAY",url,proof));
    let mut auth = Auth::new(Scheme::Basic,"unit","sample","").unwrap();
    assert!(auth.verify("PLAY",url,"Basic dW5pdDpzYW1wbGU="));
    assert!(!auth.verify("PLAY",url,"Basic dW5pdDpzYW1wbGY="));
}

#[test]
fn sampling_clock_is_independent_of_packet_order() {
    let listener = TcpListener::bind(("127.0.0.1",0)).unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    peer.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    let mut session = Session::new(listener.accept().unwrap().0,vec![Track::new(Avc,96)],None,33).unwrap();
    session.set_origin(0,700).unwrap();
    peer.write_all(b"SETUP rtsp://127.0.0.1/t/trackID=96 RTSP/1.0\r\nCSeq: 1\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n\r\nPLAY rtsp://127.0.0.1/t RTSP/1.0\r\nCSeq: 2\r\nSession: 0000000000000021\r\n\r\n").unwrap();
    for _ in 0..10 {
        session.poll(0,2<<32).unwrap();
        if session.state()==State::Playing { break; }
    }
    for timestamp in [700,15100,4300] {
        session.send(0,&Unit { timestamp,marker:true,data:vec![101,1] }).unwrap();
    }
    assert_eq!(session.sent(0),Some((3,6)));
    session.poll(5_000_000,7<<32).unwrap();
    let mut data = Vec::new();
    for index in 0..7 {
        loop {
            if let Some((frame,len)) = parse_frame(&data).unwrap() {
                data.drain(..len);
                if let Frame::Packet(1,p) = frame {
                    if index==2 {
                        assert!(matches!(parse_rtcp(&p).unwrap()[0],Feedback::Sender { timestamp:700,packets:0,octets:0,.. }));
                        break;
                    }
                    assert_eq!(index,6);
                    assert!(matches!(parse_rtcp(&p).unwrap()[0],Feedback::Sender { timestamp:450700,packets:3,octets:6,.. }));
                    return;
                }
                break;
            }
            let mut buf = [0;1024];
            let n = peer.read(&mut buf).unwrap();
            assert_ne!(n,0);
            data.extend(&buf[..n]);
        }
    }
    panic!("missing sender report");
}

#[test]
fn aggregate_header_must_describe_its_contents() {
    let receive = |media,data:&[u8]| {
        let mut rx = Receiver::new(media,96,90000,None,8,500).unwrap();
        let units = rx.push(&H.write(data).unwrap(),0).unwrap();
        (units.len(),rx.stats().discarded)
    };
    // Layer 33 with TID 1 and layer 2 with TID 5. The two minima
    // come from different NALs, in either order.
    let mut ap = [96,17,0,2,65,9,0,2,66,21];
    for _ in 0..2 {
        assert_eq!(receive(Hevc,&ap),(2,0));
        ap[2..].rotate_left(4);
    }
    assert_eq!(receive(Hevc,&[96,1,0,2,64,1]),(0,1));
    for b in [1,16,18,21] {
        ap[1] = b;
        assert_eq!(receive(Hevc,&ap),(0,1));
    }
    assert_eq!(receive(Hevc,&[97,9,0,2,65,9,0,2,67,17]),(2,0));
    assert_eq!(receive(Hevc,&[96,9,0,2,65,9,0,2,67,17]),(0,1));
    for b in [24,56,88,248] {
        assert_eq!(receive(Avc,&[b,0,1,39,0,1,104]),(0,1));
    }
    assert_eq!(receive(Avc,&[120,0,1,39,0,1,104]),(2,0));
}
