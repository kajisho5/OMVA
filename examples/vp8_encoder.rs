use omva::vp8_encoder::keyframe;
use std::io::{self,Write};

fn main() -> omva::R<()> {
    assert!(keyframe(usize::MAX,2,[&[];3]).is_err());
    assert!(keyframe(3,3,[&[0];3]).is_err());
    let y:Vec<u8> = (0..33*17).map(|i| ((i%33/4)*29+(i/33/4)*3) as u8).collect();
    let u:Vec<u8> = (0..17*9).map(|i| ((i%17/4)*60) as u8).collect();
    let packet = keyframe(33,17,[&y,&u,&[150;153]])?;
    assert_eq!(packet,keyframe(33,17,[&y,&u,&[150;153]])?);
    io::stdout().write_all(&packet).map_err(|_| omva::PErr::new("io_error","write_failed","cannot write VP8"))
}
