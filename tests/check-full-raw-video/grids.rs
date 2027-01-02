// Compile against #264. The two planes deliberately use opposite row directions.
use omva::raw_video::{Format,Layout,Rows,HapFrame,HapFormat,HapCompression,Y4mReader};

#[test]
fn opposite_pitches_and_sample_alignment() {
    for i in 0..512usize {
        let w = 2*(i%37+1);
        let h = 2*(i%19+1);
        let main = Rows { offset:5+i%7,stride:2*w+3,bottom_up:i%2==0 };
        let uv = Rows { offset:main.offset+h*main.stride+11,stride:2*w+7,bottom_up:i%2!=0 };
        let layout = Layout { main,uv:Some(uv) };
        let mut bytes = vec![0xd3;uv.offset+uv.stride*h/2+13];
        let mut planes = [Vec::new(),Vec::new(),Vec::new()];
        for (plane,n) in [(main,h),(uv,h/2)] {
            for y in 0..n {
                let row = if plane.bottom_up { n-y-1 } else { y };
                for x in 0..w {
                    let value = ((i+41*x+53*y)%1024) as u16;
                    planes[if plane==main { 0 } else { 1+x%2 }].push(value);
                    let at = plane.offset+plane.stride*row+2*x;
                    bytes[at..at+2].copy_from_slice(&(value*64).to_le_bytes());
                }
            }
        }
        assert_eq!(Format::P010.unpack_rows(w,h,layout,&bytes).unwrap(),planes);
        let mut written = vec![0xd3;bytes.len()];
        Format::P010.pack_rows(w,h,planes.each_ref().map(Vec::as_slice),layout,&mut written).unwrap();
        assert_eq!(written,bytes);
        for pos in [main.offset,uv.offset] {
            let mut damaged = bytes.clone();
            damaged[pos] |= 1;
            assert!(Format::P010.unpack_rows(w,h,layout,&damaged).is_err());
        }
        let end = uv.offset+(h/2-1)*uv.stride+2*w;
        assert!(Format::P010.unpack_rows(w,h,layout,&bytes[..end-1]).is_err());
        assert_eq!(Format::P010.unpack_rows(w,h,layout,&bytes[..end]).unwrap(),planes);
        let overlap = Layout { main,uv:Some(Rows { offset:main.offset,..uv }) };
        assert!(Format::P010.unpack_rows(w,h,overlap,&bytes).is_err());
    }
}

#[test]
fn odd_chroma_rows_and_hap_edges() {
    for i in 0..512usize {
        let (w,h) = (2*(i%32)+1,2*(i/32)+1);
        let c = (w+1)/2*((h+1)/2);
        let n = w*h+2*c;
        let mut file = format!("YUV4MPEG2 W{w} H{h} F25:1 Ib A1:1 C420jpeg\nFRAME\n").into_bytes();
        file.extend((0..n).map(|j| (i+j) as u8));
        let mut reader = Y4mReader::read(&file).unwrap();
        let frame = reader.next().unwrap().unwrap();
        let views = reader.header().planes(frame.data).unwrap();
        assert_eq!(views[1].bytes,&frame.data[w*h..w*h+c]);
        assert_eq!(views[2].bytes,&frame.data[w*h+c..]);
        assert_eq!(views[0].field(true).count(),h/2);
        assert!(reader.next().is_none());
        let blocks = ((w+3)/4)*((h+3)/4);
        let raw = (0..8*blocks).map(|k| (k+i) as u8).collect();
        let image = HapFrame::from_blocks(w,h,HapFormat::Hap,raw,vec![]).unwrap();
        for mode in [HapCompression::None,HapCompression::Snappy,
                     HapCompression::Chunks { count:blocks.min(7),offsets:true }] {
            let wire = image.write(mode).unwrap();
            assert_eq!(HapFrame::read(w,h,&wire).unwrap(),image);
            assert!(HapFrame::read(w,h,&wire[..wire.len()-1]).is_err());
        }
    }
}
