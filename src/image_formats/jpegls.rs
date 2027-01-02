//! ITU-T T.87, Annexes A–D and F. https://www.itu.int/rec/T-REC-T.87-199806-I/en
//! Extend the single-component coder from image_formats_2 with variable
//! precision, preset parameters, bounded error and all three scan orders.
use super::*;

type Pixel = [u16;3];

#[derive(Clone,Copy)]
struct Params {
    max:i32,near:i32,range:i32,threshold:[i32;3],reset:i32,qbpp:u32,limit:u32,
}

impl Params {
    fn new(bits:u8,near:u8,preset:[i32;5]) -> R<Self> {
        if !(2..=16).contains(&bits) { return Err(limit("JPEG-LS expects 2 to 16 bits")); }
        let near = i32::from(near);
        let max = if preset[0]==0 { (1<<bits)-1 } else { preset[0] };
        let reset = if preset[4]==0 {64} else {preset[4]};
        if max>=1<<bits || near>max/2 || !(3..=max.max(255)).contains(&reset) {
            return Err(bad("invalid JPEG-LS maximum, NEAR or RESET"));
        }
        let range = (max+2*near)/(2*near+1)+1;
        let qbpp = i32::BITS-(range-1).leading_zeros();
        let bpp = (i32::BITS-max.leading_zeros()).max(2);
        let limit = 2*(bpp+bpp.max(8));
        let mut threshold = if max>=128 {
            let f = (max.min(4095)+128)/256;
            [f+2+3*near,4*f+3+5*near,17*f+4+7*near]
        } else {
            let f = 256/(max+1);
            [(3/f+3*near).max(2),(7/f+5*near).max(3),(21/f+7*near).max(4)]
        };
        let mut low = near+1;
        for (i,t) in threshold.iter_mut().enumerate() {
            if preset[i+1]!=0 { *t = preset[i+1]; }
            else if !(low..=max).contains(t) { *t = low; }
            if !(low..=max).contains(t) { return Err(bad("invalid JPEG-LS gradient thresholds")); }
            low = *t;
        }
        Ok(Self{max,near,range,threshold,reset,qbpp,limit})
    }

    fn quant(self,d:i32) -> i32 {
        let v = d.abs();
        if v<=self.near {0}
        else { d.signum()*(1+self.threshold.iter().filter(|&&t| v>=t).count() as i32) }
    }

    fn error(self,d:i32) -> i32 {
        let e = (d.signum()*((d.abs()+self.near)/(2*self.near+1))).rem_euclid(self.range);
        if e>=(self.range+1)/2 { e-self.range } else {e}
    }

    fn reconstruct(self,prediction:i32,sign:i32,e:i32) -> R<u16> {
        if !(-self.range/2..=(self.range-1)/2).contains(&e) {
            return Err(bad("JPEG-LS prediction error out of range"));
        }
        let step = 2*self.near+1;
        let mut v = prediction+sign*e*step;
        if v < -self.near { v += self.range*step; }
        else if v>self.max+self.near { v -= self.range*step; }
        Ok(v.clamp(0,self.max) as u16)
    }
}

// T.87 A and F. Share the context transitions, but read the coded numbers
// from the input during decoding and derive them from samples during encoding.
struct Stream<'a> {
    input:&'a [u8],output:Vec<u8>,write:bool,index:usize,used:u8,byte:u8,
}

impl Stream<'_> {
    fn field(&mut self,n:u32,value:i32) -> R<i32> {
        let mut result = 0;
        for k in (0..n).rev() {
            let bit = if self.write { (value>>k)&1 } else {
                let b = *self.input.get(self.index).ok_or_else(|| bad("short JPEG-LS scan"))?;
                ((b>>(7-self.used))&1) as i32
            };
            self.byte |= (bit as u8)<<(7-self.used);
            self.used+=1;
            result = (result<<1)|bit;
            if self.used==8 {
                if self.write { self.output.push(self.byte); }
                else if self.byte!=self.input[self.index] { return Err(bad("invalid JPEG-LS stuffed bit")); }
                self.index+=1;
                self.used = u8::from(self.byte==255);
                self.byte = 0;
            }
        }
        Ok(result)
    }

    fn golomb(&mut self,k:u32,limit:u32,qbpp:u32,value:i32) -> R<i32> {
        let mut prefix = 0;
        let cutoff = limit-qbpp-1;
        while self.field(1,i32::from(prefix==cutoff || prefix as i32==value>>k))?==0 {
            prefix+=1;
            if prefix>cutoff { return Err(bad("invalid JPEG-LS Golomb prefix")); }
        }
        // RItype=map=0 can map the most negative error to RANGE.
        if prefix==cutoff {
            let v = self.field(qbpp,value-1)?+1;
            if (v>>k)<cutoff as i32 { return Err(bad("unnecessary JPEG-LS Golomb escape")); }
            Ok(v)
        } else { Ok(((prefix as i32)<<k)+self.field(k,value)?) }
    }

    fn pad(&mut self) -> R<()> {
        if self.used!=0 && self.field(8-u32::from(self.used),0)?!=0 { return Err(bad("invalid JPEG-LS padding")); }
        Ok(())
    }
}

#[derive(Clone,Copy)]
struct Context { n:i32,a:i64,b:i32,c:i32 }

impl Context {
    fn order(self,extra:i32) -> u32 {
        let mut k = 0;
        while (i64::from(self.n)<<k)<self.a+i64::from(extra) { k+=1; }
        k
    }

    fn update(&mut self,amount:i32,bias:i32,reset:i32) {
        self.a += i64::from(amount);
        self.b += bias;
        if self.n==reset { self.n/=2; self.a/=2; self.b>>=1; }
        self.n+=1;
    }
}

struct Model {
    params:Params,
    contexts:[Context;367],
    indices:[usize;3],
}

impl Model {
    fn new(params:Params) -> Self {
        let a = i64::from(((params.range+32)/64).max(2));
        Self{params,contexts:[Context{n:1,a,b:0,c:0};367],indices:[0;3]}
    }

    fn regular(&mut self,s:&mut Stream<'_>,key:i32,predict:i32,v:u16) -> R<u16> {
        let p = self.params;
        let m = &mut self.contexts[key.unsigned_abs() as usize];
        let sign = if key<0 {-1} else {1};
        let prediction = (predict+sign*m.c).clamp(0,p.max);
        let k = m.order(0);
        let reverse = i32::from(p.near==0 && k==0 && 2*m.b<=-m.n);
        let e = p.error((i32::from(v)-prediction)*sign);
        let code = s.golomb(k,p.limit,p.qbpp,((2*e)^(e>>31))^reverse)?^reverse;
        let error = (code>>1)^-(code&1);
        let value = p.reconstruct(prediction,sign,error)?;
        m.update(error.abs(),error*(2*p.near+1),p.reset);
        if m.b<=-m.n {
            m.c = (m.c-1).max(-128);
            m.b = (m.b+m.n).max(1-m.n);
        } else if m.b>0 {
            m.c = (m.c+1).min(127);
            m.b = (m.b-m.n).min(0);
        }
        Ok(value)
    }

    fn interrupt(&mut self,s:&mut Stream<'_>,a:i32,b:i32,v:u16,order:u32,joint:bool) -> R<u16> {
        let p = self.params;
        let same = i32::from(!joint && (a-b).abs()<=p.near);
        let m = &mut self.contexts[365+same as usize];
        let k = m.order(same*(m.n/2));
        let sign = if same==0 && a>b {-1} else {1};
        let prediction = if same==1 {a} else {b};
        let err = p.error((i32::from(v)-prediction)*sign);
        let reverse = k==0 && 2*m.b<m.n;
        let flag = i32::from(if reverse {err>0} else {err<0});
        let code = s.golomb(k,p.limit-1-order,p.qbpp,2*err.abs()-same-flag)?;
        let mag = (code+same+1)/2;
        let e = if ((code+same)%2!=0)^reverse {-mag} else {mag};
        let value = p.reconstruct(prediction,sign,e)?;
        m.update((code+1-same)/2,i32::from(e<0),p.reset);
        Ok(value)
    }

    fn line(&mut self,s:&mut Stream<'_>,pixels:&mut [Pixel],w:usize,y:usize,channels:&[usize]) -> R<()> {
        const J:[u32;32] = [0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,5,5,6,6,7,7,8,9,10,11,12,13,14,15];
        let p = self.params;
        let mut i = y*w;
        let end = i+w;
        let mut index = self.indices[channels[0]];
        while i<end {
            let mut left = [0;3];
            let mut keys = [0;3];
            let mut predictors = [0;3];
            for &ch in channels {
                let above = |pos:usize| if y==0 {0} else {i32::from(pixels[pos-w][ch])};
                let b = above(i);
                let a = if i==y*w {b} else {i32::from(pixels[i-1][ch])};
                let c = if i!=y*w {above(i-1)} else if y>=2 {above(i-w)} else {0};
                let d = if i+1==end {b} else {above(i+1)};
                left[ch] = a;
                keys[ch] = 81*p.quant(d-b)+9*p.quant(b-c)+p.quant(c-a);
                predictors[ch] = (a+b-c).clamp(a.min(b),a.max(b));
            }
            if keys!=[0;3] {
                for &ch in channels {
                    pixels[i][ch] = self.regular(s,keys[ch],predictors[ch],pixels[i][ch])?;
                }
                i+=1;
                continue;
            }
            let mut run = if s.write {
                pixels[i..end].iter().take_while(|v|
                    channels.iter().all(|&ch| (i32::from(v[ch])-left[ch]).abs()<=p.near)).count()
            } else {0};
            let start = i;
            while i<end {
                let span = 1usize<<J[index];
                let take = span.min(end-i);
                if s.field(1,i32::from(run>=take))?==0 { break; }
                if span==take { index = (index+1).min(31); }
                run = run.saturating_sub(take);
                i += take;
            }
            let order = J[index];
            if i<end {
                i += s.field(order,run as i32)? as usize;
                if i>=end { return Err(bad("JPEG-LS run crosses scanline")); }
                index = index.saturating_sub(1);
            }
            for v in &mut pixels[start..i] {
                for &ch in channels { v[ch] = left[ch] as u16; }
            }
            if i<end {
                let mut changed = false;
                for &ch in channels {
                    let b = if y==0 {0} else {i32::from(pixels[i-w][ch])};
                    let v = self.interrupt(s,left[ch],b,pixels[i][ch],order,channels.len()>1)?;
                    pixels[i][ch] = v;
                    changed |= i32::from(v)!=left[ch];
                }
                if !changed { return Err(bad("invalid JPEG-LS run interruption")); }
                i+=1;
            }
        }
        self.indices[channels[0]] = index;
        Ok(())
    }
}

struct Scan {
    width:usize,height:usize,channels:Vec<usize>,joint:bool,params:Params,restart:usize,
}

fn marker(r:&mut Reader<'_>) -> R<u8> {
    if r.take(1)?[0]!=255 { return Err(bad("missing JPEG-LS marker")); }
    loop {
        let b = r.take(1)?[0];
        if b!=255 { return Ok(b); }
    }
}

impl Scan {
    // Each restart interval begins with empty predictor history. Rows
    // already reconstructed for a different scan retain their samples.
    fn code(&self,s:&mut Stream<'_>,pixels:&mut Vec<Pixel>) -> R<()> {
        let w = self.width;
        for (n,start) in (0..self.height).step_by(self.restart).enumerate() {
            if n>0 {
                let mut rest = Reader(&s.input[s.index..]);
                if marker(&mut rest)?!=0xd0+((n-1)%8) as u8 { return Err(bad("wrong JPEG-LS restart marker")); }
                s.index = s.input.len()-rest.0.len();
            }
            let mut model = Model::new(self.params);
            for y in start..(start+self.restart).min(self.height) {
                if pixels.len()<(y+1)*w { pixels.resize((y+1)*w,[0;3]); }
                let rows = &mut pixels[start*w..];
                if self.joint { model.line(s,rows,w,y-start,&self.channels)?; }
                else {
                    for ch in &self.channels { model.line(s,rows,w,y-start,std::slice::from_ref(ch))?; }
                }
            }
            s.pad()?;
        }
        Ok(())
    }
}

fn word(r:&mut Reader<'_>) -> R<usize> { Ok(usize::from(u16::from_be_bytes(r.word()?))) }

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    if r.take(2)?!=[255,216] { return Err(bad("missing JPEG-LS SOI")); }
    let (mut width,mut height,mut bits) = (0,0,0);
    let mut ids = Vec::new();
    let mut maxima = [0;3];
    let mut pixels = Vec::new();
    let mut preset = [0;5];
    let mut restart = 0;
    loop {
        let kind = marker(&mut r)?;
        if kind==0xd9 { break; }
        let n = word(&mut r)?;
        if n<2 { return Err(bad("short JPEG-LS segment")); }
        let mut h = Reader(r.take(n-2)?);
        match kind {
            0xf7=>{
                if !ids.is_empty() { return Err(bad("duplicate JPEG-LS frame")); }
                bits = h.take(1)?[0];
                height = word(&mut h)?;
                width = word(&mut h)?;
                count(width,height)?;
                let components = h.take(1)?[0];
                if !matches!(components,1|3) { return Err(limit("JPEG-LS requires gray or RGB")); }
                for _ in 0..components {
                    let id = h.take(1)?[0];
                    if ids.contains(&id) { return Err(bad("duplicate JPEG-LS component")); }
                    ids.push(id);
                    if h.take(2)?!=[17,0] { return Err(limit("expected full-resolution JPEG-LS components")); }
                }
            }
            0xf8=>{
                if h.take(1)?[0]!=1 { return Err(limit("unsupported JPEG-LS mapping or size extension")); }
                for v in &mut preset { *v = word(&mut h)? as i32; }
            }
            0xdd=>restart=word(&mut h)?,
            0xda=>{
                let n = usize::from(h.take(1)?[0]);
                if n==0 || n>ids.len() { return Err(bad("invalid JPEG-LS scan component count")); }
                let mut channels = Vec::new();
                for _ in 0..n {
                    let id = h.take(1)?[0];
                    let c = ids.iter().position(|&x| x==id).ok_or_else(|| bad("unknown JPEG-LS scan component"))?;
                    if channels.contains(&c) || maxima[c]!=0 { return Err(bad("repeated JPEG-LS scan component")); }
                    channels.push(c);
                    if h.take(1)?[0]!=0 { return Err(limit("JPEG-LS mapping table")); }
                }
                let [near,mode,transform] = h.word()?;
                if mode>2 || (mode==0)!=(n==1) { return Err(bad("invalid JPEG-LS interleave mode")); }
                if transform!=0 { return Err(limit("JPEG-LS point transform")); }
                let params = Params::new(bits,near,preset)?;
                for &c in &channels { maxima[c] = params.max; }
                let scan = Scan{width,height,channels,joint:mode==2,params,restart:if restart==0 {height} else {restart}};
                let mut s = Stream{input:r.0,write:false,index:0,used:0,byte:0,output:Vec::new()};
                scan.code(&mut s,&mut pixels)?;
                r.take(s.index)?;
            }
            0xe8 if h.0.starts_with(b"mrfx")=>return Err(limit("JPEG-LS color transform")),
            0xe0..=0xef|0xfe=>continue,
            _=>return Err(limit("unknown JPEG-LS marker")),
        }
        if !h.0.is_empty() { return Err(bad("incorrect JPEG-LS segment length")); }
    }
    if ids.is_empty() || maxima[..ids.len()].contains(&0) || !r.0.is_empty() {
        return Err(bad("incomplete JPEG-LS scan set or data after EOI"));
    }
    let pixels = pixels.into_iter().map(|v| {
        let sample = |i:usize| f32::from(v[i])/maxima[i] as f32;
        let r = sample(0);
        if ids.len()==1 {[r,r,r,1.0]} else {[r,sample(1),sample(2),1.0]}
    }).collect();
    Ok(Image{width,height,pixels})
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let (width,height) = (image.width,image.height);
    if width>65535 || height>65535 { return Err(limit("JPEG-LS dimensions exceed 16 bits")); }
    if image.pixels.iter().any(|p| p[3]!=1.0) { return Err(limit("JPEG-LS expects opaque pixels")); }
    let params = Params::new(options.bits,options.near,[0;5])?;
    let colors = if image.pixels.iter().all(|p| p[0]==p[1] && p[1]==p[2]) {1} else {3};
    let mut pixels = Vec::with_capacity(image.pixels.len());
    let sample = |v:f32| (v*params.max as f32+0.5) as u16;
    for &[r,g,b,_] in &image.pixels { pixels.push([sample(r),sample(g),sample(b)]); }
    let mut out = vec![255,216,255,247,0,8+3*colors,options.bits];
    out.extend((height as u16).to_be_bytes());
    out.extend((width as u16).to_be_bytes());
    out.push(colors);
    for c in 1..=colors { out.extend([c,17,0]); }
    let n = if options.planar {1} else {colors};
    for start in (0..colors).step_by(usize::from(n)) {
        out.extend([255,218,0,6+2*n,n]);
        for c in start..start+n { out.extend([c+1,0]); }
        out.extend([options.near,u8::from(n>1),0]);
        let channels = (start..start+n).map(usize::from).collect();
        let scan = Scan{width,height,channels,joint:false,params,restart:height};
        let mut s = Stream{input:&[],write:true,index:0,used:0,byte:0,output:out};
        scan.code(&mut s,&mut pixels)?;
        out = s.output;
    }
    out.extend([255,217]);
    Ok(out)
}
