use omva::rtmp_srt::{Data,Message,Packet,handshake};
use std::net::{TcpListener,TcpStream,UdpSocket};
use std::time::Duration;
fn main() {
    let limit = Some(Duration::from_secs(3));
    let m = Message{channel:4,timestamp:256,kind:9,stream:1,payload:vec![77;257]};
    let mut b = Vec::new();
    m.send(&mut b).unwrap();
    assert_eq!(&b[..12],&[4,0,1,0,0,1,1,9,1,0,0,0]);
    assert_eq!(b[140],196);
    b[140]=0;
    assert!(Message::receive(&mut &b[..]).is_err());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut c = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut s,_) = listener.accept().unwrap();
    for sock in [&s,&c] {
        sock.set_read_timeout(limit).unwrap();
        sock.set_write_timeout(limit).unwrap();
    }
    let server = std::thread::spawn(move || {
        handshake(&mut s,false,&[2;1528],|| 3).unwrap();
        Message::receive(&mut s).unwrap().send(&mut s).unwrap();
    });
    handshake(&mut c,true,&[1;1528],|| 4).unwrap();
    m.send(&mut c).unwrap();
    assert_eq!(Message::receive(&mut c).unwrap(),m);
    server.join().unwrap();
    let a = UdpSocket::bind("127.0.0.1:0").unwrap();
    let z = UdpSocket::bind("127.0.0.1:0").unwrap();
    for (l,r) in [(&a,&z),(&z,&a)] {
        l.connect(r.local_addr().unwrap()).unwrap();
        l.set_read_timeout(limit).unwrap();
    }
    let d = Packet::Single(Data{sequence:7,message:1,timestamp:3,destination:10,
        retransmitted:false,ordered:false,payload:vec![1,2,3]});
    let mut bytes = d.encode().unwrap();
    assert_eq!(bytes[4],192);
    bytes[4]|=8;
    assert!(Packet::decode(&bytes).is_err());
    d.send(&a).unwrap();
    assert_eq!(Packet::receive(&z,10).unwrap(),d);
    let ack = Packet::LightAck{next:8,timestamp:4,destination:12};
    ack.send(&z).unwrap();
    assert_eq!(Packet::receive(&a,12).unwrap(),ack);
}
