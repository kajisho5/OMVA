// Compile with the #254 library. RTMP 1.0 §5.3 and draft-sharabayko-srt-01 §3.
use omva::rtmp_srt::{Chunks,Event,Packet,Data};

fn basic(id:u32, more:bool) -> Vec<u8> {
    let prefix = if more { 192 } else { 0 };
    if id < 64 { vec![prefix+id as u8] }
    else if id < 320 { vec![prefix,(id-64) as u8] }
    else { vec![prefix+1,(id-64) as u8,((id-64)>>8) as u8] }
}

#[test]
fn two_chunk_boundaries_and_srt_fields() {
    for i in 0..512u32 {
        let channel = [3,63,64,319,320,65599][i as usize%6];
        let timestamp = [0,0xfffffe,0xffffff,0x1000000,u32::MAX][i as usize%5];
        let payload:Vec<_> = (0..129+i%196).map(|x| (x+i) as u8).collect();
        let event = Event { channel,timestamp,stream:0x01020304,kind:9,payload:payload.clone() };
        let n = payload.len();
        let mut expected = basic(channel,false);
        let t = timestamp.min(0xffffff);
        expected.extend([(t>>16) as u8,(t>>8) as u8,t as u8,0,(n>>8) as u8,n as u8,9,4,3,2,1]);
        for (j,b) in payload.chunks(128).enumerate() {
            if j!=0 { expected.extend(basic(channel,true)); }
            if timestamp>=0xffffff { expected.extend(timestamp.to_be_bytes()); }
            expected.extend(b);
        }
        let mut actual = Vec::new();
        event.write(&mut actual,128).unwrap();
        assert_eq!(actual,expected);
        let mut input = expected.as_slice();
        let mut reader = Chunks::default();
        while !input.is_empty() {
            let value = reader.read(&mut input).unwrap();
            if input.is_empty() { assert_eq!(value.as_ref(),Some(&event)); }
            else { assert!(value.is_none()); }
        }
        assert_eq!(reader.received(),expected.len() as u64);
        let packet = Packet::Single(Data { sequence:i,message:i+1,timestamp,destination:0x10203040,
            ordered:i&1!=0,retransmitted:i&2!=0,payload:payload.clone() });
        let flags = [0xc0,0xe0,0xc4,0xe4][i as usize%4];
        let mut wire = vec![0,0,(i>>8) as u8,i as u8,flags,0,((i+1)>>8) as u8,(i+1) as u8];
        wire.extend(timestamp.to_be_bytes());
        wire.extend([16,32,48,64]);
        wire.extend(payload);
        assert_eq!(packet.encode().unwrap(),wire);
        assert_eq!(Packet::decode(&wire).unwrap(),packet);
        for end in [42,99] {
            assert!(Chunks::default().read(&mut &expected[..end]).is_err());
        }
        assert!(Packet::decode(&wire[..15]).is_err());
        assert!(Packet::decode(&wire[..16]).is_err());
    }
}
