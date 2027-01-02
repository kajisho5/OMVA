use super::*;

fn p(w:usize,v:&[u16]) -> Plane { Plane::new(w,v.len()/w,8,v.to_vec()).unwrap() }
fn close(a:f64,b:f64) { assert!((a-b).abs()<1e-8,"{a} != {b}"); }

#[test]
fn grids() {
    for depth in 8..=16 {
        for (format,w,h) in [(Chroma::C420,3,2),(Chroma::C422,3,3),(Chroma::C444,5,3)] {
            let max = ((1u32<<depth)-1) as u16;
            let y = Plane::new(5,3,depth,vec![max;15]).unwrap();
            let u = Plane::new(w,h,depth,vec![max;w*h]).unwrap();
            for plane in yuv(y,u.clone(),u,format).unwrap() {
                assert_eq!(il(&il(&plane,false),true),plane);
                assert_eq!(shufflepixels(&shufflepixels(&plane,21,false),21,true),plane);
                assert_eq!(fftfilt(&plane,|_,_|1.0).unwrap(),plane);
                assert_eq!(varblur(&plane,&plane,2).unwrap(),plane);
                assert_eq!(multiply(&plane,&plane,1.0,0.0).unwrap(),plane);
            }
        }
    }
}
#[test]
fn fields() {
    let a = p(1,&[1,2,3,4,5]);
    let b = p(1,&[6,7,8,9,10]);
    assert_eq!(field(&a,true).unwrap().data,[2,4]);
    assert_eq!(fieldhint(&a,&b).unwrap().data,[1,7,3,9,5]);
    assert_eq!(phase(&a,&b,true).unwrap().data,[6,2,8,4,10]);
    assert_eq!(repeatfields(&a,false,true).unwrap()[2].data,[1,3,5]);
    assert_eq!(il(&a,false).data,[1,3,5,2,4]);
    assert_eq!(framepack(&a,&b,Pack::Horizontal).unwrap().size(),(2,5));
    assert_eq!(tinterlace(&a,&b).unwrap().data,[1,6,2,7,3,8,4,9,5,10]);
    assert_eq!(tblend(&a,&b).unwrap().data,[4,5,6,7,8]);
    assert_eq!(thumbnail(&[p(2,&[0,0]),p(2,&[255,0]),p(2,&[255,255])]).unwrap(),1);
}
#[test]
fn time() {
    let s = [0,1,2,3];
    assert_eq!(select(&s,|i,_| i%2==1),[&1,&3]);
    assert_eq!(framestep(&s,2).unwrap(),[&0,&2]);
    assert_eq!(tpad(&s,2,1).unwrap(),[&0,&0,&0,&1,&2,&3,&3]);
    assert_eq!(trim(&s,1,3).unwrap(),[1,2]);
    assert_eq!(segment(&s,&[1,3]).unwrap(),[&s[..1],&s[1..3],&s[3..]]);
    assert_eq!(setpts(-3,1,3,2,4).unwrap(),-2);
    assert!(setpts(i64::MAX,i64::MIN,i64::MAX,1,0).is_err());
    assert_eq!(shuffleframes(&s,&[Some(1),Some(0)]).unwrap(),[&1,&0,&3,&2]);
    let mut r = random(&s,4,19).unwrap();
    assert_ne!(r,[&0,&1,&2,&3]);
    r.sort();
    assert_eq!(r,[&0,&1,&2,&3]);
}
#[test]
fn pixels() {
    let a = p(3,&[0,30,0]);
    assert_eq!(dblur(&a,1,0.0).unwrap().data,[10,10,10]);
    assert_eq!(varblur(&a,&p(3,&[0,255,0]),1).unwrap().data,[0,10,0]);
    assert_eq!(limitdiff(&p(3,&[0,0,0]),&p(3,&[10,15,20]),10.0/255.0,2.0).unwrap().data,[0,8,20]);
    assert_eq!(multiply(&a,&p(3,&[255;3]),1.0,-0.5).unwrap().data,[0,15,0]);
    assert_eq!(multiply(&p(1,&[160]),&p(1,&[255]),0.25,0.25).unwrap().data,[50]);
    let (n,b) = bitplanenoise(&p(3,&[0,0,0,0,1,0,0,0,0]),1,true).unwrap();
    assert_eq!(n,1);
    assert_eq!(b.data,[0;9]);
    assert_eq!(colormap(&[[9,0,1]],&[([0;3],[1;3]),([10,0,0],[2;3])]).unwrap(),[[2;3]]);
    let colors = std::array::from_fn(|i| [i as u16;3]);
    assert_eq!(showpalette(&colors,2).unwrap()[66],[17;3]);
    let b = cover_rect(&a,2,0,&p(1,&[75])).unwrap();
    assert_eq!(b.data,[0,30,75]);
    assert_eq!(removelogo(&b,&[false,true,false]).unwrap().data,[0,38,75]);
    assert_eq!(mestimate(&a,&p(3,&[0,0,30]),1,1).unwrap()[1],(1,0));
    let t = p(2,&[30,75]);
    assert_eq!(find_rect(&b,&t,0.99).unwrap(),Some((1,0,1.0)));
    close(xcorrelate(&b,&t).unwrap()[0],75.0/6525.0f64.sqrt());
}

#[test]
fn transforms() {
    for w in [3,4,5,6,8,15] {
        let v:Vec<_> = (1..=w*3).map(|x| x as u16).collect();
        let a = p(w,&v);
        let mut k = vec![0;v.len()];
        k[1]=1;
        let h = p(w,&k);
        let b = convolve(&a,&h).unwrap();
        assert_eq!(b.data[0],w as u16);
        assert_eq!(b.data[1],1);
        assert_eq!(deconvolve(&b,&h,0.0).unwrap(),a);
    }
    assert_eq!(fftfilt(&p(3,&[0,3,6]),|x,_| if x==0 {1.0} else {0.0}).unwrap().data,[3;3]);
    assert!(deconvolve(&p(2,&[1,2]),&p(2,&[1,1]),0.0).is_err());
    let a = spectrumsynth(&[0.0,2.0,0.0],&[0.0;3]).unwrap();
    for (x,y) in a.into_iter().zip([1.0,0.0,-1.0,0.0]) { close(x,y); }
}

#[test]
fn audio() {
    let a = Audio::new(48000,2,4,vec![1.,2.,3.,1.,0.,4.]).unwrap();
    let diff = a.aderivative().unwrap();
    assert_eq!(diff.samples(),[1.,2.,2.,-1.,-3.,3.]);
    assert_eq!(diff.aintegral().unwrap(),a);
    assert_eq!(a.aeval(|i,c,x| x+i as f64+c as f64).unwrap().samples(),[1.,3.,4.,3.,2.,7.]);
    assert_eq!(a.amultiply(&a).unwrap().samples(),[1.,4.,9.,1.,0.,16.]);
    assert_eq!(a.apad(1).unwrap().samples()[6..],[0.;2]);
    let b = a.atrim(1,2).unwrap();
    assert_eq!(b.pts(),5);
    assert_eq!(b.samples(),[3.,1.]);
    let c = a.asetrate(24000).unwrap();
    assert_eq!(c.samples(),a.samples());
    assert_eq!(c.rate(),24000);
    assert_eq!(ainterleave(&[std::slice::from_ref(&c),std::slice::from_ref(&b)]).unwrap(),[&b,&c]);
    assert_eq!(aselect(&[a.clone(),b.clone()],|_,x| x.pts()==5),[&b]);
    let t = std::time::SystemTime::UNIX_EPOCH;
    let d = std::time::Duration::from_secs(2);
    assert_eq!(acue(t,t+d),d);
    assert_eq!(acue(t+d,t),std::time::Duration::ZERO);
    let h = afireqsrc(5,&[(1.0,20.0)]).unwrap();
    for (x,y) in h.into_iter().zip([0.,0.,10.,0.,0.]) { close(x,y); }
    assert_eq!(a.apsyclip(2.,0.,1).unwrap().samples(),[1.,2.,2.,1.,0.,2.]);
    let dc = Audio::new(8000,1,0,vec![3.;8]).unwrap();
    assert_eq!(dc.apsyclip(1.,1.,3).unwrap().samples(),[1.;8]);
    assert!(hdcd(&[0;10]).is_err());
}

#[test]
fn codes() {
    let pair = [0xc1u8,0xc2];
    let mut line:Vec<_> = (0..16).map(|i| 255*u16::from((pair[i/8]>>(i%8))&1)).collect();
    assert_eq!(readeia608(&line,0,16,20,200).unwrap(),pair);
    line[7]=0;
    assert!(readeia608(&line,0,16,20,200).is_err());
    let mut v = [0;90];
    for i in (0..90).step_by(10) { v[i]=255; }
    for i in [2,12,23,42,43,62,72] { v[i]=255; }
    for i in 0..82 { v[82+(i+6)%8]^=v[i]; }
    assert_eq!(readvitc(&v,0,90,20,200,25).unwrap(),Timecode { hours:11,minutes:3,seconds:2,frames:11,drop:false });
    v[22]^=255;
    assert!(readvitc(&v,0,90,20,200,25).is_err());
}

#[test]
fn damage() {
    let mut seed = 917u32;
    for _ in 0..2048 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let n = seed as usize;
        assert!(Plane::new(n,usize::MAX,8,vec![0]).is_err());
        assert!(readvitc(&[0;90],n,usize::MAX,0,1,30).is_err());
        assert!(readeia608(&[0;16],0,n%16,0,1).is_err());
        assert!(Audio::new(1,2,0,vec![0.;2*(n%512)+1]).is_err());
        assert!(spectrumsynth(&[n as f64,1.0],&[0.0,f64::NAN]).is_err());
        assert!(cover_rect(&p(1,&[0]),n,usize::MAX,&p(1,&[0])).is_err());
    }
}
