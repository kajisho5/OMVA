use omva::raw_video::{Format::*,Hap,Y4m};
fn main() {
    for (fmt,bytes) in [(Uyvy,vec![5,1,7,2,6,3,8,4]),(Yuy2,vec![1,5,2,7,3,6,4,8]),
        (Nv12,vec![1,2,3,4,5,7]),(P010,vec![64,0,128,0,192,0,0,1,64,1,192,1])] {
        let n = if matches!(fmt,Nv12|P010) {1} else {2};
        let input = [&[1,2,3,4][..],&[5,6][..n],&[7,8][..n]];
        assert_eq!(fmt.pack(2,2,input).unwrap(),bytes);
        assert_eq!(fmt.unpack(2,2,&bytes).unwrap(),input.map(Vec::from));
        assert!(fmt.unpack(2,2,&bytes[1..]).is_err());
    }
    for (f,x) in [(R210,0x3ff00000u32),(R10k,0xffc00000)] {
        assert_eq!(f.pack(1,1,[&[1023],&[0],&[0]]).unwrap(),x.to_be_bytes());
        assert_eq!(f.unpack(1,1,&x.to_be_bytes()).unwrap()[0],[1023]);
    }
    let mut v = V210.pack(2,1,[&[2,4],&[1],&[3]]).unwrap();
    assert_eq!(v.len(),128);
    assert_eq!(v[..8],[1,8,48,0,4,0,0,0]);
    assert_eq!(V210.unpack(2,1,&v).unwrap()[0],[2,4]);
    v[127]=1;
    assert!(V210.unpack(2,1,&v).is_err());
    let y = Y4m{width:3,height:1,fps:(25,1),chroma:420};
    let frames = [&[0;7][..],&[1;7][..]];
    let data = y.write(&frames).unwrap();
    assert_eq!(Y4m::read(&data).unwrap(),(y,frames.to_vec()));
    assert!(Y4m::read(&data[..data.len()-1]).is_err());
    let hap = Hap{kind:0xab,texture:&[0;8]};
    let packet = hap.write(4,4).unwrap();
    assert_eq!(packet[..4],[8,0,0,171]);
    assert_eq!(Hap::read(4,4,&packet).unwrap(),hap);
    for i in 0..packet.len() { assert!(Hap::read(4,4,&packet[..i]).is_err()); }
}
