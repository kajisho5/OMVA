use super::{bad,limit,Frame,Format,Layout,R,render};

/// Straight RGB or full-range BT.709 components, normalized to the sample peak.
pub type Colour = [f64;3];

fn unit(x:f64) -> R<()> {
    if (0.0..=1.0).contains(&x) { Ok(()) } else { Err(bad("expected a fraction in 0..=1")) }
}

fn encode(f:Format,[r,g,b]:Colour) -> Colour {
    if f.layout==Layout::Rgb { return [r,g,b]; }
    let y = 0.2126*r+0.7152*g+0.0722*b;
    let mid = f64::from(1u32<<(f.depth-1))/f64::from(f.peak());
    [y,mid+(b-y)/1.8556,mid+(r-y)/1.5748]
}

fn rgb(f:Format,[y,u,v]:Colour) -> Colour {
    if f.layout==Layout::Rgb { return [y,u,v]; }
    let mid = f64::from(1u32<<(f.depth-1))/f64::from(f.peak());
    let b = y+(u-mid)*1.8556;
    let r = y+(v-mid)*1.5748;
    [r,(y-0.2126*r-0.0722*b)/0.7152,b].map(|x| x.clamp(0.0,1.0))
}

fn mix(a:Colour,b:Colour,t:f64) -> Colour {
    std::array::from_fn(|i| a[i]+t*(b[i]-a[i]))
}

#[derive(Clone,Copy)]
pub enum Blend { Normal, Multiply, Screen, Difference, Darken, Lighten }

/// Source over an opaque background. Optional straight alpha has one sample
/// per source pixel at the source depth, including off-canvas pixels.
pub fn overlay(base:&Frame,src:&Frame,origin:(i32,i32),alpha:Option<&[u16]>,opacity:f64,mode:Blend) -> R<Frame> {
    base.validate()?;
    src.validate()?;
    unit(opacity)?;
    let (f,s) = (base.format,src.format);
    if alpha.is_some_and(|p| p.len()!=s.width*s.height || p.iter().any(|&x| x>s.peak())) {
        return Err(bad("invalid source alpha plane"));
    }
    if matches!(mode,Blend::Normal) && origin==(0,0) && f==s && alpha.is_none() {
        return Ok(crossfade(base,src,opacity));
    }
    render(f,|x,y| {
        let a = base.pixel(x,y);
        let u = (x as i64-i64::from(origin.0)) as usize;
        let v = (y as i64-i64::from(origin.1)) as usize;
        if u>=s.width || v>=s.height { return a; }
        let t = opacity*alpha.map_or(1.0,|p| f64::from(p[v*s.width+u])/f64::from(s.peak()));
        let b = src.pixel(u,v);
        if matches!(mode,Blend::Normal) && f.layout==s.layout && f.depth==s.depth { return mix(a,b,t); }
        let back = rgb(f,a);
        let front = rgb(s,b);
        let blended = std::array::from_fn(|i| {
            let (p,q) = (back[i],front[i]);
            match mode {
                Blend::Normal=>q, Blend::Multiply=>p*q, Blend::Screen=>p+q-p*q,
                Blend::Difference=>(p-q).abs(), Blend::Darken=>p.min(q), Blend::Lighten=>p.max(q),
            }
        });
        mix(a,encode(f,blended),t)
    })
}

#[derive(Clone,Copy)]
pub enum Transition { Crossfade, WipeRight, WipeDown, SlideLeft, SlideUp }

// Matching planes share the same sampling grid. Interpolate once per
// stored sample in code units so exact half steps round consistently.
fn crossfade(a:&Frame,b:&Frame,t:f64) -> Frame {
    let planes = std::array::from_fn(|i| {
        a.planes[i].iter().zip(&b.planes[i]).map(|(&x,&y)| {
            let x = f64::from(x);
            (x+t*(f64::from(y)-x)).round() as u16
        }).collect()
    });
    Frame { format:a.format,planes }
}

pub fn transition(a:&Frame,b:&Frame,t:f64,kind:Transition) -> R<Frame> {
    a.validate()?;
    b.validate()?;
    unit(t)?;
    let f = a.format;
    if f!=b.format { return Err(bad("transition formats differ")); }
    if matches!(kind,Transition::Crossfade) { return Ok(crossfade(a,b,t)); }
    let dx = (t*f.width as f64).round() as usize;
    let dy = (t*f.height as f64).round() as usize;
    render(f,|x,y| match kind {
        Transition::WipeRight if x<dx=>b.pixel(x,y),
        Transition::WipeDown if y<dy=>b.pixel(x,y),
        Transition::SlideLeft if x+dx>=f.width=>b.pixel(x+dx-f.width,y),
        Transition::SlideLeft=>a.pixel(x+dx,y),
        Transition::SlideUp if y+dy>=f.height=>b.pixel(x,y+dy-f.height),
        Transition::SlideUp=>a.pixel(x,y+dy),
        _=>a.pixel(x,y),
    })
}

/// Row-major, equal cells. Use one column for a vertical strip.
pub fn tile(inputs:&[&Frame],columns:usize) -> R<Frame> {
    let f = inputs.first().ok_or_else(|| bad("no tiles"))?.format;
    if columns==0 || columns>inputs.len() { return Err(bad("invalid tile columns")); }
    let rows = inputs.len().div_ceil(columns);
    f.check()?;
    let out = Format {
        width:f.width.checked_mul(columns).ok_or_else(|| limit("tile width overflow"))?,
        height:f.height.checked_mul(rows).ok_or_else(|| limit("tile height overflow"))?,..f
    };
    out.check()?;
    for input in inputs {
        if input.format!=f { return Err(bad("tile formats differ")); }
        input.validate()?;
    }
    render(out,|x,y| match inputs.get((y/f.height)*columns+x/f.width) {
        Some(p)=>p.pixel(x%f.width,y%f.height),
        None=>encode(f,[0.0;3]),
    })
}

/// Use squared distance in the plane perpendicular to grey. Remove the
/// projection along the key chroma only where that projection is positive.
pub fn key(input:&Frame,colour:Colour,inner:f64,outer:f64,spill:f64) -> R<(Frame,Vec<u16>)> {
    input.validate()?;
    for c in colour { unit(c)?; }
    unit(spill)?;
    if !(0.0..outer).contains(&inner) || outer>2.0 { return Err(bad("invalid key radii")); }
    let f = input.format;
    let chroma = |p:Colour| p.map(|v| v-(p[0]+p[1]+p[2])/3.0);
    let dot = |p:Colour,q:Colour| p[0]*q[0]+p[1]*q[1]+p[2]*q[2];
    let k = chroma(colour);
    let norm = dot(k,k);
    if norm<1e-12 || outer*outer<=inner*inner { return Err(bad("degenerate key colour or feather")); }
    let mut alpha = vec![0;f.width*f.height];
    let frame = render(f,|x,y| {
        let p = input.pixel(x,y);
        let c = rgb(f,p);
        let d = chroma(c);
        let delta = std::array::from_fn(|i| d[i]-k[i]);
        let t = ((dot(delta,delta)-inner*inner)/(outer*outer-inner*inner)).clamp(0.0,1.0);
        alpha[y*f.width+x] = (t*f64::from(f.peak())).round() as u16;
        let amount = spill*dot(d,k).max(0.0)/norm;
        if amount==0.0 { p } else { encode(f,std::array::from_fn(|i| c[i]-amount*k[i])) }
    })?;
    Ok((frame,alpha))
}

#[derive(Clone,Copy)]
pub enum Paint {
    Fade(f64),
    Border(usize),
    Grid { step:(usize,usize), thickness:usize },
    Vignette(f64),
}

/// Fade or darken toward an RGB colour, or draw opaque lines.
pub fn paint(frame:&Frame,colour:Colour,effect:Paint) -> R<Frame> {
    frame.validate()?;
    let f = frame.format;
    for c in colour { unit(c)?; }
    match effect {
        Paint::Fade(t) | Paint::Vignette(t)=>unit(t)?,
        Paint::Grid { step:(a,b),thickness:n } if n==0 || n>a.min(b)=>return Err(bad("invalid grid spacing")),
        _=>(),
    }
    let target = encode(f,colour);
    render(f,|x,y| {
        let radius = |j:usize,n:usize| (2.0*j as f64+1.0-n as f64)/n as f64;
        let t = match effect {
            Paint::Fade(t)=>t,
            Paint::Border(n)=>f64::from(x<n || y<n || f.width-x<=n || f.height-y<=n),
            Paint::Grid { step:(a,b),thickness:n }=>f64::from(x%a<n || y%b<n),
            Paint::Vignette(t)=>{
                let (u,v) = (radius(x,f.width),radius(y,f.height));
                t*(u*u+v*v)*0.5
            }
        };
        mix(frame.pixel(x,y),target,t)
    })
}

pub enum Pattern { Solid(Colour), Bars, Ramp, Checker(usize) }

pub fn signal(f:Format,pattern:Pattern) -> R<Frame> {
    if let Pattern::Solid(c) = pattern { for v in c { unit(v)?; } }
    if matches!(pattern,Pattern::Checker(0)) { return Err(bad("zero checker size")); }
    render(f,|x,y| encode(f,match pattern {
        Pattern::Solid(c)=>c,
        Pattern::Ramp=>[x as f64/(f.width-1).max(1) as f64;3],
        Pattern::Checker(n)=>[((x/n+y/n)%2) as f64;3],
        Pattern::Bars=>{
            let bits = 7-x*8/f.width;
            [2,4,1].map(|mask| f64::from(bits&mask!=0))
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    const F:Format = Format { width:5,height:3,depth:8,layout:Layout::Rgb };
    fn grey(v:f64) -> Frame { signal(F,Pattern::Solid([v;3])).unwrap() }

    #[test]
    fn alpha_and_clip() {
        let (a,b) = (grey(0.0),grey(1.0));
        let mut mask = [128;15];
        mask[2] = 0;
        let c = overlay(&a,&b,(-1,0),Some(&mask),1.0,Blend::Normal).unwrap();
        assert_eq!(&c.planes[0][..5],&[128,0,128,128,0]);
        assert!(overlay(&a,&b,(0,0),Some(&mask[1..]),1.0,Blend::Normal).is_err());
        assert_eq!(overlay(&a,&b,(0,0),None,1.0,Blend::Multiply).unwrap(),a);
        assert_eq!(overlay(&a,&b,(0,0),None,1.0,Blend::Screen).unwrap(),b);
    }

    #[test]
    fn midpoint_rounds_up_in_both_directions() {
        for layout in [Layout::Rgb,Layout::Yuv444,Layout::Yuv422,Layout::Yuv420] {
            for depth in 8..=16 {
                let f = Format { layout,depth,..F };
                let flat = |v| Frame { format:f,planes:std::array::from_fn(|c| {
                    let (w,h) = f.shape(c);
                    vec![v;w*h]
                }) };
                let (a,b) = (flat(1),flat(32));
                for (x,y) in [(&a,&b),(&b,&a)] {
                    assert_eq!(transition(x,y,0.5,Transition::Crossfade).unwrap(),flat(17));
                    assert_eq!(overlay(x,y,(0,0),None,0.5,Blend::Normal).unwrap(),flat(17));
                }
            }
        }
    }

    #[test]
    fn moves_and_tiles() {
        let a = signal(F,Pattern::Ramp).unwrap();
        let b = grey(0.0);
        let c = transition(&a,&b,0.4,Transition::SlideLeft).unwrap();
        assert_eq!(&c.planes[0][..5],&[128,191,255,0,0]);
        assert_eq!(tile(&[&a,&b],2).unwrap().format.width,10);
        assert_eq!(tile(&[&a,&b],1).unwrap().format.height,6);
        for layout in [Layout::Yuv420,Layout::Yuv422,Layout::Yuv444,Layout::Rgb] {
            for depth in 8..=16 {
                let f = Format { layout,depth,..F };
                let a = signal(f,Pattern::Bars).unwrap();
                let b = signal(f,Pattern::Checker(1)).unwrap();
                for t in [Transition::SlideLeft,Transition::SlideUp,Transition::WipeRight,Transition::WipeDown,Transition::Crossfade] {
                    assert_eq!(transition(&a,&b,0.0,t).unwrap(),a);
                    assert_eq!(transition(&a,&b,1.0,t).unwrap(),b);
                }
                tile(&[&a,&b,&b],2).unwrap().validate().unwrap();
            }
        }
    }

    #[test]
    fn green_key() {
        let k = [0.0,1.0,0.0];
        let green = signal(F,Pattern::Solid(k)).unwrap();
        let (out,a) = key(&green,k,0.01,0.2,1.0).unwrap();
        assert_eq!(a,vec![0;15]);
        assert_eq!(out,grey(1.0/3.0));
        assert_eq!(key(&grey(0.5),k,0.0,0.3,0.0).unwrap().1,vec![255;15]);
        assert!(key(&green,k,0.5,0.2,0.0).is_err());
    }

    #[test]
    fn lines_and_shading() {
        let a = grey(1.0);
        let dark = |p| paint(&a,[0.0;3],p).unwrap().planes[0].clone();
        assert_eq!(dark(Paint::Border(1)).iter().sum::<u16>(),765);
        assert_eq!(dark(Paint::Grid { step:(2,2),thickness:1 }).iter().sum::<u16>(),510);
        let v = dark(Paint::Vignette(1.0));
        assert_eq!(v[7],255);
        assert_eq!(v[0],v[14]);
        assert!(v[2]<v[7]);
        assert!(v[0]<v[1]);
        assert!(paint(&a,[0.0;3],Paint::Grid { step:(0,0),thickness:1 }).is_err());
    }
}
