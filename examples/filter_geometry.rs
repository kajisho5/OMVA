use omva::filters::Layout;
use omva::filters::geometry::{Plane,planes,Stereo,Warp};

fn main() -> omva::R<()> {
    let grid = [0,1,2,3,4,5,6,7,8];
    for depth in 8..=16 {
        for (layout,n) in [(Layout::Yuv420,4),(Layout::Yuv422,6),(Layout::Yuv444,9),(Layout::Rgb,9)] {
            let [p,c,_] = planes(layout,3,3,depth,[&grid,&grid[..n],&grid[..n]])?;
            assert_eq!(c.warp(Warp::Lens{k1:0.,k2:0.})?,grid[..n]);
            assert_eq!(p.warp(Warp::Scroll(1,0))?,[2,0,1,5,3,4,8,6,7]);
            assert_eq!(p.warp(Warp::Shear{horizontal:1.,vertical:0.})?,[1,2,2,3,4,5,6,6,7]);
            assert_eq!(p.warp(Warp::Zoom{factor:4.,pan_x:0.,pan_y:0.})?,[4;9]);
            assert_eq!(p.warp(Warp::Displace(&[[1,0];9]))?,[1,2,2,4,5,5,7,8,8]);
            assert_eq!(p.miniature(1,1,1,1)?,[2,3,3,3,4,5,5,6,6]);
            assert_eq!(p.view(1,1,0.,0.,90.)?,[4]);
            assert_eq!(p.view(1,1,120.,0.,90.)?,[5]);
            assert_eq!(p.view(1,1,0.,90.,90.)?,[1]);
            assert!(p.view(1,1,f64::NAN,0.,90.).is_err());
            assert!(p.pixel_art(usize::MAX).is_err());
            assert!(p.warp(Warp::Displace(&[])).is_err());
        }
    }
    let a = Plane::new(1,2,8,&[1,2])?;
    let b = Plane::new(1,2,8,&[3,4])?;
    assert_eq!(a.pixel_art(2)?,[1,1,1,1,2,2,2,2]);
    assert_eq!(a.stereo(b,Stereo::SideBySide)?,[1,3,2,4]);
    assert_eq!(a.stereo(b,Stereo::TopBottom)?,[1,2,3,4]);
    assert_eq!(Stereo::AlternatingRows.dimensions(1,2)?,(1,4));
    assert!(Plane::new(0,0,8,&[]).is_err());
    println!("PASS: geometry grids, stereo and projection");
    Ok(())
}
