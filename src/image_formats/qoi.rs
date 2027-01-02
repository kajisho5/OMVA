use super::*;

fn index([r,g,b,a]:[u8;4]) -> usize {
    (3*usize::from(r)+5*usize::from(g)+7*usize::from(b)+11*usize::from(a))%64
}

const END:[u8;8] = [0,0,0,0,0,0,0,1];

pub(super) fn read(mut r:Reader<'_>) -> R<Image> {
    if r.take(4)?!=b"qoif" { return Err(bad("missing QOI signature")); }
    let width = r.be32()? as usize;
    let height = r.be32()? as usize;
    let n = count(width,height)?;
    let [channels,space] = r.word()?;
    if !matches!(channels,3|4) || space>1 { return Err(bad("invalid QOI header")); }
    let mut table = [[0u8;4];64];
    let mut c = [0,0,0,255];
    let mut pixels = vec![];
    let mut previous = 255;
    while pixels.len()<n {
        let code = r.take(1)?[0];
        if code<64 && previous==code { return Err(bad("repeated QOI index instead of run")); }
        previous = code;
        let mut run = 1;
        match code {
            254=>c[..3].copy_from_slice(r.take(3)?),
            255=>c = r.word()?,
            0..=63=>c = table[code as usize],
            64..=127=>for (v,s) in c.iter_mut().zip([4,2,0]) {
                *v = v.wrapping_add((code>>s)&3).wrapping_sub(2);
            }
            128..=191=>{
                let x = r.take(1)?[0];
                let dg = (code&63).wrapping_sub(32);
                for (v,d) in c.iter_mut().zip([x>>4,8,x&15]) { *v = v.wrapping_add(dg).wrapping_add(d).wrapping_sub(8); }
            }
            _=>run = usize::from(code&63)+1,
        }
        if run>n-pixels.len() { return Err(bad("QOI run exceeds raster")); }
        table[index(c)] = c;
        pixels.extend(std::iter::repeat_n(rgba(c),run));
    }
    if r.0!=END { return Err(bad("invalid QOI end marker")); }
    Ok(Image {width,height,pixels})
}

pub(super) fn write(image:&Image) -> Vec<u8> {
    let mut out = b"qoif".to_vec();
    out.extend((image.width as u32).to_be_bytes());
    out.extend((image.height as u32).to_be_bytes());
    out.extend([4,0]);
    let mut last = [0,0,0,255];
    let mut run = 0;
    let mut table = [[0;4];64];
    for &pixel in &image.pixels {
        let c = byte(pixel);
        if c==last {
            run += 1;
            if run==62 { out.push(253); run = 0; }
            continue;
        }
        if run!=0 { out.push(191+run); run = 0; }
        let i = index(c);
        if table[i]==c { out.push(i as u8); }
        else if c[3]==last[3] { out.push(254); out.extend(&c[..3]); }
        else { out.push(255); out.extend(c); }
        table[i] = c;
        last = c;
    }
    if run!=0 { out.push(191+run); }
    out.extend(END);
    out
}

#[test]
fn repeated_index_needs_a_run() {
    let mut stream = b"qoif\0\0\0\x02\0\0\0\x01\x04\0\0\0".to_vec();
    stream.extend(END);
    assert!(read(Reader(&stream)).is_err());
    stream[15] = 192;
    assert_eq!(read(Reader(&stream)).unwrap().pixels,[[0.0;4];2]);
}
