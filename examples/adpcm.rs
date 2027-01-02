use omva::adpcm::Codec::*;
fn main() {
    assert_eq!(Ima.decode(&[0,0,0,0,0xf7]).unwrap(),[0,11,-19]);
    assert_eq!(Oki.decode(&[0x18]).unwrap(),[6,4]);
    assert_eq!(Microsoft.decode(&[0,16,0,2,0,1,0,0x1f]).unwrap(),[1,2,18,2]);
    let mut q = [0;34];
    q[0]=255;
    q[2]=1;
    assert_eq!(QuickTime.decode(&q).unwrap(),[-255;64]);
    for (format,n) in [(Ima,65),(Oki,64),(Microsoft,64),(QuickTime,64),(Xa,224)] {
        let signal = (0..n).map(|i| (i%16)-8).collect::<Vec<i16>>();
        let bytes = format.encode(&signal).unwrap();
        let output = format.decode(&bytes).unwrap();
        assert_eq!(output.len(),signal.len());
        assert!(output.iter().zip(signal).all(|(&a,b)| a.abs_diff(b)<=16),"{format:?}");
        assert!(format.decode(&[]).is_err());
    }
    let mut group = [0;128];
    group[16]=0x87;
    let p = Xa.decode(&group).unwrap();
    assert_eq!((p[0],p[28]),(28672,-32768));
    assert!(Ima.decode(&[0,0,89,0]).is_err());
    assert!(Microsoft.decode(&[0;7]).is_err());
    assert_eq!(Yamaha.decode(&[0]).unwrap(),[15,30]);
    assert!(Yamaha.decode(&[]).is_err());
}
