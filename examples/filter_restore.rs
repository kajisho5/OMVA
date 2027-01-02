use omva::filters::Layout;
use omva::filters::restore::{planes,Plane,temporal,Temporal,Smooth,Transform};

fn main() -> omva::R<()> {
    let flat = [100;25];
    for depth in 8..=16 {
        for (layout,n) in [(Layout::Yuv420,9),(Layout::Yuv422,15),(Layout::Yuv444,25),(Layout::Rgb,25)] {
            let [a,b,_] = planes(layout,5,5,depth,[&flat,&flat[..n],&flat[..n]])?;
            assert_eq!(b.bm3d(2.)?,flat[..n]);
            assert_eq!(b.denoise(Transform::Haar,12),flat[..n]);
            assert_eq!(b.denoise(Transform::Dct,12),flat[..n]);
            assert_eq!(a.guided(a,1.)?,flat);
            assert_eq!(a.smooth(Smooth::Bilateral{spatial:1.,range:20.})?,flat);
        }
    }
    let mut dot = [0;25];
    dot[12] = 90;
    let mut shifted = [0;25];
    shifted[13] = 90;
    let a = Plane::new(5,5,8,&dot)?;
    let b = Plane::new(5,5,8,&shifted)?;
    assert_eq!(b.stabilize(a,1)?,((1,0),dot.to_vec()));
    assert!(b.stabilize(a,usize::MAX).is_err());
    assert_eq!(a.denoise(Transform::Dct,0),dot);
    assert_eq!(a.denoise(Transform::Haar,0),dot);
    assert_eq!(a.smooth(Smooth::Deband(90))?[12],10);
    assert_eq!(a.smooth(Smooth::Deblock{size:2,limit:90})?[12],54);
    assert_eq!(temporal(&[a,b,a],Temporal::Mean)?[12],60);
    assert_eq!(temporal(&[a,b,a],Temporal::Median)?,dot);
    assert!(temporal(&[],Temporal::Median).is_err());
    assert!(a.bm3d(f64::NAN).is_err());
    let p = Plane::new(1,3,8,&[10,10,10])?;
    let q = Plane::new(1,3,8,&[100,100,100])?;
    assert_eq!(p.deflicker(q)?,[100;3]);
    assert_eq!(p.match_field(&[q,p],true)?.0,1);
    let noise = [99,101,99,101,101,99,101,99,99,101,99,101,101,99,101,99];
    let noisy = Plane::new(4,4,8,&noise)?;
    assert_eq!(noisy.bm3d(2.)?,[100;16]);
    assert_eq!(noisy.denoise(Transform::Haar,6),[100;16]);
    assert_eq!(noisy.denoise(Transform::Dct,6),[100;16]);
    println!("PASS: restoration grids, motion, fields and noise");
    Ok(())
}
