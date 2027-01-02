//! Adapters for the native-grid geometry, pixel and restoration filters.
use super::{bad,geometry,pixels,restore,Arg,Config,Format,Frame,Layout,Spec};
use geometry::{Stereo,Warp};
use pixels::{Color,Key,Spatial};
use restore::{Smooth,Temporal,Transform};
use crate::R;
use std::borrow::Cow;

pub(super) fn register(out:&mut Vec<Spec>) {
    const MAX:i64 = 1<<25;
    let samples = |name,default| Arg::int(name,0,65535,default,"code values");
    let unit = |name,default| Arg::real(name,0.,1.,default,"fraction");
    let shift = |name| Arg::int(name,i32::MIN.into(),i32::MAX.into(),0,"plane samples");
    out.push(Spec::new("zoom","Zoom about the centre and offset the source on each plane.",1,vec![
        Arg::real("factor",1e-6,1e6,1.,"ratio"),
        Arg::real("pan_x",-1e9,1e9,0.,"plane samples"),Arg::real("pan_y",-1e9,1e9,0.,"plane samples")]));
    out.push(Spec::new("scroll","Translate each plane right and down with wraparound.",1,vec![shift("x"),shift("y")]));
    out.push(Spec::new("shear","Shear horizontally then vertically around the centre.",1,vec![
        Arg::real("horizontal",-100.,100.,0.,"slope"),Arg::real("vertical",-100.,100.,0.,"slope")]));
    out.push(Spec::new("lens","Remap radius r by the factor 1 + k1*r^2 + k2*r^4.",1,vec![
        Arg::real("k1",-100.,100.,0.,"coefficient"),Arg::real("k2",-100.,100.,0.,"coefficient")]));
    out.push(Spec::new("displace","Read image 1 at offsets from images 2 (x) and 3 (y), in plane samples with mid-code zero.",3,vec![]));
    out.push(Spec::new("panorama","Project an equirectangular image to a rectilinear view. Zero dimensions inherit the input size.",1,vec![
        Arg::int("width",0,MAX,0,"pixels"),Arg::int("height",0,MAX,0,"pixels"),
        Arg::real("yaw",-360.,360.,0.,"degrees"),Arg::real("pitch",-90.,90.,0.,"degrees"),
        Arg::real("fov",1.,179.,90.,"horizontal degrees")]));
    out.push(Spec::new("pixel_art","Enlarge by repeating each pixel in both directions.",1,vec![
        Arg::int("factor",1,5792,2,"integer ratio")]));
    out.push(Spec::new("miniature","Blur outside a focus band. First and last are fractions of each plane's height.",1,vec![
        unit("first",0.4),unit("last",0.6),Arg::int("falloff",1,MAX,4,"rows per radius step"),
        Arg::int("radius",0,16,4,"plane samples")]));
    out.push(Spec::new("stereo","Pack left and right eyes, averaging chroma across each output cell.",2,vec![
        Arg::choice("layout","side_by_side|top_bottom|alternating_rows","side_by_side")]));

    let matrix = || Arg::choice("matrix","bt601|bt709|bt2020","bt709");
    let luma = || vec![unit("low",0.5),unit("high",1.),matrix()];
    let hsv = || vec![Arg::real("hue",0.,360.,0.,"degrees"),Arg::real("radius",0.,180.,30.,"degrees"),
        unit("min_s",0.2),unit("min_v",0.),matrix()];
    out.push(Spec::new("luma_key","Mask the inclusive luma interval in white.",1,luma()));
    out.push(Spec::new("hsv_key","Mask a hue range above saturation and value minima in white.",1,hsv()));
    out.push(Spec::new("keep_luma","Desaturate pixels outside an inclusive luma interval.",1,luma()));
    out.push(Spec::new("keep_hsv","Desaturate pixels outside a hue, saturation and value selection.",1,hsv()));
    out.push(Spec::new("monochrome","Remove chroma while preserving luma.",1,vec![]));
    out.push(Spec::new("pseudocolor","Map luma to a blue through green to red gradient.",1,vec![matrix()]));
    out.push(Spec::new("vibrance","Adjust saturation most strongly in muted colours.",1,vec![
        Arg::real("amount",-1.,1.,0.,"ratio"),matrix()]));
    out.push(Spec::new("palette","Quantize to the mean colours of the most populated 5-bit RGB cells.",1,vec![
        Arg::int("limit",1,256,16,"colours")]));
    out.push(Spec::new("palette_use","Replace each colour with the nearest supplied RGB triple.",1,vec![
        Arg::text("colors","1 to 256 whitespace-separated RGB triples, each component in [0,1]","0 0 0 1 1 1","fraction")]));
    out.push(Spec::new("split","Expand one component to a full-size greyscale image.",1,vec![
        Arg::int("plane",0,2,0,"zero-based index")]));
    out.push(Spec::new("join","Join the first components of three images, averaging partial chroma cells.",3,vec![]));
    out.push(Spec::new("map","Evaluate gain*sample + x*column + y*row + bias on each plane, from zero-based coordinates.",1,vec![
        Arg::real("gain",-f64::MAX,f64::MAX,1.,"ratio"),Arg::real("x",-f64::MAX,f64::MAX,0.,"codes per column"),
        Arg::real("y",-f64::MAX,f64::MAX,0.,"codes per row"),Arg::real("bias",-f64::MAX,f64::MAX,0.,"code values")]));
    out.push(Spec::new("sample_lut","Look up each component in an evenly spaced table with linear interpolation.",1,vec![
        Arg::text("table","2 to 65536 whitespace-separated values in [0,1]","0 1","fraction")]));
    out.push(Spec::new("dilate","Take the maximum in a 3x3 neighbourhood.",1,vec![]));
    out.push(Spec::new("erode","Take the minimum in a 3x3 neighbourhood.",1,vec![]));
    out.push(Spec::new("median","Take the median in a 3x3 neighbourhood.",1,vec![]));
    out.push(Spec::new("convolve","Convolve each plane with a 3x3 kernel and extend edge samples.",1,vec![
        Arg::text("kernel","9 whitespace-separated finite weights in row-major order","0 0 0 0 1 0 0 0 0","coefficient")]));
    out.push(Spec::new("sobel","Sum the absolute horizontal and vertical Sobel responses.",1,vec![]));
    out.push(Spec::new("masked_blend","Blend image 1 toward image 2 using the first plane of image 3 as opacity.",3,vec![]));
    out.push(Spec::new("exposure","Scale each plane by two raised to the indicated number of stops.",1,vec![
        Arg::real("stops",-32.,32.,0.,"stops")]));
    out.push(Spec::new("stretch","Stretch each nonconstant plane to the full sample range.",1,vec![]));
    out.push(Spec::new("noise","Add deterministic uniform noise to each component.",1,vec![
        Arg::int("seed",0,u32::MAX.into(),1,"seed"),samples("amplitude",4)]));
    out.push(Spec::new("mosaic","Replace each square block by its rounded mean.",1,vec![
        Arg::int("size",1,MAX,8,"plane samples")]));

    out.push(Spec::new("bilateral","Smooth nearby samples with spatial and range weights.",1,vec![
        Arg::real("spatial",1e-3,1e6,1.,"plane samples"),Arg::real("range",1e-3,1e6,8.,"code values")]));
    out.push(Spec::new("deband","Average 3x3 neighbours within a sample difference limit.",1,vec![samples("limit",4)]));
    out.push(Spec::new("deblock","Smooth small jumps across block boundaries.",1,vec![
        Arg::int("size",2,MAX,8,"plane samples"),samples("limit",8)]));
    out.push(Spec::new("guided","Filter image 1 using local linear fits to image 2.",2,vec![
        Arg::real("epsilon",1e-8,1e12,16.,"squared code values")]));
    out.push(Spec::new("deflicker","Offset each plane of image 1 to match the mean of image 2.",2,vec![]));
    out.push(Spec::new("field_match","Keep one field of image 1 and select the best complement from images 2 and 3 per plane.",3,vec![
        Arg::choice("keep","even|odd","even")]));
    out.push(Spec::new("stabilize","Translate each plane of image 1 to minimize absolute error against image 2.",2,vec![
        Arg::int("radius",0,16,1,"plane samples")]));
    out.push(Spec::new("temporal_mean","Average corresponding samples of three images.",3,vec![]));
    out.push(Spec::new("temporal_median","Take the median of corresponding samples of three images.",3,vec![]));
    out.push(Spec::new("haar","Threshold nonconstant 4x4 Haar coefficients.",1,vec![samples("threshold",8)]));
    out.push(Spec::new("dct","Threshold nonconstant 4x4 cosine coefficients.",1,vec![samples("threshold",8)]));
    out.push(Spec::new("bm3d","Denoise matched pairs of 2x2 blocks in two stages, up to 4 Mi samples per plane.",1,vec![
        Arg::real("sigma",1e-3,65535.,3.,"code values")]));
}

fn numbers(s:&str,max:usize,lo:f64,hi:f64,hint:&str) -> R<Vec<f64>> {
    let mut values = Vec::new();
    for token in s.split_ascii_whitespace() {
        if values.len()==max { return Err(bad(hint)); }
        let v = token.parse().map_err(|_| bad(hint))?;
        if !(lo..=hi).contains(&v) { return Err(bad(hint)); }
        values.push(v);
    }
    if values.is_empty() { return Err(bad(hint)); }
    Ok(values)
}

fn weights(c:&Config) -> R<[f64;9]> {
    let hint = "kernel requires nine finite row-major weights, e.g. 0 0 0 0 1 0 0 0 0";
    numbers(c.s("kernel"),9,-f64::MAX,f64::MAX,hint)?.try_into().map_err(|_| bad(hint))
}

fn colors(c:&Config) -> R<Vec<f64>> {
    let hint = "use 1 to 256 RGB triples with values in [0,1], e.g. colors=0 0 0 1 1 1";
    let rgb = numbers(c.s("colors"),3*256,0.,1.,hint)?;
    if !rgb.len().is_multiple_of(3) { return Err(bad(hint)); }
    Ok(rgb)
}

fn table(c:&Config) -> R<Vec<f64>> {
    let hint = "use 2 to 65536 sample values in [0,1], e.g. table=0 1";
    let t = numbers(c.s("table"),65536,0.,1.,hint)?;
    if t.len()<2 { return Err(bad(hint)); }
    Ok(t)
}

pub(super) fn validate(c:&Config) -> R<()> {
    match c.name.as_str() {
        "convolve" => { weights(c)?; }
        "palette_use" => { colors(c)?; }
        "sample_lut" => { table(c)?; }
        "luma_key"|"keep_luma" if c.f("low")>c.f("high") =>
            return Err(bad("reversed luma interval, use low <= high")),
        "miniature" if c.f("first")>c.f("last") =>
            return Err(bad("reversed focus band, use first <= last")),
        _ => {}
    }
    Ok(())
}

fn components(format:Format,mut run:impl FnMut(usize)->R<Vec<u16>>) -> R<Frame> {
    format.check()?;
    Ok(Frame {format,planes:[run(0)?,run(1)?,run(2)?]})
}

fn grey(format:Format,y:Vec<u16>) -> Frame {
    let planes = if format.layout==Layout::Rgb { [y.clone(),y.clone(),y] } else {
        let (w,h) = format.shape(1);
        let mid = format.peak()/2+1;
        [y,vec![mid;w*h],vec![mid;w*h]]
    };
    Frame {format,planes}
}

fn full(frame:&Frame,k:usize) -> Cow<'_,[u16]> {
    let f = frame.format;
    let (sx,sy) = f.layout.sampling(k);
    let p = &frame.planes[k];
    if (sx,sy)==(1,1) { return Cow::Borrowed(p); }
    let (w,_) = f.shape(k);
    let mut out = Vec::with_capacity(f.width*f.height);
    for y in 0..f.height {
        for x in 0..f.width { out.push(p[y/sy*w+x/sx]); }
    }
    Cow::Owned(out)
}

// A packed chroma cell can cross an eye boundary or end at a partial row.
// Average the real pixels only, with exact half-code ties rounded up.
fn native(f:Format,k:usize,p:Cow<'_,[u16]>) -> Vec<u16> {
    let (sx,sy) = f.layout.sampling(k);
    if (sx,sy)==(1,1) { return p.into_owned(); }
    let (w,h) = f.shape(k);
    let mut out = Vec::with_capacity(w*h);
    for y in (0..f.height).step_by(sy) {
        for x in (0..f.width).step_by(sx) {
            let (mut sum,mut n) = (0u32,0u32);
            for j in y..(y+sy).min(f.height) {
                for i in x..(x+sx).min(f.width) {
                    sum += u32::from(p[j*f.width+i]);
                    n += 1;
                }
            }
            out.push(((sum+n/2)/n) as u16);
        }
    }
    out
}

fn stereo(c:&Config) -> Stereo {
    match c.s("layout") {
        "side_by_side" => Stereo::SideBySide,
        "top_bottom" => Stereo::TopBottom,
        _ => Stereo::AlternatingRows,
    }
}

fn geometry_filter(c:&Config,frames:&[Frame]) -> R<Frame> {
    let f = frames[0].format;
    let name = c.name.as_str();
    let mut output = f;
    match name {
        "stereo" => (output.width,output.height) = stereo(c).dimensions(f.width,f.height)?,
        "pixel_art" => {
            let scale = |n:usize| n.checked_mul(c.i("factor"))
                .ok_or_else(|| bad("pixel art dimension overflow, reduce factor"));
            output.width = scale(f.width)?;
            output.height = scale(f.height)?;
        }
        "panorama" => {
            if c.i("width")>0 { output.width = c.i("width"); }
            if c.i("height")>0 { output.height = c.i("height"); }
        }
        _ => {}
    }
    components(output,|k| {
        if matches!(name,"stereo"|"pixel_art") {
            let p = full(&frames[0],k);
            let left = geometry::Plane::new(f.width,f.height,f.depth,&p)?;
            let data = if name=="stereo" {
                let q = full(&frames[1],k);
                left.stereo(geometry::Plane::new(f.width,f.height,f.depth,&q)?,stereo(c))?
            } else { left.pixel_art(c.i("factor"))? };
            return Ok(native(output,k,Cow::Owned(data)));
        }
        let (w,h) = f.shape(k);
        let p = geometry::Plane::new(w,h,f.depth,&frames[0].planes[k])?;
        match name {
            "zoom" => p.warp(Warp::Zoom{factor:c.f("factor"),pan_x:c.f("pan_x"),pan_y:c.f("pan_y")}),
            "scroll" => p.warp(Warp::Scroll(c.signed("x") as i32,c.signed("y") as i32)),
            "shear" => p.warp(Warp::Shear{horizontal:c.f("horizontal"),vertical:c.f("vertical")}),
            "lens" => p.warp(Warp::Lens{k1:c.f("k1"),k2:c.f("k2")}),
            "displace" => {
                let offset = |v:u16| (i32::from(v)-(1<<(f.depth-1))) as i16;
                let map:Vec<_> = frames[1].planes[k].iter().zip(&frames[2].planes[k])
                    .map(|(&x,&y)| [offset(x),offset(y)]).collect();
                p.warp(Warp::Displace(&map))
            }
            "panorama" => {
                let (ow,oh) = output.shape(k);
                p.view(ow,oh,c.f("yaw"),c.f("pitch"),c.f("fov"))
            }
            "miniature" => {
                let row = |arg| (c.f(arg)*(h-1) as f64).round() as usize;
                p.miniature(row("first"),row("last"),c.i("falloff"),c.i("radius"))
            }
            _ => Err(bad("unknown geometry filter, choose one from the list")),
        }
    })
}

fn restoration(c:&Config,frames:&[Frame]) -> R<Frame> {
    let f = frames[0].format;
    components(f,|k| {
        let (w,h) = f.shape(k);
        let plane = |i:usize| restore::Plane::new(w,h,f.depth,&frames[i].planes[k]);
        let p = plane(0)?;
        match c.name.as_str() {
            "bilateral" => p.smooth(Smooth::Bilateral{spatial:c.f("spatial"),range:c.f("range")}),
            "deband" => p.smooth(Smooth::Deband(c.i("limit") as u16)),
            "deblock" => p.smooth(Smooth::Deblock{size:c.i("size"),limit:c.i("limit") as u16}),
            "guided" => p.guided(plane(1)?,c.f("epsilon")),
            "deflicker" => p.deflicker(plane(1)?),
            "field_match" => {
                let even = c.s("keep")=="even";
                if h<3 || (!even && h==3) {
                    return Err(bad("field matching needs an interior replacement row, use planes with at least four rows"));
                }
                Ok(p.match_field(&[plane(1)?,plane(2)?],even)?.1)
            }
            "stabilize" => {
                let r = c.i("radius");
                if r*2>=w.min(h) {
                    return Err(bad(&format!("stabilization leaves no interior on plane {k}, use radius <= {}",(w.min(h)-1)/2)));
                }
                Ok(p.stabilize(plane(1)?,r)?.1)
            }
            "temporal_mean" => restore::temporal(&[p,plane(1)?,plane(2)?],Temporal::Mean),
            "temporal_median" => restore::temporal(&[p,plane(1)?,plane(2)?],Temporal::Median),
            "haar" => Ok(p.denoise(Transform::Haar,c.i("threshold") as u16)),
            "dct" => Ok(p.denoise(Transform::Dct,c.i("threshold") as u16)),
            "bm3d" => p.bm3d(c.f("sigma")),
            _ => Err(bad("unknown restoration filter, choose one from the list")),
        }
    })
}

fn pixel_filter(c:&Config,frames:&[Frame]) -> R<Frame> {
    let frame = &frames[0];
    let f = frame.format;
    let view = pixels::View::join(f.layout,f.width,f.height,f.depth,frame.planes.each_ref().map(Vec::as_slice))?;
    let view = match c.name.as_str() {
        "luma_key"|"keep_luma"|"hsv_key"|"keep_hsv"|"pseudocolor"|"vibrance" => view.with_weights(match c.s("matrix") {
            "bt601" => [2990,5870,1140],
            "bt2020" => [2627,6780,593],
            _ => [2126,7152,722],
        }),
        _ => view,
    };
    let color = |op| Ok(Frame {format:f,planes:view.color(op)?});
    let planes = view.split();
    let peak = f64::from(f.peak());
    match c.name.as_str() {
        "luma_key"|"keep_luma"|"hsv_key"|"keep_hsv" => {
            let key = if matches!(c.name.as_str(),"luma_key"|"keep_luma") {
                Key::Luma(c.f("low"),c.f("high"))
            } else {
                Key::Hsv{hue:c.f("hue")%360.,radius:c.f("radius"),min_s:c.f("min_s"),min_v:c.f("min_v")}
            };
            if c.name.starts_with("keep_") { color(Color::Keep(key)) }
            else { Ok(grey(f,view.key(key)?)) }
        }
        "monochrome" => color(Color::Mono),
        "pseudocolor" => color(Color::Pseudo),
        "vibrance" => color(Color::Vibrance(c.f("amount"))),
        "palette"|"palette_use" => {
            let palette = if c.name=="palette" { view.palette(c.i("limit"))? } else {
                colors(c)?.chunks_exact(3).map(|p| std::array::from_fn(|k| (p[k]*peak).round() as u16)).collect()
            };
            Ok(Frame {format:f,planes:view.color(Color::Palette(&palette))?})
        }
        "split" => Ok(grey(f,full(frame,c.i("plane")).into_owned())),
        "join" => components(f,|k| Ok(native(f,k,Cow::Borrowed(&frames[k].planes[0])))),
        "sample_lut" => {
            let t = table(c)?;
            let lut:Vec<_> = (0..=f.peak()).map(|v| {
                let x = f64::from(v)*(t.len()-1) as f64/peak;
                let i = (x as usize).min(t.len()-2);
                let a = x-i as f64;
                ((t[i]*(1.-a)+t[i+1]*a)*peak).round() as u16
            }).collect();
            components(f,|k| planes[k].lut(&lut))
        }
        "map" => {
            let (gain,dx,dy,bias) = (c.f("gain"),c.f("x"),c.f("y"),c.f("bias"));
            components(f,|k| planes[k].map(|x,y,v| gain*f64::from(v)+dx*x as f64+dy*y as f64+bias))
        }
        "convolve" => {
            let kernel = weights(c)?;
            components(f,|k| planes[k].spatial(Spatial::Convolve(kernel)))
        }
        "masked_blend" => components(f,|k| {
            let (w,h) = f.shape(k);
            let other = pixels::Plane::new(w,h,f.depth,&frames[1].planes[k])?;
            let mask = native(f,k,Cow::Borrowed(&frames[2].planes[0]));
            planes[k].blend(other,pixels::Plane::new(w,h,f.depth,&mask)?)
        }),
        _ => components(f,|k| match c.name.as_str() {
            "dilate" => planes[k].spatial(Spatial::Dilate),
            "erode" => planes[k].spatial(Spatial::Erode),
            "median" => planes[k].spatial(Spatial::Median),
            "sobel" => planes[k].spatial(Spatial::SobelL1),
            "exposure" => planes[k].exposure(c.f("stops")),
            "stretch" => planes[k].stretch(),
            "noise" => planes[k].noise(c.i("seed") as u32,c.i("amplitude") as u16),
            "mosaic" => planes[k].mosaic(c.i("size")),
            _ => Err(bad("unknown pixel filter, choose one from the list")),
        }),
    }
}

pub(super) fn apply(c:&Config,frames:&[Frame]) -> R<Frame> {
    match c.name.as_str() {
        "zoom"|"scroll"|"shear"|"lens"|"displace"|"panorama"|"pixel_art"|"miniature"|"stereo" =>
            geometry_filter(c,frames),
        "bilateral"|"deband"|"deblock"|"guided"|"deflicker"|"field_match"|"stabilize"|
        "temporal_mean"|"temporal_median"|"haar"|"dct"|"bm3d" => restoration(c,frames),
        _ => pixel_filter(c,frames),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_chroma_cells_after_packing_scaling_and_joining() {
        let format = Format { width:3,height:3,depth:10,layout:Layout::Yuv420 };
        let left = Frame {format,planes:[vec![0;9],vec![1,2,3,4],vec![1010,1,512,0]]};
        let right = Frame {format,planes:[vec![1;9],vec![7,8,9,10],vec![128;4]]};
        let one = std::slice::from_ref(&left);
        let enlarged = apply(&Config::new("pixel_art",&[]).unwrap(),one).unwrap();
        enlarged.validate().unwrap();
        assert_eq!(enlarged.planes[1],[1,1,2,1,1,2,3,3,4]);
        let separate = ["0","1","2"].map(|n| {
            apply(&Config::new("split",&[("plane",n)]).unwrap(),one).unwrap()
        });
        assert_eq!(apply(&Config::new("join",&[]).unwrap(),&separate).unwrap(),left);
        let pair = apply(&Config::new("stereo",&[]).unwrap(),&[left,right]).unwrap();
        pair.validate().unwrap();
        assert_eq!(pair.planes[1],[1,5,8,3,7,10]);
    }

    #[test]
    fn reject_invalid_parameters_before_receiving_images() {
        for (filter,name,value) in [
            ("convolve","kernel","0 0 0 0 1 0 0 0 NaN"),
            ("convolve","kernel","0 1 0"),
            ("palette_use","colors","0 1 0 1"),
            ("sample_lut","table","0 1.1"),
            ("sample_lut","table","0"),
            ("keep_luma","high","0.1"),
            ("miniature","first","0.9"),
        ] {
            assert!(Config::new(filter,&[(name,value)]).is_err());
        }
    }
}
