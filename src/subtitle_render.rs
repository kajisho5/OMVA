//! One top-left anchored ASS run at script resolution. Colors use straight RGBA.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

fn area(w:usize,h:usize) -> R<usize> {
    let n = w.checked_mul(h).ok_or_else(|| bad("subtitle area overflow"))?;
    if n==0 { return Err(bad("empty subtitle surface")); }
    if n>1<<24 { return Err(no("subtitle surface exceeds 2^24 pixels")); }
    Ok(n)
}

fn number(s:&str) -> R<f64> {
    let x = s.trim().parse::<f64>().map_err(|_| bad("invalid ASS number"))?;
    if !(-1e8..=1e8).contains(&x) { return Err(bad("ASS number outside supported range")); }
    Ok(x)
}

fn list(s:&str) -> R<Vec<f64>> {
    let inner = s.strip_prefix('(').and_then(|v| v.strip_suffix(')')).ok_or_else(|| bad("missing ASS parentheses"))?;
    inner.split(',').map(number).collect()
}

#[derive(Clone,Copy)]
pub struct Colors {
    pub primary:[u8;4],pub secondary:[u8;4],pub outline:[u8;4],pub shadow:[u8;4],
}

struct Style {
    x:f64,y:f64,sx:f64,sy:f64,angle:f64,border:usize,shadow:[i32;2],blur:f64,
    opacity:f64,highlight:f64,clip:Option<([f64;4],bool)>,
}

fn parse(tags:&str,time:f64,duration:f64) -> R<Style> {
    if tags.len()>4096 { return Err(no("ASS override block exceeds 4096 bytes")); }
    let mut s = Style { x:0.,y:0.,sx:1.,sy:1.,angle:0.,border:0,shadow:[0,0],blur:0.,
        opacity:1.,highlight:1.,clip:None };
    if tags.is_empty() { return Ok(s); }
    let body = tags.strip_prefix('{').and_then(|t| t.strip_suffix('}')).and_then(|t| t.strip_prefix('\\'))
        .ok_or_else(|| bad("expected one ASS override block"))?;
    let mut positioned = false;
    let mut faded = false;
    for tag in body.split('\\') {
        let end = tag.find(|c:char| !c.is_ascii_alphabetic()).unwrap_or(tag.len());
        let (name,arg) = tag.split_at(end);
        if matches!(name,"move"|"pos") {
            if positioned { return Err(bad("multiple ASS positions")); }
            positioned = true;
        }
        match name {
            "pos" => {
                let v = list(arg)?;
                let [x,y] = v[..] else { return Err(bad("pos needs two coordinates")); };
                (s.x,s.y) = (x,y);
            }
            "move" => {
                let mut v = list(arg)?;
                if v.len()==4 { v.extend([0.,duration]); }
                let [x,y,u,w,a,b] = v[..] else { return Err(bad("invalid move parameters")); };
                if a<0. || b<=a { return Err(bad("invalid move times")); }
                let f = ((time-a)/(b-a)).clamp(0.,1.);
                (s.x,s.y) = (x+(u-x)*f,y+(w-y)*f);
            }
            "fr"|"frz" => s.angle = number(arg)?%360.,
            "fscx" => s.sx = number(arg)?/100.,
            "fscy" => s.sy = number(arg)?/100.,
            "bord" => {
                let v = number(arg)?;
                if !(0.0..=16.).contains(&v) || v.fract()!=0. { return Err(no("border requires integer 0 to 16")); }
                s.border = v as usize;
            }
            "shad"|"xshad"|"yshad" => {
                let v = number(arg)?;
                if v.fract()!=0. || (name=="shad" && v<0.) { return Err(no("unsupported shadow offset")); }
                if name!="yshad" { s.shadow[0] = v as i32; }
                if name!="xshad" { s.shadow[1] = v as i32; }
            }
            "blur" => s.blur = number(arg)?,
            "clip"|"iclip" => {
                if s.clip.is_some() { return Err(no("multiple ASS clips")); }
                let v = list(arg)?;
                let [x,y,u,w] = v[..] else { return Err(no("only rectangular clips are supported")); };
                if u<x || w<y { return Err(bad("reversed clip rectangle")); }
                s.clip = Some(([x,y,u,w],name=="iclip"));
            }
            "fad" => {
                if faded { return Err(no("multiple ASS fades")); }
                faded = true;
                let v = list(arg)?;
                let [a,b] = v[..] else { return Err(bad("fad needs two times")); };
                if a<0. || b<0. || a+b>duration { return Err(bad("invalid fade times")); }
                s.opacity = if time<a { time/a } else if time>duration-b { (duration-time)/b } else { 1. };
            }
            "kf"|"K" => {
                let cs = number(arg)?;
                if cs<=0. { return Err(bad("karaoke duration must be positive")); }
                s.highlight = (time/(10.*cs)).min(1.);
            }
            "an" if arg=="7" => {}
            _ => return Err(no(&format!("unsupported ASS tag {name}"))),
        }
    }
    if !(0.001..=100.).contains(&s.sx) || !(0.001..=100.).contains(&s.sy) ||
        !(s.blur==0. || (0.01..=8.).contains(&s.blur)) {
        return Err(no("unsupported ASS scale or Gaussian blur"));
    }
    Ok(s)
}

/// Rasterize a single closed ASS m/l path at drawing scale 1.
pub fn drawing(w:usize,h:usize,path:&str) -> R<Vec<u8>> {
    let n = area(w,h)?;
    if path.len()>65536 { return Err(no("ASS drawing exceeds 64 KiB")); }
    let mut tokens = path.split_whitespace();
    if tokens.next()!=Some("m") { return Err(no("drawing must start with m")); }
    let x = tokens.next().ok_or_else(|| bad("missing move abscissa"))?;
    let y = tokens.next().ok_or_else(|| bad("missing move ordinate"))?;
    let mut points = vec![(number(x)?,number(y)?)];
    if tokens.next()!=Some("l") { return Err(no("expected a line after the move")); }
    let mut first = true;
    while let Some(t) = tokens.next() {
        if first && t=="l" { return Err(bad("missing first line endpoint")); }
        first = false;
        let x = if t=="l" { tokens.next().ok_or_else(|| bad("missing line endpoint"))? } else { t };
        if x.starts_with(|v:char| v.is_ascii_alphabetic()) { return Err(no("only polygon lines are supported")); }
        let y = tokens.next().ok_or_else(|| bad("missing drawing ordinate"))?;
        points.push((number(x)?,number(y)?));
    }
    if points.len()<3 { return Err(bad("polygon needs at least three points")); }
    if points.len() as u64*n as u64>200_000_000 { return Err(no("polygon exceeds raster work limit")); }
    let mut mask = vec![0;n];
    for (i,v) in mask.iter_mut().enumerate() {
        let (x,y) = ((i%w) as f64+0.5,(i/w) as f64+0.5);
        let mut inside = false;
        let mut prev = points[points.len()-1];
        for &(u,t) in &points {
            let (a,b) = prev;
            if (b>y)!=(t>y) && x<a+(y-b)*(u-a)/(t-b) { inside = !inside; }
            prev = (u,t);
        }
        if inside { *v = 255; }
    }
    Ok(mask)
}

fn blur(mask:&mut Vec<u8>,w:usize,h:usize,sigma:f64) {
    let radius = (sigma*3.).ceil() as isize;
    let kernel:Vec<_> = (-radius..=radius).map(|i| {
        math::exp2(-(i*i) as f64*std::f64::consts::LOG2_E/(2.*sigma*sigma))
    }).collect();
    let norm = kernel.iter().sum::<f64>();
    let mut temp = vec![0;mask.len()];
    for (step,size) in [(1,w),(w,h)] {
        for (i,v) in temp.iter_mut().enumerate() {
            let x = (i/step%size) as isize;
            let mut sum = 0.;
            for (d,&weight) in (-radius..=radius).zip(&kernel) {
                if (0..size as isize).contains(&(x+d)) {
                    sum += mask[(i as isize+d*step as isize) as usize] as f64*weight;
                }
            }
            *v = (sum/norm).round() as u8;
        }
        std::mem::swap(mask,&mut temp);
    }
}

fn over(pixel:&mut [u8;4],color:[u8;4],mask:u8) {
    let a = color[3] as u64*mask as u64;
    let front = a*255;
    let back = (65025-a)*pixel[3] as u64;
    let alpha = front+back;
    if alpha==0 { return; }
    for k in 0..3 {
        pixel[k] = ((front*color[k] as u64+back*pixel[k] as u64+alpha/2)/alpha) as u8;
    }
    pixel[3] = ((alpha+32512)/65025) as u8;
}

/// Draw one syllable or polygon mask. Times are relative milliseconds.
/// Canvas and mask dimensions are (width,height). The event ends exclusively.
pub fn render(canvas:(usize,usize),source:(usize,usize),mask:&[u8],tags:&str,
              colors:Colors,time_ms:u32,duration_ms:u32) -> R<Vec<[u8;4]>> {
    let (w,h) = canvas;
    let (mw,mh) = source;
    let n = area(w,h)?;
    if mask.len()!=area(mw,mh)? || duration_ms==0 { return Err(bad("invalid ASS mask length or duration")); }
    let s = parse(tags,time_ms as f64,duration_ms as f64)?;
    let r = s.border;
    if time_ms<duration_ms && n as u64*(2*r+1) as u64*(2*r+1) as u64>600_000_000 {
        return Err(no("ASS outline exceeds raster work limit"));
    }
    let mut out = vec![[0;4];n];
    if time_ms>=duration_ms { return Ok(out); }
    let (cos,sin) = math::turn(s.angle/180.);
    let mut fill = vec![0;n];
    let mut highlight = if s.highlight<1. { vec![false;n] } else { Vec::new() };
    for (i,a) in fill.iter_mut().enumerate() {
        let (dx,dy) = ((i%w) as f64+0.5-s.x,(i/w) as f64+0.5-s.y);
        let u = (cos*dx-sin*dy)/s.sx;
        let v = (sin*dx+cos*dy)/s.sy;
        if u>=0. && v>=0. && u<mw as f64 && v<mh as f64 {
            *a = mask[v as usize*mw+u as usize];
        }
        if s.highlight<1. { highlight[i] = s.highlight>0. && u<s.highlight*mw as f64; }
    }
    let mut edge = fill.clone();
    if r>0 {
        for (i,&a) in fill.iter().enumerate() {
            if a==0 { continue; }
            let (x,y) = (i%w,i/w);
            for j in y.saturating_sub(r)..=(y+r).min(h-1) {
                for k in x.saturating_sub(r)..=(x+r).min(w-1) {
                    if j.abs_diff(y).pow(2)+k.abs_diff(x).pow(2)<=r*r {
                        edge[j*w+k] = edge[j*w+k].max(a);
                    }
                }
            }
        }
    }
    if s.blur>0. { blur(&mut edge,w,h,s.blur); }
    for (i,pixel) in out.iter_mut().enumerate() {
        let (x,y) = ((i%w) as i32,(i/w) as i32);
        if let Some(([l,t,right,bottom],invert)) = s.clip {
            let (a,b) = (x as f64+0.5,y as f64+0.5);
            if (a>=l && a<right && b>=t && b<bottom)==invert { continue; }
        }
        if s.shadow!=[0,0] {
            let (a,b) = (x-s.shadow[0],y-s.shadow[1]);
            if a>=0 && b>=0 && a<w as i32 && b<h as i32 {
                over(pixel,colors.shadow,edge[b as usize*w+a as usize]);
            }
        }
        if r>0 { over(pixel,colors.outline,edge[i]); }
        let color = if highlight.is_empty() || highlight[i] { colors.primary } else { colors.secondary };
        over(pixel,color,if r==0 { edge[i] } else { fill[i] });
        pixel[3] = (pixel[3] as f64*s.opacity).round() as u8;
        if pixel[3]==0 { *pixel = [0;4]; }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_line_properties() {
        for tags in [r"{\clip(0,0,1,1)\iclip(1,1,2,2)}",r"{\iclip(0,0,1,1)\clip(0,0,1,1)}",
                     r"{\clip(0,0,1,1)\clip(0,0,1,1)}",r"{\fad(0,0)\fad(2,3)}",
                     r"{\pos(1,1)\move(1,1,2,2)}"] {
            assert!(parse(tags,0.,100.).is_err(),"{tags}");
        }
        assert!(parse(r"{\fad(1,2)\iclip(0,0,1,1)}",1.,100.).is_ok());
    }

    #[test]
    fn polygons_need_a_move_and_a_line() {
        assert_eq!(drawing(2,2,"m 0 0 l 2 0 0 2").unwrap(),[255,0,0,0]);
        for bad_path in ["m l 0 0 1 0 1 1","m 0 0 1 0 1 1","m 0 0 l 1 0 l","m 0 0 l 1 0"] {
            assert!(drawing(2,2,bad_path).is_err());
        }
        for path in ["m 0 0 l 2 0 2 2 0 2","m 0 0 l 2 0 l 2 2 l 0 2"] {
            assert_eq!(drawing(3,2,path).unwrap(),[255,255,0,255,255,0]);
        }
    }

    #[test]
    fn clipped_coverage_and_timing() {
        let c = Colors {primary:[12,24,36,255],secondary:[0,0,0,255],outline:[0;4],shadow:[0;4]};
        let draw = |tags,t| render((3,1),(2,1),&[255,128],tags,c,t,100).unwrap();
        assert_eq!(draw(r"{\pos(1,0)\clip(1,0,2,1)}",0),[[0;4],c.primary,[0;4]]);
        assert_eq!(draw(r"{\fad(50,50)}",25)[1],[12,24,36,64]);
        assert_eq!(draw(r"{\fad(50,50)}",75)[0],[12,24,36,128]);
        assert_eq!(draw("",100),[[0;4];3]);
    }
}
