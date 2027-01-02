use super::*;

pub fn select<T>(frames:&[T],mut keep:impl FnMut(usize,&T)->bool) -> Vec<&T> {
    frames.iter().enumerate().filter_map(|(i,f)| keep(i,f).then_some(f)).collect()
}
pub fn trim<T>(frames:&[T],start:usize,end:usize) -> R<&[T]> {
    frames.get(start..end).ok_or_else(|| bad("invalid trim interval"))
}
pub fn setpts(pts:i64,origin:i64,num:i64,den:i64,offset:i64) -> R<i64> {
    if den<=0 { return Err(bad("invalid time base")); }
    let t = (i128::from(pts)-i128::from(origin))*i128::from(num)/i128::from(den);
    t.checked_add(i128::from(offset)).and_then(|x| x.try_into().ok()).ok_or_else(||bad("PTS overflow"))
}
pub fn framestep<T>(frames:&[T],step:usize) -> R<Vec<&T>> {
    if step==0 { return Err(bad("zero frame step")); }
    Ok(frames.iter().step_by(step).collect())
}
pub fn segment<'a,T>(frames:&'a [T],cuts:&[usize]) -> R<Vec<&'a [T]>> {
    let mut start = 0;
    let mut result = vec![];
    for &end in cuts {
        if end<=start || end>=frames.len() { return Err(bad("segment boundaries")); }
        result.push(&frames[start..end]);
        start=end;
    }
    result.push(&frames[start..]);
    Ok(result)
}
pub fn tpad<T>(frames:&[T],start:usize,end:usize) -> R<Vec<&T>> {
    if frames.is_empty() || start.saturating_add(end)>1_000_000 { return Err(limit("invalid padding or empty input")); }
    Ok(std::iter::repeat_n(&frames[0],start).chain(frames).chain(std::iter::repeat_n(&frames[frames.len()-1],end)).collect())
}
pub fn shuffleframes<'a,T>(frames:&'a [T],order:&[Option<usize>]) -> R<Vec<&'a T>> {
    let n = order.len();
    if n==0 || !frames.len().is_multiple_of(n) || order.iter().flatten().any(|&i| i>=n) {
        return Err(bad("frame mapping or incomplete group"));
    }
    Ok(frames.chunks_exact(n).flat_map(|group| order.iter().flatten().map(|&i| &group[i])).collect())
}
pub(super) fn shuffle<T>(s:&mut [T],seed:&mut u32) {
    for j in (1..s.len()).rev() {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        s.swap(j,((u64::from(*seed)*(j as u64+1))>>32) as usize);
    }
}
pub fn random<T>(frames:&[T],cache:usize,mut seed:u32) -> R<Vec<&T>> {
    if !(2..=512).contains(&cache) { return Err(bad("frame cache size")); }
    let mut out:Vec<_> = frames.iter().collect();
    for group in out.chunks_mut(cache) { shuffle(group,&mut seed); }
    Ok(out)
}

#[derive(Clone,Copy)]
pub enum Pack { Horizontal,Vertical,Lines,Columns }
pub fn framepack(a:&Plane,b:&Plane,mode:Pack) -> R<Plane> {
    a.same(b)?;
    let hor = matches!(mode,Pack::Horizontal|Pack::Columns);
    let w = if hor {2*a.w} else {a.w};
    let h = if hor {a.h} else {2*a.h};
    let mut d = Vec::with_capacity(area(w,h)?);
    for y in 0..h {
        for x in 0..w {
            let (p,i,j) = match mode {
                Pack::Horizontal=>(x/a.w,x%a.w,y),Pack::Vertical=>(y/a.h,x,y%a.h),
                Pack::Lines=>(y%2,x,y/2),Pack::Columns=>(x%2,x/2,y),
            };
            d.push([a,b][p].at(i,j));
        }
    }
    Plane::new(w,h,a.depth,d)
}
pub fn tinterlace(odd:&Plane,even:&Plane) -> R<Plane> { framepack(odd,even,Pack::Lines) }

pub fn field(p:&Plane,bottom:bool) -> R<Plane> {
    let mut d = vec![];
    for row in p.data.chunks_exact(p.w).skip(usize::from(bottom)).step_by(2) { d.extend(row); }
    Plane::new(p.w,d.len()/p.w,p.depth,d)
}
pub fn fieldhint(top:&Plane,bottom:&Plane) -> R<Plane> {
    top.same(bottom)?;
    Ok(top.map(|x,y| [top,bottom][y%2].at(x,y).into()))
}
pub fn phase(previous:&Plane,current:&Plane,delay_bottom:bool) -> R<Plane> {
    if delay_bottom { fieldhint(current,previous) } else { fieldhint(previous,current) }
}
pub fn repeatfields(p:&Plane,bottom_first:bool,repeat:bool) -> R<Vec<Plane>> {
    let mut fields = vec![field(p,bottom_first)?,field(p,!bottom_first)?];
    if repeat { fields.push(fields[0].clone()); }
    Ok(fields)
}
pub fn il(p:&Plane,inverse:bool) -> Plane {
    let mut out = p.clone();
    for y in 0..p.h {
        let row = y/2+y%2*p.h.div_ceil(2);
        let (src,dst) = if inverse {(row,y)} else {(y,row)};
        out.data[dst*p.w..(dst+1)*p.w].copy_from_slice(&p.data[src*p.w..(src+1)*p.w]);
    }
    out
}
pub fn tblend(a:&Plane,b:&Plane) -> R<Plane> {
    a.same(b)?;
    Ok(a.map(|x,y| (f64::from(a.at(x,y))+f64::from(b.at(x,y)))*0.5))
}

// Compare the squared distance to the mean histogram. Two passes keep
// storage independent of the number of frames.
pub fn thumbnail(frames:&[Plane]) -> R<usize> {
    let p = frames.first().ok_or_else(|| bad("empty thumbnail batch"))?;
    let histogram = |f:&Plane| {
        let mut bins = [0.0;256];
        for &v in &f.data { bins[usize::from(v>>(p.depth-8))] += 1.0; }
        bins
    };
    let mut mean = [0.0;256];
    for f in frames {
        p.same(f)?;
        for (m,x) in mean.iter_mut().zip(histogram(f)) { *m += x/frames.len() as f64; }
    }
    let mut best = (f64::INFINITY,0);
    for (i,f) in frames.iter().enumerate() {
        let d = histogram(f).iter().zip(mean).map(|(x,m)| (x-m)*(x-m)).sum::<f64>();
        if d<best.0 { best=(d,i); }
    }
    Ok(best.1)
}
