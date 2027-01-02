use omva::filters::Layout;
use omva::filters::scopes::{audio,video,Audio,Video,Image};
use std::io::{self,Write};

fn lit(img: &Image, x: usize, y: usize) -> bool { img[(255-y)*256+x] != [0;3] }

fn main() -> omva::R<()> {
    for depth in 8..=16 {
        let white = [((1u32<<depth)-1) as u16;9];
        let grey = [1u16<<(depth-1);9];
        for (layout,n) in [(Layout::Yuv420,4),(Layout::Yuv422,6),(Layout::Yuv444,9)] {
            let data = [&white[..],&grey[..n],&grey[..n]];
            assert!(lit(&video(Video::Waveform,layout,3,3,depth,data)?,255,255));
            assert!(lit(&video(Video::Vectorscope,layout,3,3,depth,data)?,128,128));
            assert!(lit(&video(Video::Histogram,layout,3,3,depth,data)?,255,255));
        }
    }
    assert!(video(Video::Histogram,Layout::Rgb,usize::MAX,3,8,[&[0];3]).is_err());
    assert!(video(Video::Histogram,Layout::Rgb,1,1,8,[&[256];3]).is_err());
    let red = video(Video::Chromaticity,Layout::Rgb,1,1,8,[&[255],&[0],&[0]])?;
    assert!(lit(&red,163,84));
    let pair = [-32768,32767];
    assert!(lit(&audio(Audio::Phase,2,8000,&pair)?,0,255));
    assert!(lit(&audio(Audio::Peak,2,192000,&pair)?,0,255));
    assert!(lit(&audio(Audio::Waveform,1,48000,&pair)?,255,255));
    assert!(audio(Audio::Phase,1,48000,&pair).is_err());
    assert!(audio(Audio::Peak,0,48000,&pair).is_err());
    assert!(audio(Audio::Spectrogram,1,48000,&pair).is_err());
    let tone = [0,16384,0,-16384].repeat(128);
    let spectrum = audio(Audio::Spectrogram,1,48000,&tone)?;
    assert!(lit(&spectrum,0,128));
    assert!(!lit(&spectrum,0,127));
    let mut stdout = io::stdout().lock();
    stdout.write_all(b"P6\n256 256\n255\n").map_err(|_| omva::PErr::new("io_error","write_failed","cannot write scope"))?;
    stdout.write_all(spectrum.as_flattened()).map_err(|_| omva::PErr::new("io_error","write_failed","cannot write scope"))?;
    Ok(())
}
