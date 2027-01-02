//! Filter parameters for colour, compositing, spatial processing and image sources.
use super::{bad,color,compose,scopes,spatial,test_sources,Arg,Config,Format,Frame,Layout,Spec};
use crate::R;

fn fraction(name:&'static str,default:f64) -> Arg {
    Arg::real(name,0.0,1.0,default,"fraction")
}

fn rgb([r,g,b]:[f64;3]) -> Vec<Arg> {
    vec![fraction("red",r),fraction("green",g),fraction("blue",b)]
}

const COEFFICIENTS:[[&str;3];3] = [["m00","m01","m02"],["m10","m11","m12"],["m20","m21","m22"]];

fn coefficients(limit:f64) -> Vec<Arg> {
    COEFFICIENTS.into_iter().flatten().enumerate().map(|(i,name)| {
        Arg::real(name,-limit,limit,f64::from(i%4==0),"coefficient")
    }).collect()
}

fn colors(out:&mut Vec<Spec>) {
    let matrix = |name| Arg::choice(name,"bt601|bt709|bt2020","bt709");
    let range = |name| Arg::choice(name,"full|limited","full");
    out.push(Spec::new("convert_color","Convert matrix, range, sampling and depth while preserving RGB primaries",1,vec![
        matrix("matrix"),range("range"),matrix("target_matrix"),range("target_range"),
        Arg::choice("layout","same|rgb|444|422|420","same"),
        Arg::choice("depth","same|8|9|10|11|12|13|14|15|16","same"),
    ]));
    let mut add = |name,description,mut args:Vec<Arg>| {
        args.extend([matrix("matrix"),range("range")]);
        out.push(Spec::new(name,description,1,args));
    };
    let gain = |name,default,unit| Arg::real(name,-1e6,1e6,default,unit);
    add("brightness","Add an offset to normalized RGB",vec![gain("offset",0.0,"fraction")]);
    add("contrast","Scale RGB around mid-grey",vec![gain("factor",1.0,"ratio")]);
    add("saturation","Scale both chroma components",vec![gain("factor",1.0,"ratio")]);
    add("hue","Rotate chroma around the neutral axis",vec![gain("angle",0.0,"degrees")]);
    add("gamma","Raise RGB to the reciprocal of gamma",vec![Arg::real("gamma",0.001,1000.0,1.0,"ratio")]);
    add("curve","Interpolate a piecewise linear curve on each RGB channel",vec![
        Arg::text("points","Comma-separated x:y pairs with x increasing from 0 to 1 and y in [-1000000,1000000]",
            "0:0,1:1","fraction"),
    ]);
    add("balance","Add separate offsets to normalized RGB",vec![
        gain("red",0.0,"fraction"),gain("green",0.0,"fraction"),gain("blue",0.0,"fraction"),
    ]);
    add("temperature","Apply Planck RGB gains relative to 6500 K",vec![
        Arg::real("temperature",1000.0,40000.0,6500.0,"K"),
    ]);
    add("mixer","Multiply RGB by a matrix whose rows give red, green and blue outputs",coefficients(1e6));
    add("levels","Map black through white to low through high, clipping outside the input interval",vec![
        fraction("black",0.0),fraction("white",1.0),gain("low",0.0,"fraction"),gain("high",1.0,"fraction"),
    ]);
    add("lut","Apply an inline Adobe Cube LUT with linear or tetrahedral interpolation",vec![
        Arg::text("cube","LUT_1D_SIZE 2..65536 or LUT_3D_SIZE 2..256 with RGB rows up to 250 bytes per line",
            "LUT_1D_SIZE 2\n0 0 0\n1 1 1","Cube text"),
    ]);
    out.push(Spec::new("to_sdr","Map BT.2020 HDR at 1000 cd/m² to BT.2020 SDR at 100 cd/m² by BT.2446 method A",1,vec![
        Arg::choice("transfer","pq|hlg","pq"),range("range"),range("target_range"),
    ]));
}

fn composition(out:&mut Vec<Spec>) {
    for (name,description,n) in [
        ("blend","Blend the second image over the first",2),
        ("overlay","Place the second image over the first at a pixel offset",2),
        ("overlay_mask","Overlay the second image using the first plane of the third as straight alpha",3),
    ] {
        let mut args = vec![Arg::choice("mode","normal|multiply|screen|difference|darken|lighten","normal"),
            fraction("opacity",if name=="blend" { 0.5 } else { 1.0 })];
        if name!="blend" {
            args.extend(["x","y"].map(|axis| Arg::int(axis,i32::MIN.into(),i32::MAX.into(),0,"pixels")));
        }
        out.push(Spec::new(name,description,n,args));
    }
    out.push(Spec::new("transition","Move from the first image at 0 to the second at 1",2,vec![
        Arg::choice("kind","crossfade|wipe_right|wipe_down|slide_left|slide_up","crossfade"),
        fraction("progress",0.5),
    ]));
    out.push(Spec::new("tile","Place four images in row order with black padding in unused cells",4,vec![
        Arg::int("columns",1,4,2,"columns"),
    ]));
    out.push(Spec::new("hstack","Place two images side by side",2,vec![]));
    out.push(Spec::new("vstack","Place two images one above the other",2,vec![]));
    for (name,description,n) in [
        ("key_mask","Produce a greyscale alpha mask with the selected chroma transparent",1),
        ("despill","Suppress the selected chroma in the foreground",1),
        ("chroma_key","Key the second image over the first with spill suppression",2),
    ] {
        let mut args = rgb([0.0,1.0,0.0]);
        if name!="despill" {
            args.extend([Arg::real("inner",0.0,2.0,0.05,"chroma distance"),
                Arg::real("outer",0.0,2.0,0.25,"chroma distance")]);
        }
        if name!="key_mask" { args.push(fraction("spill",1.0)); }
        out.push(Spec::new(name,description,n,args));
    }
    let pixels = |name,value| Arg::int(name,1,1<<25,value,"pixels");
    for (name,description,mut args,shade) in [
        ("fade","Fade toward an RGB colour",vec![fraction("amount",0.5)],0.0),
        ("vignette","Fade toward an RGB colour at the edges",vec![fraction("amount",1.0)],0.0),
        ("border","Draw an RGB border inside the frame",vec![Arg::int("thickness",0,1<<25,1,"pixels")],1.0),
        ("grid","Draw a rectangular RGB grid",vec![pixels("step_x",8),pixels("step_y",8),pixels("thickness",1)],1.0),
    ] {
        args.extend(rgb([shade;3]));
        out.push(Spec::new(name,description,1,args));
    }
    out.push(Spec::new("solid","Generate a uniform RGB colour",0,rgb([0.0;3])));
    out.push(Spec::new("bars","Generate eight full-amplitude colour bars",0,vec![]));
    out.push(Spec::new("ramp","Generate a horizontal grey ramp",0,vec![]));
    out.push(Spec::new("checker","Generate a black and white checkerboard",0,vec![pixels("size",8)]));
}

fn spatial_filters(out:&mut Vec<Spec>) {
    let radius = || Arg::int("radius",0,128,1,"plane samples");
    let sigma = || Arg::real("sigma",0.001,1000.0,1.0,"plane samples");
    out.push(Spec::new("box_blur","Average a square neighbourhood on each plane",1,vec![radius()]));
    out.push(Spec::new("gaussian_blur","Apply a separable Gaussian to each plane",1,vec![radius(),sigma()]));
    out.push(Spec::new("sharpen","Apply Gaussian unsharp masking",1,vec![radius(),sigma(),Arg::real("gain",0.0,16.0,1.0,"ratio")]));
    for (name,description,n) in [
        ("denoise","Apply bilateral smoothing on each plane",1),
        ("temporal_denoise","Apply bilateral smoothing to image 1 using images 2 and 3 as neighbours",3),
    ] {
        out.push(Spec::new(name,description,n,vec![
            Arg::int("radius",0,8,1,"plane samples"),Arg::real("sigma",1e-6,1.0,0.05,"fraction of peak"),
        ]));
    }
    out.push(Spec::new("non_local_means","Average samples with similar patches using search and patch radii",1,vec![
        Arg::int("search",0,16,1,"plane samples"),Arg::int("patch",0,5,1,"plane samples"),
        Arg::real("strength",1e-6,1.0,0.05,"fraction of peak"),
    ]));
    for (name,description,mut args) in [
        ("perspective","Map output pixel centres to input with an inverse homography and normalized plane fills",
            coefficients(f64::MAX)),
        ("rotate","Rotate clockwise around the centre using normalized plane fills",
            vec![Arg::real("angle",-f64::MAX,f64::MAX,0.0,"degrees")]),
    ] {
        args.extend([fraction("fill0",0.0),fraction("fill1",0.5),fraction("fill2",0.5)]);
        out.push(Spec::new(name,description,1,args));
    }
    out.push(Spec::new("remove_logo","Interpolate a rectangle from surrounding rows and columns",1,vec![
        Arg::int("x",0,(1<<25)-1,0,"pixels"),Arg::int("y",0,(1<<25)-1,0,"pixels"),
        Arg::int("width",1,1<<25,1,"pixels"),Arg::int("height",1,1<<25,1,"pixels"),
    ]));
}

pub(super) fn register(out:&mut Vec<Spec>) {
    colors(out);
    composition(out);
    spatial_filters(out);
    for (name,description) in [
        ("waveform","Plot luma against horizontal position in a 256x256 RGB8 image"),
        ("vectorscope","Plot Cb and Cr in a 256x256 RGB8 image"),
        ("histogram","Plot the luma distribution in a 256x256 RGB8 image"),
        ("chromaticity","Plot CIE xy chromaticity in a 256x256 RGB8 image"),
    ] {
        out.push(Spec::new(name,description,1,vec![]));
    }
    out.push(Spec::new("gradient","Generate a greyscale gradient in either direction",0,vec![
        Arg::choice("direction","horizontal|vertical","horizontal"),
    ]));
    out.push(Spec::new("mandelbrot","Generate a Mandelbrot escape time image",0,vec![
        Arg::int("iterations",1,4096,32,"iterations"),
    ]));
    out.push(Spec::new("zone_plate","Generate a circular cosine zone plate",0,vec![
        Arg::real("cycles",0.0,1e6,8.0,"cycles"),
    ]));
    out.push(Spec::new("colors","Enumerate packed RGB codes with blue changing fastest",0,vec![
        Arg::int("first",0,(1<<48)-1,0,"packed RGB code"),
    ]));
    out.push(Spec::new("bars75","Generate 75% colour bars",0,vec![]));
    out.push(Spec::new("bars100","Generate 100% colour bars",0,vec![]));
    out.push(Spec::new("source_noise","Generate deterministic RGB noise",0,vec![
        Arg::int("seed",0,u32::MAX.into(),0,"seed"),
    ]));
}

fn curve(text:&str) -> R<Vec<(f64,f64)>> {
    let syntax = || bad("invalid curve points, use comma-separated x:y pairs such as 0:0,0.5:0.6,1:1");
    let mut points = Vec::new();
    for raw in text.split(',') {
        let (x,y) = raw.split_once(':').ok_or_else(syntax)?;
        let x = x.trim().parse::<f64>().map_err(|_| syntax())?;
        let y = y.trim().parse::<f64>().map_err(|_| syntax())?;
        if !(0.0..=1.0).contains(&x) || !(-1e6..=1e6).contains(&y) {
            return Err(bad("curve point outside range, use 0..1 for x and -1000000..1000000 for y"));
        }
        if points.last().is_some_and(|&(last,_)| last>=x) {
            return Err(bad("curve inputs repeat or decrease, use strictly increasing x values"));
        }
        points.push((x,y));
    }
    if points.first().map(|p| p.0)!=Some(0.0) || points.last().map(|p| p.0)!=Some(1.0) {
        return Err(bad("incomplete curve, start at x=0 and end at x=1"));
    }
    Ok(points)
}

fn cube(text:&str) -> R<color::Cube> {
    color::Cube::parse(text).map_err(|mut e| {
        e.message.push_str(", supply one inline Adobe Cube table with one RGB row per entry");
        e
    })
}

fn rows(c:&Config) -> [[f64;3];3] {
    COEFFICIENTS.map(|row| row.map(|k| c.f(k)))
}

fn colour(c:&Config) -> [f64;3] { ["red","green","blue"].map(|k| c.f(k)) }
fn fill(c:&Config) -> [f64;3] { ["fill0","fill1","fill2"].map(|k| c.f(k)) }

fn key(c:&Config,input:&Frame) -> R<(Frame,Vec<u16>)> {
    // Despilling is independent of the feather radii, which affect only the mask.
    let (inner,outer) = if c.name=="despill" { (0.0,1.0) } else { (c.f("inner"),c.f("outer")) };
    let spill = if c.name=="key_mask" { 0.0 } else { c.f("spill") };
    compose::key(input,colour(c),inner,outer,spill)
}

pub(super) fn validate(c:&Config) -> R<()> {
    // Reuse the kernel's degeneracy checks at the origin. The actual image
    // dimensions are needed later for the projection's other three corners.
    let origin = || Frame {
        format:Format { width:1,height:1,depth:8,layout:Layout::Rgb },
        planes:std::array::from_fn(|_| vec![0]),
    };
    match c.name.as_str() {
        "curve"=>{ curve(c.s("points"))?; }
        "lut"=>{ cube(c.s("cube"))?; }
        "levels" if c.f("black")>=c.f("white")=>
            return Err(bad("empty levels interval, set black below white")),
        "grid" if c.i("thickness")>c.i("step_x").min(c.i("step_y"))=>
            return Err(bad("grid lines overlap, reduce thickness to at most the smaller spacing")),
        "perspective"=>{
            spatial::perspective(&origin(),rows(c),fill(c)).map_err(|mut e| {
                e.message.push_str(", use a nonsingular inverse matrix with a finite projection at the origin");
                e
            })?;
        }
        "key_mask"|"despill"|"chroma_key"=>{
            key(c,&origin()).map_err(|mut e| {
                e.message.push_str(if c.name=="despill" { ", choose a non-grey key colour" }
                    else { ", choose a non-grey key colour and an outer radius above inner" });
                e
            })?;
        }
        _=>()
    }
    Ok(())
}

fn matrix(value:&str) -> R<color::Matrix> {
    match value {
        "bt601"=>Ok(color::Matrix::Bt601),
        "bt709"=>Ok(color::Matrix::Bt709),
        "bt2020"=>Ok(color::Matrix::Bt2020),
        _=>Err(bad("unknown colour matrix, select bt601, bt709 or bt2020")),
    }
}

fn adjust(c:&Config,input:&Frame) -> R<Frame> {
    use color::{Encoding,Hdr,Matrix,Operation::*};
    let f = input.format;
    let source = Encoding {
        matrix:if c.name=="to_sdr" { Matrix::Bt2020 } else { matrix(c.s("matrix"))? },
        limited:c.s("range")=="limited",
    };
    let mut target = source;
    let op = match c.name.as_str() {
        "convert_color"=>{
            target = Encoding { matrix:matrix(c.s("target_matrix"))?,limited:c.s("target_range")=="limited" };
            let layout = match c.s("layout") {
                "same"=>f.layout,"rgb"=>Layout::Rgb,"444"=>Layout::Yuv444,"422"=>Layout::Yuv422,"420"=>Layout::Yuv420,
                _=>return Err(bad("unknown layout, use same, rgb, 444, 422 or 420")),
            };
            let depth = match c.s("depth") {
                "same"=>f.depth,
                value=>value.parse().map_err(|_| bad("invalid depth, use same or 8 to 16 bits"))?,
            };
            return color::process(input,source,Format { layout,depth,..f },target,&[]);
        }
        "brightness"=>Brightness(c.f("offset")),
        "contrast"=>Contrast(c.f("factor")),
        "saturation"=>Saturation(c.f("factor")),
        "hue"=>HueDegrees(c.f("angle")),
        "gamma"=>Gamma(c.f("gamma")),
        "curve"=>Curve(curve(c.s("points"))?),
        "balance"=>Balance(colour(c)),
        "temperature"=>TemperatureKelvin(c.f("temperature")),
        "mixer"=>Mixer(rows(c)),
        "levels"=>Levels { black:c.f("black"),white:c.f("white"),low:c.f("low"),high:c.f("high") },
        "lut"=>Lut(cube(c.s("cube"))?),
        "to_sdr"=>{
            target.limited = c.s("target_range")=="limited";
            ToSdr(if c.s("transfer")=="pq" { Hdr::Pq } else { Hdr::Hlg })
        }
        _=>return Err(bad("unknown colour adjustment, select a filter from the list")),
    };
    color::process(input,source,f,target,&[op])
}

fn generate(c:&Config,format:Format) -> R<Frame> {
    use compose::Pattern::*;
    use test_sources::Pattern::*;
    let pattern = match c.name.as_str() {
        "solid"=>return compose::signal(format,Solid(colour(c))),
        "bars"=>return compose::signal(format,Bars),
        "ramp"=>return compose::signal(format,Ramp),
        "checker"=>return compose::signal(format,Checker(c.i("size"))),
        "gradient"=>Gradient { vertical:c.s("direction")=="vertical" },
        "mandelbrot"=>Mandelbrot { iterations:c.i("iterations") as u16 },
        "zone_plate"=>Zone { cycles:c.f("cycles") },
        "colors"=>Colors { first:c.signed("first") as u64 },
        "bars75"=>Bars75,
        "bars100"=>Bars100,
        "source_noise"=>Noise { seed:c.signed("seed") as u32 },
        _=>return Err(bad("unknown image generator, select a zero-input filter")),
    };
    let planes = test_sources::image(format.layout,format.width,format.height,format.depth,pattern).map_err(|mut e| {
        e.message.push_str(if c.name=="colors" { ", reduce the starting code or image area" }
            else { ", use an image with at most 16777216 pixels" });
        e
    })?;
    Ok(Frame { format,planes })
}

fn scope(input:&Frame,kind:scopes::Video) -> R<Frame> {
    let f = input.format;
    let data = scopes::video(kind,f.layout,f.width,f.height,f.depth,input.planes.each_ref().map(Vec::as_slice))?;
    Ok(Frame {
        format:Format { width:256,height:256,layout:Layout::Rgb,depth:8 },
        planes:std::array::from_fn(|i| data.iter().map(|p| u16::from(p[i])).collect()),
    })
}

fn mask(format:Format,alpha:Vec<u16>) -> Frame {
    let planes = if format.layout==Layout::Rgb { [alpha.clone(),alpha.clone(),alpha] } else {
        let (w,h) = format.shape(1);
        let neutral = vec![1<<(format.depth-1);w*h];
        [alpha,neutral.clone(),neutral]
    };
    Frame { format,planes }
}

pub(super) fn mode(name:&str) -> R<compose::Blend> {
    use compose::Blend;
    Ok(match name {
        "normal"=>Blend::Normal,"multiply"=>Blend::Multiply,"screen"=>Blend::Screen,
        "difference"=>Blend::Difference,"darken"=>Blend::Darken,"lighten"=>Blend::Lighten,
        _=>return Err(bad("unknown blend mode, choose a listed mode")),
    })
}

pub(super) fn apply(c:&Config,frames:&[Frame],format:Format) -> R<Frame> {
    use compose::{Blend,Paint,Transition};
    use scopes::Video;
    use spatial::Kernel;
    let Some(a) = frames.first() else { return generate(c,format); };
    let name = c.name.as_str();
    match name {
        "overlay"|"overlay_mask"|"blend"=>{
            let origin = if name=="blend" { (0,0) } else { (c.signed("x") as i32,c.signed("y") as i32) };
            let mode = mode(c.s("mode"))?;
            let alpha = frames.get(2).map(|f| f.planes[0].as_slice());
            compose::overlay(a,&frames[1],origin,alpha,c.f("opacity"),mode)
        }
        "transition"=>{
            let kind = match c.s("kind") {
                "crossfade"=>Transition::Crossfade,"wipe_right"=>Transition::WipeRight,
                "wipe_down"=>Transition::WipeDown,"slide_left"=>Transition::SlideLeft,"slide_up"=>Transition::SlideUp,
                _=>return Err(bad("unknown transition, choose a listed kind")),
            };
            compose::transition(a,&frames[1],c.f("progress"),kind)
        }
        "tile"|"hstack"|"vstack"=>{
            let columns = match name { "hstack"=>2,"vstack"=>1,_=>c.i("columns") };
            compose::tile(&frames.iter().collect::<Vec<_>>(),columns).map_err(|mut e| {
                e.message.push_str(", reduce the tile dimensions to keep the output within 32 Mi pixels");
                e
            })
        }
        "key_mask"=>Ok(mask(a.format,key(c,a)?.1)),
        "despill"=>Ok(key(c,a)?.0),
        "chroma_key"=>{
            let (front,alpha) = key(c,&frames[1])?;
            compose::overlay(a,&front,(0,0),Some(&alpha),1.0,Blend::Normal)
        }
        "fade"|"vignette"|"border"|"grid"=>{
            let paint = match name {
                "fade"=>Paint::Fade(c.f("amount")),
                "vignette"=>Paint::Vignette(c.f("amount")),
                "border"=>Paint::Border(c.i("thickness")),
                _=>Paint::Grid { step:(c.i("step_x"),c.i("step_y")),thickness:c.i("thickness") },
            };
            compose::paint(a,colour(c),paint)
        }
        "box_blur"=>spatial::blur(a,c.i("radius"),Kernel::Box),
        "gaussian_blur"=>spatial::blur(a,c.i("radius"),Kernel::Gaussian(c.f("sigma"))),
        "sharpen"=>spatial::sharpen(a,c.i("radius"),c.f("sigma"),c.f("gain")),
        "denoise"=>spatial::denoise(a,&[],c.i("radius"),c.f("sigma")),
        "temporal_denoise"=>spatial::denoise(a,&[&frames[1],&frames[2]],c.i("radius"),c.f("sigma")),
        "non_local_means"=>spatial::non_local_means(a,c.i("search"),c.i("patch"),c.f("strength")),
        "perspective"=>spatial::perspective(a,rows(c),fill(c)).map_err(|mut e| {
            e.message.push_str(", use a nonsingular inverse matrix with a finite projection throughout the frame");
            e
        }),
        "rotate"=>spatial::rotate(a,c.f("angle"),fill(c)),
        "remove_logo"=>spatial::remove_logo(a,(c.i("x"),c.i("y"),c.i("width"),c.i("height"))).map_err(|mut e| {
            e.message.push_str(", keep the rectangle inside the image and leave samples outside it on each plane");
            e
        }),
        "waveform"=>scope(a,Video::Waveform),
        "vectorscope"=>scope(a,Video::Vectorscope),
        "histogram"=>scope(a,Video::Histogram),
        "chromaticity"=>scope(a,Video::Chromaticity),
        _=>adjust(c,a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F:Format = Format { width:5,height:3,depth:8,layout:Layout::Rgb };

    fn run(name:&str,args:&[(&str,&str)],inputs:&[Frame]) -> Frame {
        let c = Config::new(name,args).unwrap();
        assert_eq!(c.frames,inputs.len());
        apply(&c,inputs,F).unwrap()
    }

    #[test]
    fn validate_before_reading_images() {
        for points in ["","0:0","0:0,1:NaN","0:0,0.4:0,0.4:1,1:1","0:0,1:1,"] {
            assert!(Config::new("curve",&[("points",points)]).is_err());
        }
        assert!(Config::new("lut",&[("cube","LUT_3D_SIZE 256\n0 0 0")]).is_err());
        assert!(Config::new("levels",&[("black","0.8"),("white","0.2")]).is_err());
        assert!(Config::new("grid",&[("step_y","1"),("thickness","2")]).is_err());
        assert!(Config::new("perspective",&[("m11","0")]).is_err());
        assert!(Config::new("despill",&[("green","0")]).is_err());
        assert!(Config::new("key_mask",&[("inner","0.3"),("outer","0.3")]).is_err());
    }

    #[test]
    fn colour_controls_and_conversion() {
        let red = run("solid",&[("red","1")],&[]);
        let cyan = run("curve",&[("points","0:1,1:0")],std::slice::from_ref(&red));
        assert_eq!(cyan.planes,[vec![0;15],vec![255;15],vec![255;15]]);
        let invert = "LUT_1D_SIZE 2\n1 1 1\n0 0 0";
        assert_eq!(run("lut",&[("cube",invert)],&[cyan]),red);
        let yuv = run("convert_color",&[("layout","420"),("depth","10"),("target_range","limited")],&[red]);
        assert_eq!(yuv.format,Format { layout:Layout::Yuv420,depth:10,..F });
        // BT.709 gives Y = 64 + 876*0.2126 and Cb = 512 - 896*0.2126/1.8556.
        assert_eq!(yuv.planes,[vec![250;15],vec![409;6],vec![960;6]]);
    }

    #[test]
    fn key_and_straight_alpha() {
        let back = run("solid",&[("blue","1")],&[]);
        let mut front = run("solid",&[("green","1")],&[]);
        front.planes[0][14] = 255;
        front.planes[1][14] = 0;
        let alpha = run("key_mask",&[],std::slice::from_ref(&front));
        let mut expected = back.clone();
        expected.planes[0][14] = 255;
        expected.planes[2][14] = 0;
        assert_eq!(run("overlay_mask",&[],&[back.clone(),front.clone(),alpha]),expected);
        assert_eq!(run("chroma_key",&[],&[back,front]),expected);
    }

    #[test]
    fn temporal_target_is_first_image() {
        let black = run("solid",&[],&[]);
        let white = run("solid",&[("red","1"),("green","1"),("blue","1")],&[]);
        assert_eq!(run("temporal_denoise",&[],&[black.clone(),white.clone(),white]),black);
    }
}
