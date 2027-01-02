use omva::filters::Layout;
use omva::filters::pixels::{View,Plane,Key,Color,Spatial};

fn main() -> omva::R<()> {
    for bits in 8..=16 {
        let peak = ((1u32<<bits)-1) as u16;
        let mid = 1u16<<(bits-1);
        for (layout,n) in [(Layout::Rgb,9),(Layout::Yuv444,9),(Layout::Yuv422,6),(Layout::Yuv420,4)] {
            let p = [mid;9];
            let f = View::join(layout,3,3,bits,[&p,&p[..n],&p[..n]])?;
            let mono = f.color(Color::Mono)?;
            assert_eq!(mono[1],p[..n]);
            assert_eq!(mono[0],p);
            assert_eq!(f.split()[2].samples(),&p[..n]);
            assert_eq!(f.color(Color::Vibrance(0.5))?,mono);
            assert_eq!(f.key(Key::Luma(0.49,0.51))?,[peak;9]);
        }
    }
    let rgb = View::join(Layout::Rgb,3,1,8,[&[255,0,255],&[0,255,0],&[0;3]])?;
    let red = Key::Hsv{hue:359.,radius:2.,min_s:0.9,min_v:0.5};
    assert_eq!(rgb.key(red)?,[255,0,255]);
    assert_eq!(rgb.color(Color::Keep(red))?[0],[255,182,255]);
    assert_eq!(rgb.color(Color::Pseudo)?[0],[54,182,54]);
    let palette = rgb.palette(1)?;
    assert_eq!(palette,[[255,0,0]]);
    assert_eq!(rgb.color(Color::Palette(&palette))?[0],[255;3]);
    let p = Plane::new(3,3,8,&[0,0,0,0,100,0,0,0,0])?;
    assert_eq!(p.spatial(Spatial::Dilate)?,[100;9]);
    assert_eq!(p.spatial(Spatial::Erode)?,[0;9]);
    assert_eq!(p.spatial(Spatial::Median)?,[0;9]);
    assert_eq!(p.spatial(Spatial::SobelL1)?[1],200);
    assert_eq!(p.spatial(Spatial::Convolve([1.,0.,0.,0.,0.,0.,0.,0.,0.]))?[0],100);
    assert_eq!(p.mosaic(2)?,[25,25,0,25,25,0,0,0,0]);
    assert_eq!(p.exposure(1.)?[4],200);
    assert_eq!(p.stretch()?[4],255);
    assert_eq!(p.lut(&(0..=255).rev().collect::<Vec<_>>())?[4],155);
    assert_eq!(p.noise(42,20)?,p.noise(42,20)?);
    assert_eq!(p.map(|x,y,_| (x+y) as f64)?[8],4);
    let white = Plane::new(3,3,8,&[255;9])?;
    assert_eq!(p.blend(white,p)?[4],161);
    assert!(p.lut(&[]).is_err());
    assert!(p.map(|_,_,_| f64::NAN).is_err());
    assert!(p.mosaic(0).is_err());
    assert!(Plane::new(usize::MAX,2,8,&[0]).is_err());
    println!("PASS: native grids, color and impulse tests");
    Ok(())
}
