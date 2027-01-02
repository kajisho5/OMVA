use super::{boxes, gain, packet, size, wavelet, Coding, Image, PErr, R};

fn marker(out: &mut Vec<u8>, kind: u8, data: &[u8]) {
    out.extend_from_slice(&[255,kind]);
    out.extend_from_slice(&((data.len()+2) as u16).to_be_bytes());
    out.extend_from_slice(data);
}

fn component_tile(image: &Image, x: usize, y: usize, w: usize, h: usize) -> Vec<Vec<i32>> {
    let mut result = Vec::new();
    for plane in &image.planes {
        let mut samples = Vec::with_capacity(w*h);
        for row in y..y+h {
            let pos = row*image.width+x;
            samples.extend(plane[pos..pos+w].iter().map(|&v| i32::from(v) - (1 << (image.depth-1))));
        }
        result.push(samples);
    }
    if let [red,green,blue] = &mut result[..] {
        for ((r,g),b) in red.iter_mut().zip(green).zip(blue) {
            let y = (*r + 2 * *g + *b) >> 2;
            let u = *b - *g;
            *b = *r - *g;
            *g = u;
            *r = y;
        }
    }
    result
}

/// Encode unsigned grayscale or RGB, using reversible 5/3 and a single
/// lossless quality layer. Set jp2 for a JP2 file instead of a codestream.
pub fn encode(image: &Image, jp2: bool) -> R<Vec<u8>> {
    let (w,h,n) = (image.width,image.height,image.planes.len());
    let request = |s: &str| PErr::new("invalid_argument","invalid_request",s);
    if w == 0 || h == 0 || !matches!(n,1|3) || !(1..=16).contains(&image.depth) {
        return Err(request("JPEG 2000 needs nonempty 1..16 bit gray or RGB planes"));
    }
    size(w,h,n)?;
    if image.planes.iter().any(|p| p.len() != w*h || p.iter().any(|&v| u32::from(v) >= 1 << image.depth)) {
        return Err(request("JPEG 2000 plane length or sample outside declared range"));
    }
    const TILE: usize = 512;
    let cols = w.div_ceil(TILE);
    let rows = h.div_ceil(TILE);
    if rows * cols > 65535 { return Err(request("JPEG 2000 exceeds 65535 tiles")); }
    let levels = (w.min(h).ilog2() as usize).min(5);
    let mut out = vec![255,79];
    let mut siz = vec![0,0];
    for v in [w,h,0,0,TILE,TILE,0,0] { siz.extend_from_slice(&(v as u32).to_be_bytes()); }
    siz.extend_from_slice(&[0,n as u8]);
    for _ in 0..n { siz.extend_from_slice(&[image.depth-1,1,1]); }
    marker(&mut out,0x51,&siz);
    marker(&mut out,0x52,&[0,0,0,1,u8::from(n == 3),levels as u8,4,4,0,1]);
    // Two guard bits cover the extra magnitude of RCT differences.
    let mut qcd = vec![2 << 5];
    let mut mb = Vec::new();
    for i in 0..=3*levels {
        let exp = image.depth as usize + gain(i);
        qcd.push((exp << 3) as u8);
        mb.push(exp+1);
    }
    marker(&mut out,0x5c,&qcd);
    let coding = Coding { levels, fractional:false, precincts:vec![], block_w: 64, block_h: 64, style: 0, order: 0,
        layers: 1, sop: false, eph: false, mb };
    super::read::tile_jobs(rows*cols, TILE*TILE*n, |tile| {
        let (x,y) = (tile%cols*TILE,tile/cols*TILE);
        let (tw,th) = (TILE.min(w-x),TILE.min(h-y));
        let mut planes = component_tile(image,x,y,tw,th);
        for p in &mut planes { wavelet::forward(p,tw,th,levels)?; }
        packet::encode(&planes,tw,th,&coding)
    }, |tile, body| {
        let mut sot = (tile as u16).to_be_bytes().to_vec();
        sot.extend_from_slice(&((14+body.len()) as u32).to_be_bytes());
        sot.extend_from_slice(&[0,1]);
        marker(&mut out,0x90,&sot);
        out.extend_from_slice(&[255,147]);
        out.extend_from_slice(&body);
    })?;
    out.extend_from_slice(&[255,217]);
    Ok(if jp2 { boxes::wrap(&out,image) } else { out })
}
