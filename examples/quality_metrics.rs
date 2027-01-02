use omva::quality_metrics::{audio, hashes, planes, Layout, Plane};

fn main() -> omva::R<()> {
    for bits in 8..=16 {
        for (layout,n) in [(Layout::Yuv420,36),(Layout::Yuv422,66),
                           (Layout::Yuv444,121),(Layout::Rgb,121)] {
            let peak = ((1u32<<bits)-1) as u16;
            let a = [peak;121];
            let p = planes(11,11,bits,layout,[&a,&a[..n],&a[..n]])?[0];
            let z = Plane::new(11,11,bits,&[0;121])?;
            assert_eq!(p.psnr(z)?,0.);
            assert!(p.psnr(p)?.is_infinite());
            assert!((p.ssim(z)?-1./10001.).abs()<1e-12);
            assert_eq!(p.correlation(z)?,None);
            assert_eq!(p.si()?,0.);
        }
    }
    let x = Plane::new(4,3,8,&[0,0,0,1,0,0,0,1,0,0,0,1])?;
    assert_eq!(x.si()?,2.);
    assert!(x.ssim(x).is_err());
    let a = Plane::new(2,1,8,&[0,1])?;
    let b = Plane::new(2,1,8,&[1,0])?;
    assert_eq!(a.vif_region(a,2.)?,Some(1.));
    let flat = Plane::new(2,1,8,&[0,0])?;
    assert_eq!(a.vif_region(flat,2.)?,Some(0.));
    assert_eq!(flat.vif_region(a,2.)?,None);
    assert!(a.xpsnr(b).is_err());
    assert_eq!(a.ti(b)?,1.);
    assert_eq!(a.correlation(b)?,Some(-1.));
    assert!(a.psnr(x).is_err());
    assert!(Plane::new(usize::MAX,2,8,&[1]).is_err());
    assert!(Plane::new(1,1,8,&[256]).is_err());
    assert!(audio(&[],&[]).is_err());
    let (sdr,psnr) = audio(&[16384,-16384],&[0,0])?;
    assert_eq!(sdr,Some(0.));
    assert!((psnr-6.020599913279624).abs()<1e-12);
    for n in [0,1,3,55,56,63,64,65,127,128,255] {
        let h = hashes(&(0..n).map(|x| x as u8).collect::<Vec<_>>())?;
        println!("{n} {:032x} {:08x} {:032x}{:032x}",u128::from_be_bytes(h.md5),h.crc32,
                 u128::from_be_bytes(std::array::from_fn(|i| h.sha256[i])),
                 u128::from_be_bytes(std::array::from_fn(|i| h.sha256[i+16])));
    }
    Ok(())
}
