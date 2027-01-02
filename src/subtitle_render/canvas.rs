use super::script::{Script,Line,Paint};
use crate::text_shaping::Face;
use super::{bad,no,number,over,blur,R,math};
use crate::font::{Contour,Piece,Point};
use crate::text_shaping::japanese_breaks;

type Paths=Vec<Vec<Point>>;
type Color=[u8;4];

fn charge(left:&mut usize,n:usize) -> R<()> {
    *left=left.checked_sub(n).ok_or_else(|| no("subtitle frame complexity limit"))?;
    Ok(())
}
fn mid(a:Point,b:Point) -> Point { ((a.0+b.0)*0.5,(a.1+b.1)*0.5) }
fn curve(path:&mut Vec<Point>,b:Point,c:Point,d:Point,depth:u8) -> R<()> {
    let a=*path.last().ok_or_else(|| bad("curve without starting point"))?;
    let e=|(x,y):Point,(u,v):Point,(s,t):Point| (x+s-2.*u).abs()+(y+t-2.*v).abs();
    if depth==0 || e(a,b,c).max(e(b,c,d))<0.25 {
        if path.len()>65536 { return Err(no("too many flattened curve points")); }
        path.push(d);
    } else {
        let (ab,bc,cd)=(mid(a,b),mid(b,c),mid(c,d));
        let (abc,bcd)=(mid(ab,bc),mid(bc,cd));
        curve(path,ab,abc,mid(abc,bcd),depth-1)?;
        curve(path,bcd,cd,d,depth-1)?;
    }
    Ok(())
}
fn blend(a:Point,b:Point) -> Point { ((a.0+2.*b.0)/3.,(a.1+2.*b.1)/3.) }

fn outline(src:Vec<Contour>,transform:impl Fn(Point)->Point,left:&mut usize) -> R<Paths> {
    let mut result=Vec::new();
    for c in src {
        charge(left,c.pieces.len()+1)?;
        let mut path=vec![transform(c.start)];
        for part in c.pieces {
            match part {
                Piece::Line(p)=>path.push(transform(p)),
                Piece::Curve(q,d)=>{
                    let b=transform(q);
                    let z=transform(d);
                    let a=*path.last().ok_or_else(|| bad("missing curve start"))?;
                    curve(&mut path,blend(a,b),blend(z,b),z,9)?;
                }
                Piece::Cubic(a,b,d)=>curve(&mut path,transform(a),transform(b),transform(d),9)?,
            }
        }
        charge(left,path.len())?;
        result.push(path);
    }
    Ok(result)
}

fn vector(text:&str,level:u8) -> R<Paths> {
    if !(1..=16).contains(&level) { return Err(bad("bad drawing scale")); }
    let unit=(1u32<<(level-1)) as f64;
    let mut result=Vec::new();
    let mut path=Vec::new();
    let mut it=text.split_whitespace().peekable();
    let mut total=0;
    while let Some(cmd)=it.next() {
        let mut points=Vec::new();
        while let Some(&s)=it.peek() {
            if s.starts_with(|c:char| c.is_ascii_alphabetic()) { break; }
            it.next();
            let y=it.next().ok_or_else(|| bad("missing drawing ordinate"))?;
            points.push((number(s)?/unit,number(y)?/unit));
        }
        match cmd {
            "m"|"n" if points.len()==1=>{
                if !path.is_empty() { total+=path.len(); result.push(std::mem::take(&mut path)); }
                path=points;
            }
            "l" if !path.is_empty() && !points.is_empty()=>path.extend(points),
            "b" if !points.is_empty() && points.len()%3==0=>{
                for p in points.chunks_exact(3) { curve(&mut path,p[0],p[1],p[2],10)?; }
            }
            "s" if !path.is_empty() && points.len()>=3=>{
                let a=path.pop().ok_or_else(|| bad("missing spline origin"))?;
                points.insert(0,a);
                while it.peek()==Some(&"p") {
                    it.next();
                    let x=number(it.next().ok_or_else(|| bad("short spline"))?)?;
                    let y=number(it.next().ok_or_else(|| bad("short spline"))?)?;
                    points.push((x/unit,y/unit));
                }
                if it.peek()==Some(&"c") { it.next(); points.extend_from_within(..3); }
                let smooth=|a,b,c| mid(blend(a,b),blend(c,b));
                path.push(smooth(points[0],points[1],points[2]));
                for p in points.windows(4) {
                    curve(&mut path,blend(p[2],p[1]),blend(p[1],p[2]),smooth(p[1],p[2],p[3]),10)?;
                }
            }
            _=>return Err(bad("invalid ASS drawing command or point count")),
        }
        if total+path.len()>65536 { return Err(no("drawing complexity limit")); }
    }
    if !path.is_empty() { result.push(path); }
    if result.is_empty() { return Err(bad("empty drawing")); }
    Ok(result)
}

fn rect(x:f64,y:f64,w:f64,h:f64) -> Vec<Point> { vec![(x,y),(x+w,y),(x+w,y+h),(x,y+h)] }

struct Mask { x:i32,y:i32,w:usize,h:usize,data:Vec<u8> }
impl Mask {
    fn at(&self,x:i32,y:i32) -> u8 {
        let (u,v)=((x-self.x) as usize,(y-self.y) as usize);
        if u<self.w && v<self.h { self.data[v*self.w+u] } else {0}
    }

    // Nonzero winding. Four vertical samples and exact horizontal coverage.
    fn fill(paths:&Paths,canvas:(usize,usize),pad:i32,left:&mut usize) -> R<Self> {
        let (mut x0,mut y0,mut x1,mut y1)=(canvas.0 as i32+pad,canvas.1 as i32+pad,-pad,-pad);
        for &(x,y) in paths.iter().flatten() {
            if !(-1e8..=1e8).contains(&x) || !(-1e8..=1e8).contains(&y) { return Err(bad("invalid projected point")); }
            x0=x0.min(x.floor() as i32);
            y0=y0.min(y.floor() as i32);
            x1=x1.max(x.ceil() as i32);
            y1=y1.max(y.ceil() as i32);
        }
        x0=(x0-pad).max(-pad);
        y0=(y0-pad).max(-pad);
        x1=(x1+pad).min(canvas.0 as i32+pad);
        y1=(y1+pad).min(canvas.1 as i32+pad);
        let w=(x1-x0).max(0) as usize;
        let h=(y1-y0).max(0) as usize;
        if w==0 || h==0 { return Ok(Self{x:0,y:0,w:0,h:0,data:Vec::new()}); }
        let n=super::area(w,h)?;
        charge(left,n)?;
        let mut lines=vec![Vec::<(f64,i32)>::new();h*4];
        for path in paths {
            for (&(a,b),&(c,d)) in path.iter().zip(path.iter().cycle().skip(1)) {
                if b==d { continue; }
                let row=|y:f64| ((y-y0 as f64)*4.-0.5).ceil().clamp(0.,4.*h as f64) as usize;
                let (first,last)=(row(b.min(d)),row(b.max(d)));
                charge(left,16*(last-first))?;
                for (k,line) in lines[first..last].iter_mut().enumerate() {
                    let y=y0 as f64+((k+first) as f64+0.5)/4.;
                    let x=a+(y-b)/(d-b)*(c-a)-x0 as f64;
                    line.push((x.clamp(0.,w as f64),if d>b {1} else {-1}));
                }
            }
        }
        let mut data=vec![0;n];
        let mut sums=vec![0.;w];
        for (j,row) in lines.chunks_exact_mut(4).enumerate() {
            sums.fill(0.);
            for line in row {
                line.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
                let mut start=0.;
                let mut winding=0;
                for &(end,dir) in line.iter() {
                    if winding==0 { start=end; }
                    winding+=dir;
                    if winding==0 && end>start {
                        for k in start.floor() as usize..end.ceil() as usize {
                            sums[k]+=end.min(k as f64+1.)-start.max(k as f64);
                        }
                    }
                }
            }
            for (dst,v) in data[j*w..].iter_mut().zip(&sums) { *dst=(v*63.75_f64).round() as u8; }
        }
        Ok(Self{x:x0,y:y0,w,h,data})
    }

    fn expand(&self,rx:f64,ry:f64,left:&mut usize) -> R<Vec<u8>> {
        let mut result=self.data.clone();
        let (a,b)=(rx.ceil() as i32,ry.ceil() as i32);
        if a+b==0 { return Ok(result); }
        for dy in -b..=b {
            for dx in -a..=a {
                let x=dx as f64/rx.max(0.001);
                let y=dy as f64/ry.max(0.001);
                let dist=(x*x+y*y).sqrt();
                let weight=(1.+(1.-dist)*rx.max(ry)).clamp(0.,1.);
                if weight<=0. { continue; }
                charge(left,self.data.len())?;
                let l=(-dx).max(0) as usize;
                let r=self.w.saturating_sub(dx.max(0) as usize);
                if l>=r { continue; }
                for j in (-dy).max(0) as usize..self.h.saturating_sub(dy.max(0) as usize) {
                    let src=&self.data[j*self.w+l..j*self.w+r];
                    let start=(j as i32+dy) as usize*self.w+(l as i32+dx) as usize;
                    for (dst,&v) in result[start..].iter_mut().zip(src) {
                        *dst=(*dst).max((v as f64*weight).round() as u8);
                    }
                }
            }
        }
        Ok(result)
    }
}

struct Item<'a> { paint:&'a Paint,paths:Paths,width:f64,up:f64,down:f64,color:Option<Color>,bitmap:Option<crate::text_shaping::Bitmap>,break_after:bool,space:bool }
struct Row<'a> { items:Vec<Item<'a>>,width:f64,up:f64,down:f64 }

pub(super) struct Renderer<'a> {
    script:&'a Script,fonts:&'a [Face],size:(usize,usize),scale:[f64;2],left:usize,
    positions:Vec<(i32,[f64;4])>,
}

impl<'a> Renderer<'a> {
    pub(super) fn new(script:&'a Script,fonts:&'a [Face],w:usize,h:usize) -> Self {
        Self{script,fonts,size:(w,h),scale:[w as f64/script.resolution.0 as f64,h as f64/script.resolution.1 as f64],
            left:200_000_000,positions:Vec::new()}
    }

    fn face(&self,p:&Paint,c:char) -> R<&'a Face> {
        let name=p.font.trim_start_matches('@').to_lowercase();
        let mut best=None;
        let mut rank=0;
        for f in self.fonts {
            let n=f.name.to_lowercase();
            let score=1+usize::from(n==name || n.starts_with(&(name.clone()+" ")))*4+
                usize::from(f.bold==p.bold)+usize::from(f.italic==p.italic);
            if score>rank && f.glyph(c)?.is_some() { best=Some(f); rank=score; }
        }
        best.ok_or_else(|| no(&format!("no supplied font contains U+{:04X}",c as u32)))
    }

    fn items<'b>(&mut self,p:&'b Paint,text:&str,out:&mut Vec<Item<'b>>) -> R<()> {
        if p.scale.iter().any(|x| !(0.0..=100.).contains(x)) || !(0.0..=16384.).contains(&p.size) {
            return Err(bad("invalid scale or size"));
        }
        if p.drawing>0 {
            let mut paths=vector(text,p.drawing)?;
            let (mut width,mut height)=(0f64,0f64);
            for (x,y) in paths.iter_mut().flatten() {
                *x*=p.scale[0]; *y*=p.scale[1];
                width=width.max(*x);
                height=height.max(*y);
            }
            for (_,y) in paths.iter_mut().flatten() { *y-=height-p.baseline; }
            out.push(Item{paint:p,paths,width,up:height-p.baseline,down:p.baseline,color:None,bitmap:None,break_after:true,space:false});
            return Ok(());
        }
        let vertical=p.font.starts_with('@');
        let breaks=japanese_breaks(text)?;
        let mut pieces:Vec<(usize,&Face)>=Vec::new();
        for (byte,c) in text.char_indices() {
            if matches!(c,'\u{fe0e}'|'\u{fe0f}') && !pieces.is_empty() { continue; }
            let f=self.face(p,c)?;
            if !pieces.last().is_some_and(|v| std::ptr::eq(v.1,f)) { pieces.push((byte,f)); }
        }
        if pieces.len()>512 { return Err(no("too many font switches")); }
        let mut y=0.;
        for (j,&(start,f)) in pieces.iter().enumerate() {
            let end=pieces.get(j+1).map_or(text.len(),|x| x.0);
            let unit=p.size/(f.ascent+f.descent);
            let (sx,sy)=(unit*p.scale[0],unit*p.scale[1]);
            let glyphs=f.shape(&text[start..end],vertical,self.script.kerning)?;
            for g in glyphs {
                charge(&mut self.left,4096)?;
                let at=start+g.cluster;
                let ch=text[at..].chars().next().ok_or_else(|| bad("missing cluster"))?;
                let width=if vertical {0.} else {g.advance*sx+p.space*p.scale[0]};
                if let Some(bitmap)=f.bitmap(g.glyph)? {
                    charge(&mut self.left,bitmap.pixels.len()*64)?;
                    let bx=f.em*sx/bitmap.ppem as f64;
                    let by=f.em*sy/bitmap.ppem as f64;
                    let path=rect(bitmap.x as f64*bx,-(bitmap.y as f64)*by,bitmap.width as f64*bx,bitmap.height as f64*by);
                    out.push(Item{paint:p,paths:vec![path],width,up:f.ascent*sy,down:f.descent*sy,
                        color:Some(p.colors[0]),bitmap:Some(bitmap),break_after:true,space:false});
                    continue;
                }
                let mut layers=f.colors(g.glyph,p.colors[0])?;
                let color=!layers.is_empty();
                if !color { layers.push((g.glyph,p.colors[0])); }
                let count=layers.len();
                for (i,(id,rgba)) in layers.into_iter().enumerate() {
                    let shear=if p.italic && !f.italic {0.2} else {0.};
                    let offset=if vertical { (f.ascent*sy,y) } else { (0.,0.) };
                    let mut paths=outline(f.outline(id)?,|(x,v)| {
                        let (x,z)=((x+g.x+v*shear)*sx,-(v+g.y)*sy);
                        if vertical { (x,z+offset.0+offset.1) } else { (x,z) }
                    },&mut self.left)?;
                    if p.bold && !f.bold {
                        let mut extra=paths.clone();
                        for (x,_) in extra.iter_mut().flatten() { *x+=p.size*0.03; }
                        paths.extend(extra);
                    }
                    if p.underline {
                        let (pos,thick)=f.underline()?;
                        paths.push(rect(0.,-pos*sy,width,thick*sy));
                    }
                    if p.strike { paths.push(rect(0.,-p.size*0.26,width,(p.size*0.05).max(1.))); }
                    let last=i+1==count;
                    out.push(Item{paint:p,paths,width:if last {width} else {0.},
                        up:if vertical {0.} else {f.ascent*sy},down:if vertical {0.} else {f.descent*sy},
                        color:color.then_some(rgba),bitmap:None,break_after:last && breaks.binary_search(&(at+ch.len_utf8())).is_ok(),
                        space:ch==' '});
                }
                if vertical { y+=g.advance*sy+p.space; }
            }
        }
        if vertical {
            if let Some(last)=out.last_mut() { last.width=p.size*p.scale[0]; last.down=y; }
        }
        Ok(())
    }

    fn rows<'b>(&mut self,line:&'b Line) -> R<Vec<Row<'b>>> {
        let mut paragraphs=vec![Vec::new()];
        for (p,s) in &line.runs {
            for (i,part) in s.split('\n').enumerate() {
                if i!=0 { paragraphs.push(Vec::new()); }
                if !part.is_empty() {
                    self.items(p,part,paragraphs.last_mut().ok_or_else(|| bad("missing paragraph"))?)?;
                }
            }
        }
        let mut rows=Vec::new();
        let limit=(self.script.resolution.0 as f64-line.margin[0]-line.margin[1]).max(1.);
        for para in paragraphs {
            let total:f64=para.iter().map(|x| x.width).sum();
            let target=if matches!(line.wrap,0|3) { total/(total/limit).ceil().max(1.) } else {limit};
            let mut iter=para.into_iter().peekable();
            let mut empty=true;
            while iter.peek().is_some() || empty {
                empty=false;
                let mut row=Row{items:Vec::new(),width:0.,up:0.,down:0.};
                let mut choices=Vec::new();
                while let Some(x)=iter.next() {
                    row.width+=x.width;
                    let cut=x.break_after;
                    row.items.push(x);
                    if line.wrap!=2 && cut {
                        choices.push((row.items.len(),row.width));
                        if row.width>=target && (row.width>=limit || line.wrap!=1) { break; }
                    }
                }
                if choices.len()>1 {
                    let (len,w)=choices[choices.len()-2];
                    if row.width>limit || (line.wrap==3 && row.width-target>=target-w) ||
                        (line.wrap==0 && row.width-target>target-w) {
                        let rest=row.items.split_off(len);
                        row.width=w;
                        let mut all=rest;
                        all.extend(iter);
                        iter=all.into_iter().peekable();
                    }
                }
                while row.items.last().is_some_and(|x| x.space) {
                    if let Some(x)=row.items.pop() { row.width-=x.width; }
                }
                for x in &row.items { row.up=row.up.max(x.up); row.down=row.down.max(x.down); }
                if row.items.is_empty() { row.up=line.runs.first().map_or(0.,|r| r.0.size*0.5); }
                rows.push(row);
                if rows.len()>1024 { return Err(no("too many subtitle lines")); }
            }
        }
        Ok(rows)
    }

    pub(super) fn draw(&mut self,line:&Line,image:&mut [Color],layer:i32) -> R<()> {
        charge(&mut self.left,10000)?;
        let rows=self.rows(line)?;
        let height:f64=rows.iter().map(|x| x.up+x.down).sum();
        let width=rows.iter().map(|x| x.width).fold(0.,f64::max);
        let col=(line.align-1)%3;
        let level=(line.align-1)/3;
        let [ml,mr,mv]=line.margin;
        let (w,h)=(self.script.resolution.0 as f64,self.script.resolution.1 as f64);
        let pos=line.pos.unwrap_or([match col {0=>ml,1=>(w+ml-mr)*0.5,_=>w-mr},
            match level {0=>h-mv,1=>h*0.5,_=>mv}]);
        let mut y=pos[1]-height*(2-level) as f64/2.;
        let x=pos[0]-width*col as f64/2.;
        if line.pos.is_none() {
            for _ in 0..=self.positions.len() {
                charge(&mut self.left,self.positions.len()+1)?;
                let hit=self.positions.iter().find(|(l,[a,b,c,d])| *l==layer && x<*c && x+width>*a && y<*d && y+height>*b);
                let Some((_,[_,top,_,bottom]))=hit else { break };
                y=if level==0 {top-height} else {*bottom};
            }
            self.positions.push((layer,[x,y,x+width,y+height]));
        }
        let origin=line.origin.unwrap_or(pos);
        let clip=if let Some((v,inverse))=&line.clip {
            let mut paths=if v.trim_start().starts_with('m') { vector(v,1)? }
            else if let Some((level,path))=v.split_once(',').filter(|x| x.1.trim_start().starts_with('m')) {
                vector(path,level.trim().parse().map_err(|_| bad("bad clip scale"))?)?
            } else {
                let r=v.split(',').take(5).map(number).collect::<R<Vec<_>>>()?;
                if r.len()!=4 || r[0]>r[2] || r[1]>r[3] { return Err(bad("bad rectangle clip")); }
                vec![rect(r[0],r[1],r[2]-r[0],r[3]-r[1])]
            };
            for (x,y) in paths.iter_mut().flatten() { *x*=self.scale[0]; *y*=self.scale[1]; }
            Some((Mask::fill(&paths,self.size,0,&mut self.left)?,*inverse))
        } else {None};
        for row in rows {
            y+=row.up;
            let mut x=pos[0]-row.width*col as f64/2.;
            let mut iter=row.items.into_iter().peekable();
            while let Some(item)=iter.next() {
                let p=item.paint;
                let mut width=item.width;
                let mut paths=item.paths;
                if item.color.is_none() {
                    while iter.peek().is_some_and(|x| std::ptr::eq(x.paint,p) && x.color.is_none()) {
                        let Some(mut next)=iter.next() else {break};
                        for (a,_) in next.paths.iter_mut().flatten() { *a+=width; }
                        width+=next.width;
                        paths.extend(next.paths);
                    }
                }
                let [(cx,sx),(cy,sy),(cz,sz)]=p.rotation.map(|v| math::turn(v/180.));
                let transform=|(a,b):Point| -> Point {
                    let u=x+a+b*p.shear[0]-origin[0];
                    let v=y+b+a*p.shear[1]-origin[1];
                    let (u,v)=(cz*u+sz*v,cz*v-sz*u);
                    let (v,z)=(cx*v,-sx*v);
                    let (u,z)=(cy*u-sy*z,sy*u+cy*z);
                    // Perspective calibrated with the projected edges of a 120 by 80 rectangle.
                    let r=312.5/(312.5+z).max(1.);
                    ((origin[0]+u*r)*self.scale[0],(origin[1]+v*r)*self.scale[1])
                };
                for point in paths.iter_mut().flatten() { *point=transform(*point); }
                let mut colors=p.colors;
                if let Some(c)=item.color { colors[0]=c; }
                for c in &mut colors { c[3]=(c[3] as f64*line.fade).round() as u8; }
                let mut split=f64::NEG_INFINITY;
                if let Some((mode,a,b))=p.karaoke {
                    if mode==2 && line.time<a { colors[2][3]=0; }
                    if mode==1 && b>a { split=(x+width*((line.time-a)/(b-a)).clamp(0.,1.))*self.scale[0]; }
                    if line.time<a { colors[0]=colors[1]; }
                }
                let scale=if self.script.scaled_border {self.scale} else {[1.;2]};
                let (rx,ry)=(p.border[0]*scale[0],p.border[1]*scale[1]);
                let sigma=p.blur*self.scale[1];
                let (dx,dy)=(p.shadow[0]*scale[0],p.shadow[1]*scale[1]);
                if !(0.0..=64.).contains(&rx) || !(0.0..=64.).contains(&ry) || !(0.0..=32.).contains(&sigma)
                    || dx.abs()>512. || dy.abs()>512. { return Err(no("excessive decoration extent")); }
                let pad=(rx.max(ry)+sigma*3.+p.edge as f64+dx.abs().max(dy.abs())).ceil() as i32+1;
                let mut m=Mask::fill(&paths,self.size,pad,&mut self.left)?;
                let mut pixels=Vec::new();
                if let Some(bm)=item.bitmap {
                    let q=&paths[0];
                    let sub=|(a,b):Point,(c,d):Point| (a-c,b-d);
                    let cross=|(a,b):Point,(c,d):Point| a*d-b*c;
                    pixels.resize(m.data.len(),[0;4]);
                    for (i,alpha) in m.data.iter_mut().enumerate() {
                        if *alpha==0 { continue; }
                        let z=(m.x as f64+(i%m.w) as f64+0.5,m.y as f64+(i/m.w) as f64+0.5);
                        let mut sample=None;
                        for k in [0,2] {
                            let a=sub(q[(k+1)%4],q[k]);
                            let b=sub(q[(k+3)%4],q[k]);
                            let c=sub(z,q[k]);
                            let det=cross(a,b);
                            if det.abs()<1e-10 { continue; }
                            let (x,y)=(cross(c,b)/det,cross(a,c)/det);
                            if x>=0. && y>=0. && x+y<=1. {
                                sample=Some(if k==0 {(x,y)} else {(1.-x,1.-y)});
                                break;
                            }
                        }
                        if let Some((u,v))=sample {
                            let j=((u*bm.width as f64) as usize).min(bm.width-1);
                            let l=((v*bm.height as f64) as usize).min(bm.height-1);
                            let mut pixel=bm.pixels[l*bm.width+j];
                            *alpha=((*alpha as u16*pixel[3] as u16+127)/255) as u8;
                            pixel[3]=colors[0][3];
                            pixels[i]=pixel;
                        } else { *alpha=0; }
                    }
                }
                let has_edge=rx+ry>0. || p.boxed;
                let mut outer=if p.boxed {
                    let boxpath=rect(-rx,-row.up-ry,width+2.*rx,row.up+row.down+2.*ry).into_iter().map(transform).collect();
                    let b=Mask::fill(&vec![boxpath],self.size,pad,&mut self.left)?;
                    self.composite(&b,&b.data,colors[2],colors[2],0.,[0,0],&clip,image,&[]);
                    Vec::new()
                } else { m.expand(rx,ry,&mut self.left)? };
                if !outer.is_empty() {
                    let filter=if has_edge {&mut outer} else {&mut m.data};
                    if sigma>0. {
                        charge(&mut self.left,filter.len()*(4*(3.*sigma).ceil() as usize+2))?;
                        blur(filter,m.w,m.h,sigma);
                    }
                    for _ in 0..p.edge {
                        charge(&mut self.left,filter.len()*6)?;
                        for step in [1,m.w] {
                            let input=filter.clone();
                            for j in step..input.len().saturating_sub(step) {
                                filter[j]=((input[j-step] as u16+2*input[j] as u16+input[j+step] as u16+2)/4) as u8;
                            }
                        }
                    }
                    if dx!=0. || dy!=0. {
                        self.composite(&m,if has_edge {&outer} else {&m.data},colors[3],colors[3],0.,
                            [dx.round() as i32,dy.round() as i32],&clip,image,&[]);
                    }
                    if has_edge {
                        for (v,&a) in outer.iter_mut().zip(&m.data) { *v=v.saturating_sub(a); }
                        self.composite(&m,&outer,colors[2],colors[2],0.,[0,0],&clip,image,&[]);
                    }
                }
                self.composite(&m,&m.data,colors[0],colors[1],split,[0,0],&clip,image,&pixels);
                x+=width;
            }
            y+=row.down;
        }
        Ok(())
    }

    fn composite(&self,m:&Mask,data:&[u8],fg:Color,other:Color,split:f64,shift:[i32;2],
        clip:&Option<(Mask,bool)>,image:&mut [Color],pixels:&[Color]) {
        for (i,&a) in data.iter().enumerate() {
            if a==0 { continue; }
            let x=m.x+(i%m.w) as i32+shift[0];
            let y=m.y+(i/m.w) as i32+shift[1];
            if x<0 || y<0 || x as usize>=self.size.0 || y as usize>=self.size.1 { continue; }
            let coverage=if let Some((c,inverse))=clip {
                let v=c.at(x,y);
                let weight=if *inverse {255-v} else {v};
                ((a as u16*weight as u16+127)/255) as u8
            } else {a};
            let color=if let Some(&v)=pixels.get(i) {v} else if split.is_finite() && x as f64>=split {other} else {fg};
            over(&mut image[y as usize*self.size.0+x as usize],color,coverage);
        }
    }
}
