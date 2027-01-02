use omva::image_formats_2::{Format::*,Image,decode};
use std::io::{self,Write};

fn main() -> omva::R<()> {
    // ITU-T T.87 Annex H, Figures H.1 and H.2.
    let pixels = [0,0,90,74,68,50,43,205,64,145,145,145,100,145,145,145];
    let example = Image{width:4,height:4,rgb:pixels.map(|v| [v;3]).to_vec()};
    let expected = [255, 216, 255, 247, 0, 11, 8, 0, 4, 0, 4, 1, 1, 17, 0, 255, 218, 0, 8, 1, 1, 0, 0, 0, 0, 192, 0, 0, 108, 128, 32, 142, 1, 192, 0, 0, 87, 64, 0, 0, 110, 230, 0, 0, 1, 188, 24, 0, 0, 5, 216, 0, 0, 145, 96, 255, 217];
    assert_eq!(example.encode(JpegLs)?,expected);
    assert_eq!(decode(JpegLs,&expected)?,example);
    let test = Image{width:100,height:100,rgb:(0..10000u32).map(|i| [((i*i+3*i)>>2) as u8;3]).collect()};
    assert_eq!(decode(JpegLs,&test.encode(JpegLs)?)?,test);
    let mut stdout = io::stdout().lock();
    for format in [Dds,Pcx,Sgi,Sun,Xwd,Psd,Fits,Ico,Exr,Xbm,Xpm,JpegLs] {
        let rgb = match format {
            JpegLs => vec![[0;3];6],
            Xbm => vec![[0;3],[255;3],[255;3],[255;3],[0;3],[0;3]],
            Fits => (0..6).map(|i| [i;3]).collect(),
            _ => vec![[1,2,3],[255,0,0],[0,255,0],[0,0,255],[193,192,191],[0,0,0]],
        };
        let im = Image{width:3,height:2,rgb};
        let encoded = im.encode(format)?;
        assert_eq!(decode(format,&encoded)?,im);
        if format==Sun { assert_eq!(&encoded[..4],&[0x59,0xa6,0x6a,0x95]); }
        if format==Pcx { assert_eq!(&encoded[..4],&[10,5,1,8]); }
        for i in 0..encoded.len() { assert!(decode(format,&encoded[..i]).is_err()); }
        let mut damaged = encoded.clone();
        damaged[0] ^= 1;
        assert!(decode(format,&damaged).is_err());
        stdout.write_all(&(encoded.len() as u32).to_be_bytes()).and_then(|_| stdout.write_all(&encoded))
            .map_err(|_| omva::PErr::new("io_error","write_failed","cannot write images"))?;
    }
    Ok(())
}
