use omva::opus::{parse,Decoder};
use std::path::PathBuf;

fn main() {
    let root=PathBuf::from(std::env::args_os().nth(1).unwrap());
    for id in [2,3,4] {
        let data=std::fs::read(root.join(format!("testvector{id:02}.bit"))).unwrap();
        let mut s=data.as_slice();
        let mut d=Decoder::high_rejection();
        let (mut frames,mut count)=(0,0);
        while !s.is_empty() {
            let n=u32::from_be_bytes(s[..4].try_into().unwrap()) as usize;
            let expected=u32::from_be_bytes(s[4..8].try_into().unwrap());
            let packet=&s[8..8+n];
            let info=parse(packet).unwrap();
            let a=d.decode(packet).unwrap();
            assert_eq!(a.range,expected);
            assert_eq!(a.channels,if info.stereo {2} else {1});
            assert_eq!(a.samples.len(),a.channels*info.duration*info.frames.len());
            frames+=1;
            count+=a.samples.len()/a.channels;
            if frames%31==1 {
                // A 120 ms gap in one call or irregular legal pieces.
                let mut gap=d.clone();
                let mut split=d.clone();
                let all=gap.conceal(5760).unwrap();
                let mut pieces=Vec::new();
                for n in [120,480,2880,360,1920] {
                    let p=split.conceal(n).unwrap();
                    assert_eq!((p.channels,p.range,p.samples.len()),(a.channels,0,n*a.channels));
                    pieces.extend(p.samples);
                }
                assert_eq!(all.samples,pieces);
                assert!(pieces[2880*a.channels..].iter().all(|&v| v==0));
                let silent=[(31<<3)|4,255,254];
                let a=gap.decode(&silent).unwrap();
                let b=split.decode(&silent).unwrap();
                assert_eq!(a.samples,b.samples);
                assert_eq!(a.samples,vec![0;1920]);
            }
            s=&s[8+n..];
        }
        println!("vector {id}: {frames} packets, {count} samples per channel");
    }

    let mut d=Decoder::high_rejection();
    let silence=[(31<<3)|4,255,254];
    d.decode(&silence).unwrap();
    for i in 0u16..2048 {
        let [a,b]=i.to_be_bytes();
        // VBR length 1275, only two payload bytes.
        assert!(d.decode(&[0xfe,255,255,a,b]).is_err());
    }
    let good=d.decode(&silence).unwrap();
    let valid=|n:usize,r:u32,pcm:&[i16]| n==2 && r==1<<24 && pcm==[0;1920];
    assert!(valid(good.channels,good.range,&good.samples));
    for (n,r,k) in [(1,1<<24,1920),(2,0,1920),(2,1<<24,960),(2,1<<24,1919)] {
        assert!(!valid(n,r,&good.samples[..k]));
    }
    for at in [0,1919] {
        let mut pcm=good.samples.clone();
        pcm[at]=1;
        assert!(!valid(2,good.range,&pcm));
    }
}
