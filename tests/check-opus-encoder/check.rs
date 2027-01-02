use omva::opus::{Coding,Decoder,PacketEncoder,RateControl,parse};
fn main() {
    let mut checked=0;
    for hz in [8000,12000,16000] {
        for channels in [1,2] {
            for bps in [64117,96749,128001,510000] {
                for control in [RateControl::Constant,RateControl::Variable] {
                    let mut encoder=PacketEncoder::new(hz,channels,bps,control,Coding::Auto).unwrap();
                    let mut decoder=Decoder::high_rejection();
                    let (mut time,mut bytes)=(0,0);
                    for ticks in [1,2,4,8,16,24,2,1,24,8,4,16] {
                        let pcm=vec![0;hz/400*ticks*channels];
                        let coded=encoder.encode(&pcm).unwrap();
                        let p=parse(&coded.packet).unwrap();
                        assert_eq!(p.stereo,channels==2);
                        assert_eq!(p.frames.len()*p.duration,ticks*120);
                        time+=ticks;
                        bytes+=coded.packet.len();
                        if control==RateControl::Constant {assert_eq!(bytes,bps*time/3200);}
                        else {assert!(bytes<=bps*time/3200);}
                        let a=decoder.decode(&coded.packet).unwrap();
                        assert_eq!((a.range,a.channels,a.samples.len()),(coded.range,channels,ticks*120*channels));
                        if ticks==2 {assert!(a.samples[120*channels..].iter().all(|&v| v==0));}
                        checked+=1;
                    }
                }
            }
        }
    }
    println!("{checked} packets");
    let mut a=PacketEncoder::new(16000,2,96127,RateControl::Constant,Coding::Silk).unwrap();
    let mut b=a.clone();
    for i in 0..2048 {
        let len=1+2*i;
        assert!(a.encode(&vec![i as i16;len]).is_err());
    }
    let signal=vec![801;640];
    assert_eq!(a.encode(&signal).unwrap().packet,b.encode(&signal).unwrap().packet);
    // Independent validation of an RFC 6716 code 3 padded silence packet.
    let mut e=PacketEncoder::new(16000,2,128000,RateControl::Constant,Coding::Celt).unwrap();
    let good=e.encode(&[0;80]).unwrap().packet;
    let valid=|bytes:&[u8]| bytes.len()==40 && bytes[0]==(20<<3)|7 && bytes[1]==65 &&
        bytes[2]==35 && bytes[3..5]==[255,254] && bytes[5..].iter().all(|&v|v==0);
    assert!(valid(&good));
    for (i,bit) in [(0,4),(0,8),(1,1),(2,1),(3,4),(39,128)] {
        let mut bad=good.clone();
        bad[i]^=bit;
        assert!(!valid(&bad));
    }
}
