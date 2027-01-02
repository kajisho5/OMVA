//! T.800 Annexes A, E and G. One tile-part per tile.
use super::{bad, boxes, feature, gain, get16, get32, packet, size, take, wavelet, Coding, Image, R};

#[derive(Clone, Copy)]
struct Grid {
    w: usize, h: usize,
    tw: usize, th: usize,
    n: usize, depth: u8,
}

fn grid(d: &[u8]) -> R<Grid> {
    if d.len() < 36 { return Err(bad("short SIZ")); }
    let n = get16(&d[34..]);
    if n == 0 || n > 16384 || d.len() != 36+3*n { return Err(bad("SIZ component count")); }
    if n > 4 { return Err(feature("more than four components")); }
    if get16(d) & 0xc000 != 0 { return Err(feature("extended coding capabilities")); }
    let (w,h) = (get32(&d[2..]),get32(&d[6..]));
    let (tw,th) = (get32(&d[18..]),get32(&d[22..]));
    if w == 0 || h == 0 || tw == 0 || th == 0 { return Err(bad("zero SIZ dimension")); }
    if d[10..18] != [0;8] || d[26..34] != [0;8] { return Err(feature("nonzero grid origin")); }
    if w.div_ceil(tw) as u64 * h.div_ceil(th) as u64 > 65535 { return Err(bad("too many SIZ tiles")); }
    size(w,h,n)?;
    for spec in d[36..].chunks_exact(3) {
        if spec[1] == 0 || spec[2] == 0 { return Err(bad("zero component separation")); }
        if spec[1..] != [1,1] { return Err(feature("subsampled component")); }
        if spec[0] != d[36] || spec[0] > 15 {
            return Err(feature("signed, mixed or over 16-bit component precision"));
        }
    }
    Ok(Grid { w,h,tw,th,n,depth: d[36]+1 })
}

struct Parameters {
    coding: Coding,
    mct: bool,
    steps: Option<Vec<f64>>,
}

fn parameters(cod: &[u8], q: &[u8], g: Grid) -> R<Parameters> {
    if cod.len() < 10 || q.is_empty() { return Err(bad("missing or short COD or QCD")); }
    let levels = cod[5] as usize;
    let layers = get16(&cod[2..]);
    if cod[0] > 7 || cod[1] > 4 || layers == 0 || cod[4] > 1 || cod[4] == 1 && g.n < 3
        || levels > 32 || u16::from(cod[6])+u16::from(cod[7]) > 8 || cod[8] > 63 || cod[9] > 1
        || cod.len() != 10 + (cod[0] & 1) as usize * (levels+1)
    { return Err(bad("invalid COD fields")); }
    if levels > 16 { return Err(feature("more than 16 decomposition levels")); }
    for r in 0..=levels {
        let p = cod.get(10+r).copied().unwrap_or(255);
        if r > 0 && (p & 15 == 0 || p >> 4 == 0) { return Err(bad("COD precinct exponent zero")); }
        let divisor = 1 << (levels-r);
        if g.w.min(g.tw).div_ceil(divisor) > 1 << (p & 15)
            || g.h.min(g.th).div_ceil(divisor) > 1 << (p >> 4)
        { return Err(feature("multiple precincts in one resolution")); }
    }
    let style = q[0] & 31;
    let guard = (q[0] >> 5) as usize;
    let count = 3*levels+1;
    let entries = match style {
        0 => count, 1 => 2, 2 => count*2, _ => return Err(bad("QCD quantization style")),
    };
    if q.len() != entries + 1 || (style == 0) != (cod[9] == 1) {
        return Err(bad("QCD length or transform mismatch"));
    }
    let mut mb = Vec::new();
    let mut steps = Vec::new();
    for i in 0..count {
        let exp = if style == 0 {
            if q[i+1] & 7 != 0 { return Err(bad("QCD reversible exponent padding")); }
            (q[i+1] >> 3) as usize
        } else {
            let base = if style == 1 { 0 } else { i };
            let pair = get16(&q[1+2*base..]);
            let delta = if style == 1 { i.saturating_sub(1)/3 } else { 0 };
            let exp = (pair >> 11).checked_sub(delta).ok_or_else(|| bad("negative QCD exponent"))?;
            let range = g.depth as usize + gain(i);
            let step = ((1u64 << range) as f64 / (1u64 << exp) as f64)
                * (1.0 + (pair & 2047) as f64 / 2048.0);
            steps.push(step);
            exp
        };
        if exp+guard == 0 { return Err(bad("QCD magnitude plane count")); }
        if exp+guard > 31 { return Err(feature("more than 30 magnitude planes")); }
        mb.push(exp + guard - 1);
    }
    let coding = Coding { levels, layers, mb, block_w: 4 << cod[6], block_h: 4 << cod[7],
        sop: cod[0] & 2 != 0, eph: cod[0] & 4 != 0, order: cod[1], style: cod[8] };
    Ok(Parameters { coding, mct: cod[4] == 1, steps: (style != 0).then_some(steps) })
}

fn segment<'a>(data: &mut &'a [u8]) -> R<&'a [u8]> {
    let len = get16(take(data,2)?);
    take(data, len.checked_sub(2).ok_or_else(|| bad("short segment length"))?)
}

fn tiles<'a>(mut data: &'a [u8], g: Grid) -> R<Vec<&'a [u8]>> {
    let count = g.w.div_ceil(g.tw)*g.h.div_ceil(g.th);
    let mut result = Vec::new();
    while data.starts_with(&[255,144]) {
        let rest = data;
        data = &rest[2..];
        let d = segment(&mut data)?;
        if d.len() != 8 { return Err(bad("SOT length")); }
        if d[6] != 0 || d[7] > 1 { return Err(feature("multiple tile-parts")); }
        if get16(d) != result.len() {
            return Err(if get16(d) >= count { bad("SOT tile index") } else { feature("non-raster tile order") });
        }
        let len = get32(&d[2..]);
        let len = if len == 0 { rest.len()-2 } else { len };
        if len < 14 || len > rest.len() { return Err(bad("SOT tile-part length")); }
        let mut part = &rest[12..len];
        loop {
            match get16(take(&mut part,2)?) {
                0xff93 => break,
                0xff58 | 0xff64 => { segment(&mut part)?; }
                m => return Err(feature(&format!("tile header marker {m:04X}"))),
            }
        }
        result.push(part);
        data = &rest[len..];
    }
    if data != [255,217] || result.len() != count { return Err(bad("missing tile or misplaced EOC")); }
    Ok(result)
}

fn inverse_colour(planes: &mut [Vec<i32>], irreversible: bool) -> R<()> {
    if let [a,b,c,..] = planes {
        for ((r,g),bl) in a.iter_mut().zip(b).zip(c) {
            let (y,u,v) = (i64::from(*r),i64::from(*g),i64::from(*bl));
            let rgb = if irreversible {
                let round = |x: i64| (x + 50000).div_euclid(100000);
                [y+round(140200*v), y-round(34413*u+71414*v), y+round(177200*u)]
            } else {
                let green = y - ((u+v) >> 2);
                [green+v,green,green+u]
            };
            for (dst,val) in [r,g,bl].into_iter().zip(rgb) {
                *dst = i32::try_from(val).map_err(|_| bad("colour transform overflow"))?;
            }
        }
    }
    Ok(())
}

fn aligned(origin: usize, len: usize, levels: usize, block: usize) -> bool {
    // Zero-based lifting and block traversal apply when no sub-band
    // encounters a shifted block boundary within this tile.
    if !origin.is_multiple_of(1 << levels) { return false; }
    (0..=levels).all(|l| {
        let pos = (origin >> l) % block;
        pos == 0 || len.div_ceil(1 << l) <= block-pos
    })
}

fn reconstruct(g: Grid, params: &Parameters, parts: &[&[u8]]) -> R<Image> {
    let mut planes = vec![Vec::new();g.n];
    let cols = g.w.div_ceil(g.tw);
    let shift = 1_i64 << (g.depth-1);
    let c = &params.coding;
    for (index, part) in parts.iter().enumerate() {
        let (x,y) = (index%cols*g.tw,index/cols*g.th);
        let (w,h) = (g.tw.min(g.w-x),g.th.min(g.h-y));
        if !aligned(x,w,c.levels,c.block_w) || !aligned(y,h,c.levels,c.block_h) {
            return Err(feature("tile offset shifts wavelet or code-block boundaries"));
        }
        if w*h*g.n > 1 << 22 { return Err(feature("tile exceeds 2^22 samples")); }
        let mut tile = packet::decode(part,w,h,g.n,c)?;
        for p in &mut tile { wavelet::inverse(p,w,h,c.levels,params.steps.as_deref())?; }
        if params.mct { inverse_colour(&mut tile,params.steps.is_some())?; }
        for (p,src) in planes.iter_mut().zip(tile) {
            if x == 0 { p.resize((y+h)*g.w,0); }
            for (row,values) in src.chunks_exact(w).enumerate() {
                let start = (y+row)*g.w+x;
                for (dst,&s) in p[start..start+w].iter_mut().zip(values) {
                    *dst = (i64::from(s)+shift).clamp(0,2*shift-1) as u16;
                }
            }
        }
    }
    Ok(Image { width:g.w, height:g.h, depth:g.depth, planes })
}

pub fn decode(input: &[u8]) -> R<Image> {
    let (mut data,dimensions) = boxes::unwrap(input)?;
    if take(&mut data,4)? != [255,79,255,81] { return Err(bad("missing SOC or SIZ")); }
    let g = grid(segment(&mut data)?)?;
    if dimensions.is_some_and(|d| d != [g.w,g.h,g.n]) { return Err(bad("JP2 and SIZ dimensions differ")); }
    let (mut cod, mut qcd) = (None,None);
    while !data.starts_with(&[255,144]) {
        let m = get16(take(&mut data,2)?);
        let d = segment(&mut data)?;
        match m {
            0xff52 if cod.is_none() => cod = Some(d),
            0xff5c if qcd.is_none() => qcd = Some(d),
            0xff52 | 0xff5c => return Err(bad("duplicate COD or QCD")),
            0xff55 | 0xff57 | 0xff64 => {}
            _ => return Err(feature(&format!("main header marker {m:04X}"))),
        }
    }
    let params = parameters(cod.unwrap_or_default(),qcd.unwrap_or_default(),g)?;
    reconstruct(g,&params,&tiles(data,g)?)
}
