//! T.800 Annexes A, E and G. One tile-part per tile.
use std::borrow::Cow;
use super::{bad, boxes, feature, gain, get16, get32, packet, size, take, wavelet, Coding, Image, Look, R};

#[derive(Clone, Copy)]
struct Grid {
    w: usize, h: usize,
    tw: usize, th: usize,
    n: usize, depth: u8,
    sampling: [(usize,usize);4],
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
    let mut sampling = [(1,1);4];
    for (i,spec) in d[36..].chunks_exact(3).enumerate() {
        if spec[1] == 0 || spec[2] == 0 { return Err(bad("zero component separation")); }
        sampling[i] = (spec[1] as usize,spec[2] as usize);
        if spec[0] != d[36] || spec[0] > 15 {
            return Err(feature("signed, mixed or over 16-bit component precision"));
        }
    }
    Ok(Grid { w,h,tw,th,n,sampling,depth: d[36]+1 })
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
    if q.len() < entries + 1 || (style == 0) != (cod[9] == 1) {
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

struct Tile<'a> {
    body: Cow<'a,[u8]>,
    next: usize,
    total: usize,
    packed: Option<Vec<u8>>,
    quant: Option<&'a [u8]>,
}

fn tiles<'a>(mut data: &'a [u8], g: Grid, ppm: &[u8]) -> R<Vec<Tile<'a>>> {
    let mut headers = ppm;
    let count = g.w.div_ceil(g.tw)*g.h.div_ceil(g.th);
    let mut result: Vec<Tile<'_>> = Vec::new();
    while data.starts_with(&[255,144]) {
        let rest = data;
        data = &rest[2..];
        let d = segment(&mut data)?;
        if d.len() != 8 { return Err(bad("SOT length")); }
        let (index, number, total) = (get16(d),d[6] as usize,d[7] as usize);
        if index >= count || number == 255 || total != 0 && number >= total {
            return Err(bad("SOT tile or tile-part index"));
        }
        if index > result.len() { return Err(feature("non-raster tile order")); }
        let len = get32(&d[2..]);
        let len = if len == 0 { rest.len()-2 } else { len };
        if len < 14 || len > rest.len() { return Err(bad("SOT tile-part length")); }
        let mut part = &rest[12..len];
        let mut packed = None;
        let mut quant = None;
        let mut sequence = 0usize;
        loop {
            match get16(take(&mut part,2)?) {
                0xff93 => break,
                0xff30..=0xff3f => {}
                0xff5c if quant.is_none() => quant = Some(segment(&mut part)?),
                0xff61 => {
                    let d = segment(&mut part)?;
                    if d.len() < 2 || d[0] as usize != sequence { return Err(bad("PPT order")); }
                    sequence += 1;
                    packed.get_or_insert_with(Vec::new).extend_from_slice(&d[1..]);
                }
                0xff58 | 0xff64 => { segment(&mut part)?; }
                m => return Err(feature(&format!("tile header marker {m:04X}"))),
            }
        }
        if !ppm.is_empty() {
            if packed.is_some() { return Err(bad("PPT and PPM together")); }
            let n = get32(take(&mut headers,4)?);
            packed = Some(take(&mut headers,n)?.to_vec());
        }
        if index == result.len() {
            if number != 0 { return Err(bad("missing initial tile-part")); }
            result.push(Tile { body: Cow::Borrowed(part), next: 1, total, packed, quant });
        } else {
            let tile = &mut result[index];
            if number != tile.next || quant.is_some() || tile.total != 0 && total != 0 && tile.total != total {
                return Err(bad("tile-part index, count or QCD"));
            }
            if packed.is_some() || tile.packed.is_some() { return Err(feature("packed headers across tile-parts")); }
            tile.next += 1;
            // 0 says that the number is not stated here (T.800, table A.6).
            tile.total = tile.total.max(total);
            tile.body.to_mut().extend_from_slice(part);
        }
        data = &rest[len..];
    }
    if data != [255,217] || result.len() != count { return Err(bad("missing tile or misplaced EOC")); }
    if !headers.is_empty() || result.iter().any(|t| t.total != 0 && t.next != t.total) {
        return Err(bad("missing tile-parts or trailing PPM data"));
    }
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

// Keep at most four independent tiles in flight and commit their results
// in codestream order. The caller also takes a tile. Tiny or unusually
// large tiles run serially to limit scheduling and memory costs.
pub(super) fn tile_jobs<T: Send>(count: usize, samples: usize,
    work: impl Fn(usize) -> R<T> + Sync, mut commit: impl FnMut(usize, T)) -> R<()> {
    let lanes = if count < 2 || samples < 16384 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, usize::from)
            .min(4).min((1 << 22) / samples).max(1)
    };
    if lanes == 1 {
        for index in 0..count { commit(index, work(index)?); }
        return Ok(());
    }
    let work = &work;
    for start in (0..count).step_by(lanes) {
        let mut results = std::array::from_fn::<_, 4, _>(|_| None);
        let batch = &mut results[..lanes.min(count-start)];
        std::thread::scope(|scope| {
            let (first, others) = batch.split_at_mut(1);
            for (offset, slot) in others.iter_mut().enumerate() {
                // A failed spawn leaves the slot empty for synchronous processing.
                let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
                    *slot = Some(work(start+offset+1));
                });
            }
            first[0] = Some(work(start));
        });
        for (offset, slot) in batch.iter_mut().enumerate() {
            let index = start+offset;
            commit(index, slot.take().unwrap_or_else(|| work(index))?);
        }
    }
    Ok(())
}

fn reconstruct(g: Grid, params: &[Parameters], cod: &[u8], parts: &[Tile<'_>]) -> R<Image> {
    let mut planes = vec![Vec::new();g.n];
    let cols = g.w.div_ceil(g.tw);
    let shift = 1_i64 << (g.depth-1);
    let samples = g.tw.min(g.w)*g.th.min(g.h)*g.n;
    if params[0].mct && (g.sampling[0] != g.sampling[1] || g.sampling[0] != g.sampling[2]) {
        return Err(bad("component transform requires equal sampling"));
    }
    tile_jobs(parts.len(), samples, |index| {
        let part = &parts[index];
        let local = part.quant.map(|q| parameters(cod,q,g)).transpose()?;
        let (x,y) = (index%cols*g.tw,index/cols*g.th);
        let (w,h) = (g.tw.min(g.w-x),g.th.min(g.h-y));
        if w*h*g.n > 1 << 22 { return Err(feature("tile exceeds 2^22 samples")); }
        let mut layout = Vec::new();
        let mut rects = Vec::new();
        for (i,p) in params.iter().enumerate() {
            let (dx,dy) = g.sampling[i];
            let (left,top) = (x.div_ceil(dx), y.div_ceil(dy));
            let (cw,ch) = ((x+w).div_ceil(dx)-left,(y+h).div_ceil(dy)-top);
            let c = &local.as_ref().unwrap_or(p).coding;
            if cw == 0 || ch == 0 || !aligned(left,cw,c.levels,c.block_w)
                || !aligned(top,ch,c.levels,c.block_h)
            { return Err(feature("empty or offset tile-component")); }
            layout.push((cw,ch,c));
            rects.push((left,top,cw,ch,g.w.div_ceil(dx)));
        }
        let mut tile = packet::decode_tile(&part.body,part.packed.as_deref(),&layout)?;
        for (i,p) in tile.iter_mut().enumerate() {
            let (cw,ch,c) = layout[i];
            let param = local.as_ref().unwrap_or(&params[i]);
            wavelet::inverse(p,cw,ch,c.levels,param.steps.as_deref())?;
        }
        let first = local.as_ref().unwrap_or(&params[0]);
        if first.mct { inverse_colour(&mut tile,first.steps.is_some())?; }
        Ok((rects,tile))
    }, |_, (rects,tile)| {
        for ((p,src),(x,y,w,h,stride)) in planes.iter_mut().zip(tile).zip(rects) {
            if x == 0 { p.resize((y+h)*stride,0); }
            for (row,values) in src.chunks_exact(w).enumerate() {
                let start = (y+row)*stride+x;
                for (dst,&s) in p[start..start+w].iter_mut().zip(values) {
                    *dst = (i64::from(s)+shift).clamp(0,2*shift-1) as u16;
                }
            }
        }
    })?;
    Ok(Image { width:g.w, height:g.h, depth:g.depth, planes })
}

/// Reads the headers alone.
pub fn look(input: &[u8]) -> R<Look> {
    let (mut data,header) = boxes::unwrap(input)?;
    if take(&mut data,4)? != [255,79,255,81] { return Err(bad("missing SOC or SIZ")); }
    let g = grid(segment(&mut data)?)?;
    if let Some(h) = &header { h.check([g.w,g.h,g.n],g.depth)?; }
    let (channels,coloured,has_opacity) = header.as_ref().map_or((g.n,g.n,false),|h| (h.channels(),h.colours,h.has_opacity));
    let (colours,notes) = header.map(|h| (h.space,h.notes)).unzip();
    Ok(Look { width:g.w, height:g.h, channels, colours, coloured, has_opacity, depth:g.depth, notes:notes.unwrap_or_default() })
}

/// The width and height of each plane that [`decode`] returns.
pub fn plane_sizes(input: &[u8]) -> R<Vec<(usize,usize)>> {
    let (mut data,header) = boxes::unwrap(input)?;
    if take(&mut data,4)? != [255,79,255,81] { return Err(bad("missing SOC or SIZ")); }
    let g = grid(segment(&mut data)?)?;
    if let Some(h) = &header { h.check([g.w,g.h,g.n],g.depth)?; }
    let sizes = g.sampling[..g.n].iter().map(|&(x,y)| (g.w.div_ceil(x),g.h.div_ceil(y))).collect();
    Ok(match header { Some(h) => h.of_channels(sizes), None => sizes })
}

pub fn decode(input: &[u8]) -> R<Image> {
    let (mut data,header) = boxes::unwrap(input)?;
    if take(&mut data,4)? != [255,79,255,81] { return Err(bad("missing SOC or SIZ")); }
    let g = grid(segment(&mut data)?)?;
    if let Some(h) = &header { h.check([g.w,g.h,g.n],g.depth)?; }
    let (mut cod, mut qcd) = (None,None);
    let mut ppm = Vec::new();
    let mut ppm_index = 0;
    let mut coc = [None;4];
    let mut qcc = [None;4];
    while !data.starts_with(&[255,144]) {
        let m = get16(take(&mut data,2)?);
        if (0xff30..=0xff3f).contains(&m) { continue; }
        let d = segment(&mut data)?;
        match m {
            0xff52 if cod.is_none() => cod = Some(d),
            0xff5c if qcd.is_none() => qcd = Some(d),
            0xff52 | 0xff5c => return Err(bad("duplicate COD or QCD")),
            0xff53 | 0xff5d => {
                if d.len() < 2 || d[0] as usize >= g.n { return Err(bad("COC or QCC index")); }
                let dest = if m == 0xff53 { &mut coc } else { &mut qcc };
                if dest[d[0] as usize].replace(&d[1..]).is_some() { return Err(bad("duplicate COC or QCC")); }
            }
            0xff60 => {
                if d.len() < 2 || d[0] as usize != ppm_index { return Err(bad("PPM order")); }
                ppm_index += 1;
                ppm.extend_from_slice(&d[1..]);
            }
            0xff55 | 0xff57 | 0xff64 => {}
            _ => return Err(feature(&format!("main header marker {m:04X}"))),
        }
    }
    let cod = cod.filter(|d| d.len() >= 10).ok_or_else(|| bad("missing or short COD"))?;
    let qcd = qcd.ok_or_else(|| bad("missing QCD"))?;
    let mut params = Vec::new();
    for i in 0..g.n {
        let mut c = cod.to_vec();
        if let Some(override_style) = coc[i] {
            if override_style[0] > 1 { return Err(bad("COC style")); }
            c[0] = (c[0] & 6) | override_style[0];
            c.truncate(5);
            c.extend_from_slice(&override_style[1..]);
        }
        params.push(parameters(&c,qcc[i].unwrap_or(qcd),g)?);
    }
    let parts = tiles(data,g,&ppm)?;
    if parts.iter().any(|t| t.quant.is_some()) && coc.iter().any(Option::is_some) {
        return Err(feature("tile QCD combined with component COD overrides"));
    }
    boxes::finish(header,reconstruct(g,&params,cod,&parts)?)
}
