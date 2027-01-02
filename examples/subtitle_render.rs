use omva::subtitle_render::{render,drawing,Colors};

fn main() -> omva::R<()> {
    let c = Colors{primary:[255,0,0,255],secondary:[0,255,0,255],outline:[0,0,255,255],shadow:[0,0,0,128]};
    let path = drawing(3,2,"m 0 0 l 2 0 2 1 0 1")?;
    assert_eq!(path,[255,255,0,0,0,0]);
    let draw = |tags,t| render((6,4),(3,2),&path,tags,c,t,1000);
    let a = draw(r"{\pos(1,1)\bord1\shad1}",0)?;
    assert_eq!(a[7],c.primary);
    assert_eq!(a[6],c.outline);
    assert_eq!(a[16],c.shadow);
    let b = draw(r"{\move(0,0,4,0)\kf100}",500)?;
    assert_eq!(b[2],c.primary);
    assert_eq!(b[3],c.secondary);
    assert_eq!(draw(r"{\fad(100,200)}",50)?[0][3],128);
    assert_eq!(draw(r"{\fad(100,200)}",900)?[0][3],128);
    assert_eq!(draw(r"{\clip(1,0,2,1)}",0)?[0],[0;4]);
    assert_eq!(draw(r"{\iclip(1,0,2,1)}",0)?[0],c.primary);
    assert_eq!(draw(r"{\pos(0,2)\frz90}",0)?[0],c.primary);
    assert_eq!(draw(r"{\fscx200}",0)?[3],c.primary);
    assert!(draw(r"{\blur1}",0)?[6][3]>0);
    assert!(draw(r"{\move(0,0,1,1,4,2)}",0).is_err());
    assert!(draw(r"{\unknown}",0).is_err());
    assert!(drawing(usize::MAX,2,"m 0 0").is_err());
    assert_eq!(draw("",1000)?,[[0;4];24]);
    println!("PASS: polygon, decoration, transform, timing and clipping");
    Ok(())
}
