use super::*;
use crate::math::{sin_pi,cos_pi};

/// Count isolated bits against the majority of the eight surrounding samples.
/// Return the count and optionally replace only that bit.
pub fn bitplanenoise(p:&Plane,bit:u8,filter:bool) -> R<(usize,Plane)> {
    if bit==0 || bit>p.depth { return Err(bad("bit plane index")); }
    let mask = 1<<(bit-1);
    let mut count = 0;
    let out = p.map(|x,y| {
        let v = p.at(x,y);
        let (mut n,mut changed) = (0,0);
        for j in y.saturating_sub(1)..=(y+1).min(p.h-1) {
            for i in x.saturating_sub(1)..=(x+1).min(p.w-1) {
                if (i,j)==(x,y) { continue; }
                n+=1;
                changed+=usize::from((v^p.at(i,j))&mask!=0);
            }
        }
        let noisy = changed*2>n;
        count+=usize::from(noisy);
        f64::from(if noisy && filter {v^mask} else {v})
    });
    Ok((count,out))
}

/// Nearest source patch in Euclidean component space, absolute replacement.
pub fn colormap(input:&[[u16;3]],patches:&[([u16;3],[u16;3])]) -> R<Vec<[u16;3]>> {
    if !(1..=64).contains(&patches.len()) { return Err(bad("color patch count")); }
    let mut out = vec![];
    for color in input {
        let mut best = (u64::MAX,*color);
        for &(from,to) in patches {
            let d = (0..3).map(|i| u64::from(color[i].abs_diff(from[i])).pow(2)).sum();
            if d<best.0 { best=(d,to); }
        }
        out.push(best.1);
    }
    Ok(out)
}

pub fn limitdiff(a:&Plane,b:&Plane,threshold:f64,elasticity:f64) -> R<Plane> {
    a.same(b)?;
    if !(0.0..=1.0).contains(&threshold) || !(1.0..=10.0).contains(&elasticity) { return Err(bad("difference thresholds")); }
    let t = threshold*f64::from(a.max());
    Ok(a.map(|x,y| {
        let l = f64::from(a.at(x,y));
        let r = f64::from(b.at(x,y));
        let d = (l-r).abs();
        if d<=t {l} else if d>=t*elasticity {r} else {l+(r-l)*(d-t)/(t*(elasticity-1.0))}
    }))
}

pub fn multiply(a:&Plane,b:&Plane,scale:f64,offset:f64) -> R<Plane> {
    a.same(b)?;
    if !(0.0..=9.0).contains(&scale) || !(-1.0..=1.0).contains(&offset) { return Err(bad("multiply scale or offset")); }
    Ok(a.map(|x,y| f64::from(a.at(x,y))*(f64::from(b.at(x,y))/f64::from(b.max())+offset)*scale))
}

pub fn dblur(p:&Plane,radius:usize,degrees:f64) -> R<Plane> {
    if !degrees.is_finite() || degrees.abs()>360.0 || radius>1024 || radius>100_000_000/p.data.len() {
        return Err(limit("directional blur radius or angle"));
    }
    let dx = cos_pi(degrees/180.0);
    let dy = sin_pi(degrees/180.0);
    Ok(p.map(|x,y| {
        let mut sum = 0u64;
        for i in -(radius as i32)..=radius as i32 {
            let u = (x as f64+dx*f64::from(i)).round().clamp(0.0,(p.w-1) as f64);
            let v = (y as f64+dy*f64::from(i)).round().clamp(0.0,(p.h-1) as f64);
            sum+=u64::from(p.at(u as usize,v as usize));
        }
        sum as f64/(2*radius+1) as f64
    }))
}

pub fn varblur(p:&Plane,radii:&Plane,max_radius:usize) -> R<Plane> {
    p.same(radii)?;
    if max_radius>4096 { return Err(limit("variable blur radius")); }
    let stride = p.w+1;
    let mut sums = vec![0u64;area(stride,p.h+1)?];
    for y in 0..p.h {
        let mut row = 0;
        for x in 0..p.w {
            row+=u64::from(p.at(x,y));
            sums[(y+1)*stride+x+1]=sums[y*stride+x+1]+row;
        }
    }
    Ok(p.map(|x,y| {
        let r = usize::from(radii.at(x,y))*max_radius/usize::from(p.max());
        let (l,t) = (x.saturating_sub(r),y.saturating_sub(r));
        let (u,v) = ((x+r+1).min(p.w),(y+r+1).min(p.h));
        let sum = sums[v*stride+u]+sums[t*stride+l]-sums[t*stride+u]-sums[v*stride+l];
        sum as f64/((u-l)*(v-t)) as f64
    }))
}

pub fn shufflepixels(p:&Plane,mut seed:u32,inverse:bool) -> Plane {
    let mut order:Vec<_> = (0..p.data.len()).collect();
    shuffle(&mut order,&mut seed);
    let mut out = p.clone();
    for (i,j) in order.into_iter().enumerate() {
        if inverse { out.data[j]=p.data[i]; } else { out.data[i]=p.data[j]; }
    }
    out
}

/// A palette of 256 RGB entries in row-major order, 16 by 16 swatches.
pub fn showpalette(colors:&[[u16;3];256],side:usize) -> R<Vec<[u16;3]>> {
    if !(1..=128).contains(&side) { return Err(limit("palette swatch size")); }
    let w = side*16;
    Ok((0..w*w).map(|i| colors[(i/w/side)*16+i%w/side]).collect())
}

pub fn cover_rect(p:&Plane,x:usize,y:usize,cover:&Plane) -> R<Plane> {
    if p.depth!=cover.depth || x>p.w || y>p.h || cover.w>p.w-x || cover.h>p.h-y { return Err(bad("cover rectangle")); }
    let mut out = p.clone();
    for j in 0..cover.h {
        let i = (y+j)*p.w+x;
        out.data[i..i+cover.w].copy_from_slice(&cover.data[j*cover.w..(j+1)*cover.w]);
    }
    Ok(out)
}

/// Fill one boundary layer at a time, using only known four-neighbours.
pub fn removelogo(p:&Plane,mask:&[bool]) -> R<Plane> {
    if mask.len()!=p.data.len() || mask.iter().all(|&v| v) { return Err(bad("logo mask extent")); }
    let mut pending = mask.to_vec();
    let mut out = p.clone();
    let neighbors = |i:usize| [i.wrapping_sub(p.w),i+p.w,if i.is_multiple_of(p.w) {usize::MAX} else {i-1},
        if (i+1).is_multiple_of(p.w) {usize::MAX} else {i+1}];
    let mut queue = std::collections::VecDeque::new();
    for (i,&v) in mask.iter().enumerate() {
        if v && neighbors(i).iter().any(|&j| mask.get(j)==Some(&false)) { queue.push_back(i); }
    }
    while let Some(i) = queue.pop_front() {
        if !pending[i] { continue; }
        let (mut n,mut sum) = (0,0u32);
        for j in neighbors(i) {
            if j>=mask.len() { continue; }
            if pending[j] { queue.push_back(j); }
            else { n+=1; sum+=u32::from(out.data[j]); }
        }
        if n==0 { return Err(bad("isolated mask")); }
        out.data[i]=((sum+n/2)/n) as u16;
        pending[i]=false;
    }
    Ok(out)
}

/// Normalized cross-correlation for all valid top-left positions.
pub fn xcorrelate(p:&Plane,t:&Plane) -> R<Vec<f64>> {
    if p.depth!=t.depth || p.w<t.w || p.h<t.h { return Err(bad("template size or depth")); }
    let n = (p.w-t.w+1)*(p.h-t.h+1);
    if n>100_000_000/t.data.len() { return Err(limit("template search cost")); }
    let norm = t.data.iter().map(|&v| u64::from(v).pow(2)).sum::<u64>();
    if norm==0 { return Err(bad("zero norm template")); }
    let mut result = Vec::with_capacity(n);
    for y in 0..=p.h-t.h {
        for x in 0..=p.w-t.w {
            let (mut energy,mut dot) = (0u64,0u64);
            for (i,&v) in t.data.iter().enumerate() {
                let a = u64::from(p.at(x+i%t.w,y+i/t.w));
                energy+=a*a;
                dot+=a*u64::from(v);
            }
            result.push(if energy==0 {0.0} else {dot as f64/((norm as f64)*(energy as f64)).sqrt()});
        }
    }
    Ok(result)
}

pub fn find_rect(p:&Plane,t:&Plane,min_score:f64) -> R<Option<(usize,usize,f64)>> {
    if !(0.0..=1.0).contains(&min_score) { return Err(bad("template threshold")); }
    let scores = xcorrelate(p,t)?;
    let w = p.w-t.w+1;
    Ok(scores.into_iter().enumerate().filter(|(_,s)| *s>=min_score)
       .max_by(|a,b| a.1.total_cmp(&b.1)).map(|(i,s)| (i%w,i/w,s)))
}

/// Exhaustive sum of absolute differences. Return offsets in raster block order.
pub fn mestimate(a:&Plane,b:&Plane,block:usize,radius:usize) -> R<Vec<(i32,i32)>> {
    a.same(b)?;
    if block==0 || block>1024 || radius>128 || a.data.len()>250_000_000/(2*radius+1).pow(2) {
        return Err(limit("motion search size"));
    }
    let mut out = vec![];
    for y in (0..a.h).step_by(block) {
        for x in (0..a.w).step_by(block) {
            let (w,h) = (block.min(a.w-x),block.min(a.h-y));
            let mut best = (u64::MAX,usize::MAX,0,0);
            for v in y.saturating_sub(radius)..=(y+radius).min(a.h-h) {
                for u in x.saturating_sub(radius)..=(x+radius).min(a.w-w) {
                    let mut sad = 0;
                    for j in 0..h {
                        for i in 0..w { sad+=u64::from(a.at(x+i,y+j).abs_diff(b.at(u+i,v+j))); }
                    }
                    best=best.min((sad,u.abs_diff(x)+v.abs_diff(y),u as i32-x as i32,v as i32-y as i32));
                }
            }
            out.push((best.2,best.3));
        }
    }
    Ok(out)
}
