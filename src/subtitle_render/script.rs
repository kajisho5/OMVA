//! UTF-8 ASS and SSA scripts. All stored times are milliseconds.
use super::{bad,no,number,area,R};
use crate::text_shaping::Face;
use std::collections::BTreeMap;

type Color=[u8;4];
#[derive(Clone)]
pub(super) struct Paint {
    pub font:String,pub size:f64,pub scale:[f64;2],pub space:f64,
    pub border:[f64;2],pub shadow:[f64;2],pub blur:f64,pub edge:usize,
    pub rotation:[f64;3],pub shear:[f64;2],pub colors:[Color;4],
    pub bold:bool,pub italic:bool,pub underline:bool,pub strike:bool,
    pub boxed:bool,pub drawing:u8,pub baseline:f64,pub karaoke:Option<(u8,f64,f64)>,
}

#[derive(Clone)]
struct Style { paint:Paint,align:u8,margin:[f64;3] }

impl Default for Style {
    fn default() -> Self {
        Self{align:2,margin:[10.;3],paint:Paint{
            font:String::new(),size:20.,scale:[1.;2],space:0.,border:[2.;2],shadow:[2.;2],
            blur:0.,edge:0,rotation:[0.;3],shear:[0.;2],colors:[[255;4],[255,255,0,255],[0,0,0,255],[0,0,0,255]],
            bold:false,italic:false,underline:false,strike:false,boxed:false,drawing:0,baseline:0.,karaoke:None,
        }}
    }
}

struct Event { layer:i32,start:u64,end:u64,style:String,margin:[f64;3],text:String }

pub struct Script {
    styles:BTreeMap<String,Style>,events:Vec<Event>,
    pub resolution:(usize,usize),pub kerning:bool,pub scaled_border:bool,wrap:u8,
}

pub(super) struct Line {
    pub align:u8,pub margin:[f64;3],pub pos:Option<[f64;2]>,pub origin:Option<[f64;2]>,
    pub fade:f64,has_fade:bool,pub clip:Option<(String,bool)>,pub wrap:u8,
    pub runs:Vec<(Paint,String)>,pub time:f64,pub duration:f64,k:f64,
}

fn integer<T:std::str::FromStr>(s:&str) -> R<T> {
    s.trim().parse().map_err(|_| bad("invalid subtitle integer"))
}
fn bounded(s:&str,max:u8) -> R<u8> {
    let x=integer::<u8>(s)?;
    if x>max { return Err(bad("subtitle field exceeds limit")); }
    Ok(x)
}
fn align(s:&str,old:bool) -> R<u8> {
    let a=integer::<u8>(s)?;
    match (old,a) {
        (true,5..=7)=>Ok(a+2),(true,9..=11)=>Ok(a-5),
        (_,1..=3)|(false,4..=9)=>Ok(a),_=>Err(bad("invalid subtitle alignment")),
    }
}
fn color(s:&str) -> R<Color> {
    let s=s.trim().trim_end_matches('&');
    let x=if let Some(hex)=s.strip_prefix("&H").or_else(|| s.strip_prefix("&h")) {
        u32::from_str_radix(hex,16).map_err(|_| bad("invalid hexadecimal color"))?
    } else {
        let n=integer::<i64>(s)?;
        if !(i32::MIN as i64..=u32::MAX as i64).contains(&n) { return Err(bad("invalid subtitle color")); }
        n as u32
    };
    let [r,g,b,a]=x.to_le_bytes();
    Ok([r,g,b,255-a])
}
fn time(s:&str) -> R<u64> {
    let mut v=s.trim().split(':');
    let mut next=|| v.next().ok_or_else(|| bad("incomplete event time"));
    let h=integer::<u64>(next()?)?;
    let m=integer::<u64>(next()?)?;
    let (sec,frac)=next()?.split_once('.').ok_or_else(|| bad("expected fractional seconds"))?;
    let sec=integer::<u64>(sec)?;
    if v.next().is_some() || h>100000 || m>=60 || sec>=60 || !(1..=3).contains(&frac.len()) ||
        !frac.bytes().all(|x| x.is_ascii_digit()) { return Err(bad("invalid event time")); }
    Ok(((h*60+m)*60+sec)*1000+integer::<u64>(&format!("{frac:0<3}"))?)
}

fn fields<'a>(fmt:&'a [String],s:&'a str) -> R<BTreeMap<&'a str,&'a str>> {
    if fmt.is_empty() { return Err(bad("missing Format declaration")); }
    let map:BTreeMap<_,_>=fmt.iter().map(String::as_str).zip(s.splitn(fmt.len(),',')).collect();
    if map.len()!=fmt.len() { return Err(bad("missing fields or repeated Format column")); }
    Ok(map)
}

fn style(fmt:&[String],s:&str,old:bool) -> R<(String,Style)> {
    let f=fields(fmt,s)?;
    let get=|k:&str,default| f.get(k).map(|v| v.trim()).filter(|v| !v.is_empty()).unwrap_or(default);
    let name=get("name","").to_lowercase();
    let mut st=Style::default();
    let p=&mut st.paint;
    p.font=get("fontname","").to_owned();
    if name.is_empty() || name.len()>256 || p.font.len()>256 { return Err(bad("missing or long style name")); }
    p.size=number(get("fontsize","20"))?;
    p.scale=[number(get("scalex","100"))?/100.,number(get("scaley","100"))?/100.];
    p.space=number(get("spacing","0"))?;
    p.border=[number(get("outline","2"))?;2];
    p.shadow=[number(get("shadow","2"))?;2];
    p.boxed=match get("borderstyle","1") {"1"=>false,"3"=>true,_=>return Err(no("unknown ASS border style"))};
    p.rotation[2]=number(get("angle","0"))?;
    p.bold=number(get("bold","0"))?!=0.;
    p.italic=number(get("italic","0"))?!=0.;
    p.underline=number(get("underline","0"))?!=0.;
    p.strike=number(get("strikeout","0"))?!=0.;
    for (i,key) in ["primarycolour","secondarycolour","outlinecolour","backcolour"].iter().enumerate() {
        if let Some(c)=f.get(key) { p.colors[i]=color(c)?; }
    }
    if old {
        p.colors[2]=p.colors[3];
        let a=integer::<u8>(get("alphalevel","0"))?;
        for c in &mut p.colors { c[3]=255-a; }
    }
    st.align=align(get("alignment","2"),old)?;
    st.margin=[number(get("marginl","10"))?,number(get("marginr","10"))?,number(get("marginv","10"))?];
    Ok((name,st))
}

impl Script {
    pub fn parse(data:&[u8]) -> R<Self> {
        if data.len()>8<<20 { return Err(no("subtitle file exceeds 8 MiB")); }
        let text=std::str::from_utf8(data).map_err(|_| bad("expected UTF-8 ASS or SSA"))?.trim_start_matches('\u{feff}');
        if text.contains('\0') { return Err(bad("NUL in script")); }
        let mut script=Self{styles:BTreeMap::new(),events:Vec::new(),resolution:(0,0),kerning:false,scaled_border:false,wrap:0};
        let mut section=String::new();
        let mut fmt=Vec::new();
        let mut events=false;
        for raw in text.lines() {
            if raw.len()>65536 { return Err(no("script line too long")); }
            let line=raw.trim_start();
            if line.is_empty() || line.starts_with(';') || line.starts_with("!:") { continue; }
            if line.starts_with('[') && line.trim_end().ends_with(']') {
                section=line.trim_end().to_ascii_lowercase();
                events|=section=="[events]";
                fmt.clear();
                continue;
            }
            let Some((key,value))=line.split_once(':') else {
                if matches!(section.as_str(),"[events]"|"[v4+ styles]"|"[v4 styles]") { return Err(bad("invalid subtitle record")); }
                continue;
            };
            let val=value.trim_start();
            match (section.as_str(),key.trim().to_ascii_lowercase().as_str()) {
                ("[script info]","playresx")=>script.resolution.0=integer(val)?,
                ("[script info]","playresy")=>script.resolution.1=integer(val)?,
                ("[script info]","kerning")=>script.kerning=val.trim().eq_ignore_ascii_case("yes"),
                ("[script info]","scaledborderandshadow")=>script.scaled_border=val.trim().eq_ignore_ascii_case("yes"),
                ("[script info]","wrapstyle")=>script.wrap=bounded(val,3)?,
                ("[events]"|"[v4+ styles]"|"[v4 styles]","format")=>{
                    fmt=val.split(',').take(65).map(|x| x.trim().to_ascii_lowercase()).collect();
                    if fmt.len()>64 { return Err(no("too many columns")); }
                }
                ("[v4 styles]"|"[v4+ styles]","style")=>{
                    if script.styles.len()>=4096 { return Err(no("too many subtitle styles")); }
                    let (name,st)=style(&fmt,val,section=="[v4 styles]")?;
                    script.styles.insert(name,st);
                }
                ("[events]","dialogue")=>{
                    if script.events.len()>=65536 || !fmt.last().is_some_and(|x| x=="text") {
                        return Err(no("expected Text last and at most 65536 events"));
                    }
                    let f=fields(&fmt,val)?;
                    let get=|k:&str| f.get(k).copied().unwrap_or("").trim();
                    let opt=|k:&str| if get(k).is_empty() {Ok(0.)} else {number(get(k))};
                    let layer=if get("layer").is_empty() {0} else {integer(get("layer"))?};
                    let start=time(get("start"))?;
                    let end=time(get("end"))?;
                    if end<=start { return Err(bad("nonpositive event duration")); }
                    if !get("effect").is_empty() { return Err(no("legacy banner and scroll effects")); }
                    let style=get("style").trim_start_matches('*').to_lowercase();
                    let margin=[opt("marginl")?,opt("marginr")?,opt("marginv")?];
                    script.events.push(Event{layer,start,end,style,margin,text:f["text"].to_owned()});
                }
                _=>(),
            }
        }
        if !events { return Err(bad("missing Events section")); }
        let (w,h)=script.resolution;
        if w>65536 || h>65536 { return Err(no("script dimensions exceed 65536")); }
        script.resolution=match (w,h) {
            (0,0)=>(384,288),(0,1024)=>(1280,1024),(1280,0)=>(1280,1024),
            (0,h)=>(h*4/3,h),(w,0)=>(w,(w*3/4).max(1)),x=>x,
        };
        script.styles.entry("default".into()).or_default();
        script.events.sort_by_key(|e| e.layer);
        Ok(script)
    }

    /// Straight RGBA in row-major order, transparent outside active cues.
    pub fn frame(&self,fonts:&[Face],width:usize,height:usize,ms:u64) -> R<Vec<[u8;4]>> {
        let n=area(width,height)?;
        if width>16384 || height>16384 || fonts.len()>64 { return Err(no("excessive frame dimension or font count")); }
        let mut image=vec![[0;4];n];
        let mut renderer=super::canvas::Renderer::new(self,fonts,width,height);
        for ev in self.events.iter().filter(|x| x.start<=ms && ms<x.end) {
            let style=self.styles.get(&ev.style).unwrap_or(&self.styles["default"]);
            let mut margin=style.margin;
            for (x,y) in margin.iter_mut().zip(ev.margin) { if y!=0. { *x=y; } }
            let mut line=Line{align:style.align,margin,pos:None,origin:None,fade:1.,has_fade:false,clip:None,wrap:self.wrap,
                runs:Vec::new(),time:(ms-ev.start) as f64,duration:(ev.end-ev.start) as f64,k:0.};
            line.read(&ev.text,style,&self.styles)?;
            renderer.draw(&line,&mut image,ev.layer)?;
        }
        Ok(image)
    }
}

fn ramp(t:f64,start:f64,end:f64) -> R<f64> {
    if end<start { return Err(bad("decreasing animation times")); }
    Ok(if t<start {0.} else if t>=end {1.} else {(t-start)/(end-start)})
}
fn args(s:&str) -> R<&str> {
    s.strip_prefix('(').and_then(|x| x.strip_suffix(')')).ok_or_else(|| bad("missing tag parentheses"))
}
fn values(s:&str) -> R<Vec<f64>> { args(s)?.split(',').take(9).map(number).collect() }

impl Line {
    fn read(&mut self,mut text:&str,st:&Style,styles:&BTreeMap<String,Style>) -> R<()> {
        let mut p=st.paint.clone();
        let mut chunks=0;
        while !text.is_empty() {
            chunks+=1;
            if chunks>2048 { return Err(no("too many override blocks")); }
            if let Some(s)=text.strip_prefix('{') {
                let (tags,rest)=s.split_once('}').ok_or_else(|| bad("unterminated ASS override"))?;
                self.tags(tags,&mut p,st,styles,1.,false)?;
                text=rest;
            } else {
                let n=text.find('{').unwrap_or(text.len());
                let s=text[..n].replace(r"\N","\n").replace(r"\n",if self.wrap==2 {"\n"} else {" "}).replace(r"\h","\u{a0}");
                self.runs.push((p.clone(),s));
                text=&text[n..];
            }
        }
        Ok(())
    }
    fn tags(&mut self,tags:&str,p:&mut Paint,st:&Style,styles:&BTreeMap<String,Style>,f:f64,nested:bool) -> R<()> {
        if tags.len()>16384 { return Err(no("oversized override block")); }
        let mut rest=tags;
        let mix=|a:f64,b:f64| a+(b-a)*f;
        let set=|a:&mut f64,b:f64| *a=mix(*a,b);
        while let Some((_,s))=rest.split_once('\\') {
            let mut depth=0usize;
            let mut end=s.len();
            for (i,c) in s.char_indices() {
                match c {
                    '('=>depth+=1,
                    ')'=>depth=depth.checked_sub(1).ok_or_else(|| bad("unexpected close parenthesis"))?,
                    '\\' if depth==0=>{ end=i; break; }
                    _=>(),
                }
            }
            if depth!=0 { return Err(bad("unclosed tag arguments")); }
            rest=&s[end..];
            let tag=s[..end].trim();
            let len=if tag.starts_with("fn") {2} else if tag.starts_with('r') {1} else {
                tag.bytes().enumerate().take_while(|(i,b)| b.is_ascii_alphabetic() || (*i==0 && b.is_ascii_digit())).count()
            };
            let (name,v)=tag.split_at(len);
            let v=v.trim();
            let t=self.time;
            let dur=self.duration;
            match name {
                "pos"|"org"|"move"=>{
                    if nested || (if name=="org" { self.origin.is_some() } else { self.pos.is_some() }) {
                        return Err(bad("repeated or animated line position or origin"));
                    }
                    let a=values(v)?;
                    let xy=match (name,a.as_slice()) {
                        ("pos"|"org",[x,y])=>[*x,*y],
                        ("move",[x,y,u,w,..]) if a.len()==4 || a.len()==6=>{
                            // ASS treats the explicit (0,0) time pair as the
                            // four-argument form, not an instantaneous jump.
                            let r=if a.len()==4 || (a[4]==0. && a[5]==0.) {t/dur} else {ramp(t,a[4],a[5])?};
                            [x+(u-x)*r,y+(w-y)*r]
                        }
                        _=>return Err(bad("invalid subtitle coordinates")),
                    };
                    if name=="org" { self.origin=Some(xy); } else { self.pos=Some(xy); }
                }
                "an"|"a"=>self.align=align(v,name=="a")?,
                "q"=>self.wrap=bounded(v,3)?,
                "fn"=>p.font=if v.is_empty() {st.paint.font.clone()} else {v.to_owned()},
                "fs"=>{
                    let size=if v.is_empty() { st.paint.size } else if v.starts_with(['+','-']) {
                        p.size*(1.+number(v)?/10.)
                    } else { number(v)? };
                    set(&mut p.size,size);
                }
                "fscx"|"fscy"=>set(&mut p.scale[usize::from(name=="fscy")],number(v)?/100.),
                "fsp"=>set(&mut p.space,number(v)?),
                "b"=>p.bold=number(v)?!=0.,
                "i"=>p.italic=number(v)?!=0.,
                "u"=>p.underline=number(v)?!=0.,
                "s"=>p.strike=number(v)?!=0.,
                "r"=>*p=if v.is_empty() {st} else {
                    styles.get(&v.to_lowercase()).ok_or_else(|| bad("missing reset style"))?
                }.paint.clone(),
                "bord"|"xbord"|"ybord"|"shad"|"xshad"|"yshad"=>{
                    let a=if name.ends_with("bord") { &mut p.border } else { &mut p.shadow };
                    if !name.starts_with('y') { set(&mut a[0],number(v)?); }
                    if !name.starts_with('x') { set(&mut a[1],number(v)?); }
                }
                "blur"=>set(&mut p.blur,number(v)?),
                "be"=>p.edge=bounded(v,32)? as usize,
                "frx"|"fry"|"frz"|"fr"=>set(&mut p.rotation[match name {"frx"=>0,"fry"=>1,_=>2}],number(v)?),
                "fax"|"fay"=>set(&mut p.shear[usize::from(name=="fay")],number(v)?),
                "c"|"1c"|"2c"|"3c"|"4c"|"alpha"|"1a"|"2a"|"3a"|"4a"=>{
                    for i in 0..4 {
                        if name.len()==2 && name.as_bytes()[0]!=b'1'+i as u8 { continue; }
                        if name=="c" && i!=0 { continue; }
                        if name.ends_with('a') {
                            let a=if v.is_empty() {st.paint.colors[i][3]} else {255-color(v)?[0]};
                            p.colors[i][3]=mix(p.colors[i][3] as f64,a as f64).round() as u8;
                        } else {
                            let rgb=if v.is_empty() {st.paint.colors[i]} else {color(v)?};
                            for (dst,src) in p.colors[i][..3].iter_mut().zip(rgb) {
                                *dst=mix(*dst as f64,src as f64).round() as u8;
                            }
                        }
                    }
                }
                "fad"|"fade"=>{
                    if nested || self.has_fade { return Err(bad("repeated or animated line fade")); }
                    self.has_fade=true;
                    self.fade=match values(v)?.as_slice() {
                        [a,b] if name=="fad" && *a>=0. && *b>=0.=>ramp(t,0.,*a)?*(1.-ramp(t,dur-b,dur)?),
                        [a,b,c,t1,t2,t3,t4] if name=="fade" && t2<=t3 && [*a,*b,*c].iter().all(|x| (0.0..=255.).contains(x))=>
                            1.-(a+(b-a)*ramp(t,*t1,*t2)?+(c-b)*ramp(t,*t3,*t4)?)/255.,
                        _=>return Err(bad("invalid fade parameters")),
                    };
                }
                "clip"|"iclip"=>{
                    if let Some((_,inverse))=&self.clip {
                        if !nested || *inverse!=(name=="iclip") { return Err(bad("conflicting line clips")); }
                    }
                    let mut shape=args(v)?.to_owned();
                    if nested {
                        let dest=values(v)?;
                        let src=if let Some((s,_))=&self.clip {
                            s.split(',').map(number).collect::<R<Vec<_>>>()?
                        } else { return Err(no("animated clip needs an initial rectangle")); };
                        if src.len()!=4 || dest.len()!=4 { return Err(no("animated clips require rectangles")); }
                        shape=src.into_iter().zip(dest).map(|(x,y)| mix(x,y).to_string()).collect::<Vec<_>>().join(",");
                    }
                    self.clip=Some((shape,name=="iclip"));
                }
                "p"=>p.drawing=bounded(v,16)?,
                "pbo"=>p.baseline=number(v)?,
                "kt"=>self.k=number(v)?*10.,
                "k"|"K"|"kf"|"ko"=>{
                    let d=number(v)?*10.;
                    if d<0. { return Err(bad("negative syllable length")); }
                    p.karaoke=Some((match name {"K"|"kf"=>1,"ko"=>2,_=>0},self.k,self.k+d));
                    self.k+=d;
                }
                "t" if !nested=>{
                    let arg=args(v)?;
                    let n=arg.find('\\').ok_or_else(|| bad("empty animation"))?;
                    let params=arg[..n].trim().trim_end_matches(',');
                    let a=if params.is_empty() {vec![]} else {params.split(',').map(number).collect::<R<Vec<_>>>()?};
                    let (r,acc)=match a.as_slice() {
                        []=>(t/dur,1.),[acc]=>(t/dur,*acc),[a,b]=>(ramp(t,*a,*b)?,1.),
                        [a,b,acc]=>(ramp(t,*a,*b)?,*acc),_=>return Err(bad("invalid animation parameters")),
                    };
                    if !(0.001..=1000.).contains(&acc) { return Err(bad("invalid acceleration")); }
                    let f=if r==0. || acc==1. {r} else {crate::math::exp2(crate::math::log10(r)*std::f64::consts::LOG2_10*acc)};
                    self.tags(&arg[n..],p,st,styles,f,true)?;
                }
                _=>return Err(no(&format!("unsupported ASS tag {name}"))),
            }
            if p.font.len()>256 || !(0.0..=16384.).contains(&p.size) { return Err(bad("invalid override font or size")); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(tags:&str,ms:u64) -> R<Vec<[u8;4]>> {
        let text=format!("[Script Info]\nPlayResX: 64\nPlayResY: 48\n[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:03.00,{{\\an7\\bord0\\shad0{tags}\\p1}}m 0 0 l 8 0 8 6 0 6\n");
        Script::parse(text.as_bytes())?.frame(&[],64,48,ms)
    }

    #[test]
    fn zero_move_times_span_the_whole_event() {
        for (ms,x,y) in [(1000,4,8),(1500,12,12),(2000,20,16),(2500,28,20)] {
            let expected = draw(&format!("\\pos({x},{y})"),ms).unwrap();
            assert_eq!(expected.iter().filter(|p| p[3]!=0).count(),48);
            assert!(expected[y*64+x][3]>0);
            for tag in [r"\move(4,8,36,24)",r"\move(4,8,36,24,0,0)"] {
                assert!(draw(tag,ms).unwrap()==expected,"{tag} at {ms}");
            }
        }
        assert!(draw(r"\move(4,8,36,24,0,0)",3000).unwrap().iter().all(|v| v[3]==0));
    }

    #[test]
    fn conflicting_line_tags_do_not_silently_override() {
        for tag in [r"\pos(0,0)\move(1,1,2,2)",r"\org(1,1)\org(2,2)",
            r"\clip(0,0,8,8)\iclip(1,1,2,2)",r"\fad(0,0)\fade(0,0,0,0,0,1,1)",
            r"\fade(1,2)",r"\fad(1,2,3,4,5,6,7)"] {
            assert!(draw(tag,1500).is_err(),"{tag}");
        }
        let v = draw(r"\pos(0,0)\clip(0,0,2,6)\t(\clip(0,0,6,6))",2000).unwrap();
        assert_eq!(v.iter().filter(|p| p[3]!=0).count(),24);
    }
}
