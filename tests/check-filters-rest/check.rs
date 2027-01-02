use omva::filters_rest::*;
fn main() {
    let mut cases=0;
    for d in 8..=16 {
        for w in [1,3,5,17] {
            for h in [3,7,9,15] {
                let n=w*h;
                let pixels:Vec<u16>=(0..n).map(|i| (i as u16)<<(d-8)).collect();
                let left=Plane::new(w,h,d,pixels.clone()).unwrap();
                let right=Plane::new(w,h,d,pixels.iter().rev().copied().collect()).unwrap();
                let lines=framepack(&left,&right,Pack::Lines).unwrap();
                assert_eq!(field(&lines,false).unwrap(),left);
                assert_eq!(field(&lines,true).unwrap(),right);
                let fields=il(&left,false);
                assert_eq!(il(&fields,true),left);
                let expected:Vec<_>=(0..h).step_by(2).chain((1..h).step_by(2))
                    .flat_map(|y|pixels[y*w..(y+1)*w].iter().copied()).collect();
                assert_eq!(fields.samples(),expected);
                let blended=tblend(&left,&right).unwrap();
                assert_eq!(blended.samples(),vec![(((n-1)/2) as u16)<<(d-8);n]);
                for (c,sw,sh) in [(Chroma::C420,2,2),(Chroma::C422,2,1),(Chroma::C444,1,1)] {
                    let (x,y)=((w+sw-1)/sw,(h+sh-1)/sh);
                    let chroma=Plane::new(x,y,d,vec![0;x*y]).unwrap();
                    assert!(yuv(left.clone(),chroma.clone(),chroma,c).is_ok());
                    cases+=1;
                }
            }
        }
    }
    println!("{cases} plane grids");
    for channels in 1..=64 {
        let src:Vec<_>=(0..channels*17).map(|i| (i*i) as f64/16.0).collect();
        let a=Audio::new(44100,channels,-11,src.clone()).unwrap();
        let delta=a.aderivative().unwrap();
        assert_eq!(delta.aintegral().unwrap(),a);
        let trim=a.atrim(4,9).unwrap();
        assert_eq!(trim.pts(),-7);
        assert_eq!(trim.samples(),&src[channels*4..channels*9]);
    }
    for i in 1..=2048 {
        assert!(Plane::new(i,2,12,vec![0;2*i-1]).is_err());
        assert!(setpts(i64::MAX,i64::MIN,i as i64,1,0).is_err());
        assert!(Audio::new(44100,2,0,vec![0.0;i*2-1]).is_err());
    }
    // A hand-computed six-sample field pair. Reverse fields, rows,
    // repeat a row, omit the final sample, change a bit or concatenate.
    let p=Plane::new(1,3,8,vec![1,2,3]).unwrap();
    let q=Plane::new(1,3,8,vec![7,8,9]).unwrap();
    let out=tinterlace(&p,&q).unwrap();
    let expected=[1,7,2,8,3,9];
    assert_eq!(out.samples(),expected);
    for bad in [vec![7,1,8,2,9,3],vec![3,9,2,8,1,7],vec![1,7,1,7,3,9],
                vec![1,7,2,8,3],vec![1,7,2,8,3,8],vec![1,2,3,7,8,9]] {
        assert_ne!(bad,expected);
    }
}
