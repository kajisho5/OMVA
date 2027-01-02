use super::*;

fn unit(out:&mut Vec<u8>,previous:&mut u32,code:u8,body:&[u8]) -> R<()> {
    if body.len()>MAX_UNIT || out.len()+body.len()>MAX_UNIT { return Err(no("VC-2 packet budget exceeded")); }
    let n = (body.len()+13) as u32;
    out.extend(b"BBCD");
    out.push(code);
    out.extend(if code==16 {0} else {n}.to_be_bytes());
    out.extend(previous.to_be_bytes());
    out.extend(body);
    *previous = n;
    Ok(())
}

pub struct Encoder { cfg:Config,header:Header,previous:u32,next:u32,rate:Option<(u128,u128)>,credit:u128 }
impl Encoder {
    pub fn new(cfg:Config,first_number:u32) -> R<Self> {
        let header = cfg.header()?;
        if header.format.fields && first_number%2!=0 { return Err(bad("VC-2 field pair must start even")); }
        Ok(Self {cfg,header,previous:0,next:first_number,rate:None,credit:0})
    }
    /// Allocate a constant number of bits per second across pictures,
    /// including parse headers. The terminal 13-byte unit is separate.
    /// The configured quantizer is the lower bound for the search.
    pub fn with_bitrate(mut self,bps:u64) -> R<Self> {
        if self.previous!=0 || bps==0 || self.cfg.low_delay_bytes.is_some() || !self.cfg.slice_quantizers.is_empty() {
            return Err(bad("VC-2 rate needs an unstarted stream with automatic slice budgets"));
        }
        let f = self.header.format;
        let n = u128::from(bps)*f.fps.1 as u128;
        let d = f.fps.0 as u128*if f.fields {16} else {8};
        if n/d>MAX_UNIT as u128-16 { return Err(no("VC-2 rate exceeds packet budget")); }
        self.rate = Some((n,d));
        Ok(self)
    }

    /// Emit a picture including the sequence header on the first call.
    /// An error leaves the picture number and link offsets unchanged.
    pub fn encode(&mut self,samples:&[u16]) -> R<Vec<u8>> {
        let (mut out,mut prev) = self.packet(samples)?;
        if let Some((n,d)) = self.rate {
            let available = self.credit+n;
            let budget = (available/d) as usize;
            if out.len()>budget {
                let original = self.cfg.quantizer;
                let mut low = original;
                let mut high = if self.header.profile==Profile::LowDelay {127} else {255};
                let mut best = None;
                while high>low {
                    let q = low+1+(high-low-1)/2;
                    self.cfg.quantizer = q;
                    let attempt = self.packet(samples);
                    self.cfg.quantizer = original;
                    let (packet,link) = attempt?;
                    if packet.len()>budget { low = q; }
                    else {
                        best = Some((packet,link));
                        high = q-1;
                    }
                }
                (out,prev) = best.ok_or_else(|| no("VC-2 rate below minimum picture size"))?;
            }
            if budget-out.len()>=13 {
                let pad = budget-out.len()-13;
                unit(&mut out,&mut prev,48,&vec![0;pad])?;
            }
            self.credit = available-out.len() as u128*d;
        }
        self.previous = prev;
        self.next = self.next.wrapping_add(1);
        Ok(out)
    }

    fn packet(&self,samples:&[u16]) -> R<(Vec<u8>,u32)> {
        let cfg = &self.cfg;
        let h = self.header;
        if samples.len()!=h.format.samples()? { return Err(bad("VC-2 input picture length")); }
        let t = cfg.transform;
        let mut planes = Plane::allocate(h.format,t,cfg.max_samples)?;
        let mut source = samples;
        for (i,plane) in planes.iter_mut().enumerate() {
            let (w,height) = h.format.dimensions(i);
            plane.load(&source[..w*height])?;
            source = &source[w*height..];
            plane.transform(t,false)?;
            if h.profile!=Profile::HighQuality { plane.residuals(cfg)?; }
        }
        let mut p = Params {t,grid:(1,1),a:0,b:1,matrix:Vec::new(),blocks:cfg.codeblocks.clone(),
            differential:cfg.differential,quantizers:Vec::new()};
        let units = if h.profile.core() {
            if p.blocks.is_empty() { p.blocks.resize(t.depth+1,(1,1)); }
            vec![legacy::encode(cfg,&p,&mut planes)?]
        } else { slices::encode(cfg,h,&planes,&mut p)? };
        let mut prev = self.previous;
        let mut out = Vec::new();
        if prev==0 { unit(&mut out,&mut prev,0,&h.bytes()?)?; }
        let params = p.write(h,cfg.matrix.is_some()).data;
        let number = self.next.to_be_bytes();
        let code = h.profile.code();
        if cfg.fragment_slices==0 {
            let mut full = number.to_vec();
            full.extend(params);
            for v in units { full.extend(v); }
            unit(&mut out,&mut prev,code,&full)?;
        } else {
            let mut start = number.to_vec();
            start.extend((params.len() as u16).to_be_bytes());
            start.extend([0;2]);
            start.extend(params);
            unit(&mut out,&mut prev,code|4,&start)?;
            for (i,group) in units.chunks(cfg.fragment_slices).enumerate() {
                let offset = i*cfg.fragment_slices;
                let mut fragment = number.to_vec();
                // Section 14.2 leaves the two length bytes undefined.
                let len:usize = group.iter().map(Vec::len).sum();
                fragment.extend(u16::try_from(len).unwrap_or(0).to_be_bytes());
                fragment.extend((group.len() as u16).to_be_bytes());
                fragment.extend(((offset%p.grid.0) as u16).to_be_bytes());
                fragment.extend(((offset/p.grid.0) as u16).to_be_bytes());
                for v in group { fragment.extend(v); }
                unit(&mut out,&mut prev,code|4,&fragment)?;
            }
        }
        Ok((out,prev))
    }
    /// Append this unit after the last picture.
    pub fn finish(mut self) -> R<Vec<u8>> {
        if self.previous==0 || self.header.format.fields && self.next%2!=0 {
            return Err(bad("empty VC-2 sequence or missing second field"));
        }
        let mut out = Vec::new();
        unit(&mut out,&mut self.previous,16,&[])?;
        Ok(out)
    }
}

struct Partial { number:u32,params:Params,planes:[Plane;3],received:usize }
impl Partial {
    fn start(r:&mut Input<'_>,h:Header,number:u32,limit:usize,remaining:usize) -> R<Self> {
        let params = Params::read(r,h)?;
        // Check even the shortest possible syntax against actual
        // remaining bytes before reserving the coefficient planes.
        let minimum = match h.profile {
            Profile::LowDelay=>cells(params.grid)? as u64*params.a as u64/params.b as u64,
            Profile::HighQuality=>cells(params.grid)? as u64*(params.a as u64+4),
            _=>3*(1+3*params.t.depth as u64),
        };
        if minimum>(remaining-r.pos/8) as u64 { return Err(bad("missing VC-2 picture data")); }
        let planes = Plane::allocate(h.format,params.t,limit)?;
        Ok(Self {number,params,planes,received:0})
    }
    fn read(&mut self,r:&mut Input<'_>,h:Header,count:usize) -> R<()> {
        if h.profile.core() {
            legacy::decode(r,h.profile,&mut self.params,&mut self.planes)?;
        } else {
            if self.received+count>cells(self.params.grid)? { return Err(bad("extra VC-2 slices")); }
            for i in self.received..self.received+count {
                slices::decode(r,h.profile,&mut self.params,&mut self.planes,i)?;
            }
        }
        self.received+=count;
        Ok(())
    }
    fn finish(self,h:Header) -> R<Picture> {
        let p = self.params;
        let mut samples = Vec::with_capacity(h.format.samples()?);
        for mut plane in self.planes {
            if h.profile!=Profile::HighQuality { plane.dc(true)?; }
            plane.transform(p.t,true)?;
            plane.samples(&mut samples);
        }
        Ok(Picture { header:h,number:self.number,transform:p.t,samples,slices:p.grid,
            matrix:p.matrix,quantizers:p.quantizers })
    }
}

pub struct Decoder<'a> {
    rest:&'a [u8],header:Option<Header>,saved:&'a [u8],previous:usize,expected:Option<u32>,
    pending:Option<Partial>,limit:usize,done:bool,
}
impl<'a> Decoder<'a> {
    pub fn new(data:&'a [u8]) -> Self {
        Self {rest:data,header:None,saved:&[],previous:0,expected:None,pending:None,limit:DEFAULT_LIMIT,done:false}
    }
    /// Explicit coefficient budget for larger pictures, including padding.
    pub fn with_limit(mut self,limit:usize) -> Self { self.limit = limit; self }
    pub fn header(&self) -> Option<Header> { self.header }

    fn picture(&mut self,r:&mut Input<'_>,h:Header,code:u8) -> R<Option<Picture>> {
        let fragmented = code&4!=0;
        if code&!4!=h.profile.code() || fragmented && h.major<3 {
            return Err(bad("VC-2 picture type does not match sequence"));
        }
        let number = word(r.bytes(4)?);
        if self.expected.is_some_and(|v| v!=number) ||
            self.expected.is_none() && h.format.fields && number%2!=0 {
            return Err(bad("out of sequence VC-2 picture"));
        }
        let result = if !fragmented {
            if self.pending.is_some() { return Err(bad("interrupted VC-2 fragment sequence")); }
            let mut pic = Partial::start(r,h,number,self.limit,r.data.len())?;
            let count = cells(pic.params.grid)?;
            pic.read(r,h,count)?;
            pic.finish(h)?
        } else {
            r.bytes(2)?;
            let count = r.literal(16)?;
            if count==0 {
                if self.pending.is_some() { return Err(bad("repeated VC-2 setup fragment")); }
                self.pending = Some(Partial::start(r,h,number,self.limit,self.rest.len()-13)?);
                return Ok(None);
            }
            let mut pic = self.pending.take().ok_or_else(|| bad("VC-2 fragment lacks setup"))?;
            let x = r.literal(16)?;
            let y = r.literal(16)?;
            let grid = pic.params.grid;
            if pic.number!=number || pic.received%grid.0!=x || pic.received/grid.0!=y {
                return Err(bad("incorrect VC-2 fragment coordinates or number"));
            }
            pic.read(r,h,count)?;
            if pic.received!=cells(grid)? { self.pending = Some(pic); return Ok(None); }
            pic.finish(h)?
        };
        self.expected = Some(number.wrapping_add(1));
        Ok(Some(result))
    }

    fn step(&mut self) -> R<Option<Picture>> {
        loop {
            let data = self.rest;
            if data.len()<13 || &data[..4]!=b"BBCD" { return Err(bad("missing VC-2 parse header")); }
            let code = data[4];
            let next = word(&data[5..]) as usize;
            let previous = word(&data[9..]) as usize;
            if previous!=self.previous { return Err(bad("incorrect previous VC-2 offset")); }
            if code==16 {
                // FFmpeg n9.1 uses an explicit header length here.
                if !matches!(next,0|13) || self.header.is_none() || self.pending.is_some() ||
                    self.header.is_some_and(|h| h.format.fields) && self.expected.is_some_and(|n| n%2!=0) {
                    return Err(bad("invalid or incomplete VC-2 sequence end"));
                }
                self.rest = &data[13..];
                self.header = None;
                self.previous = 0;
                self.expected = None;
                if self.rest.is_empty() { return Ok(None); }
                continue;
            }
            let unknown = next==0 && code&8!=0;
            let end = if unknown { data.len().min(MAX_UNIT+13) } else { next };
            if end>MAX_UNIT+13 { return Err(no("VC-2 data unit exceeds 256 MiB")); }
            let body = data.get(13..end).ok_or_else(|| bad("invalid next VC-2 offset"))?;
            let mut used = end;
            let mut picture = None;
            if code==0 {
                if self.header.is_some() && self.saved!=body { return Err(bad("changed VC-2 sequence header")); }
                self.header = Some(Header::parse(body)?);
                self.saved = body;
            } else {
                let h = self.header.ok_or_else(|| bad("missing VC-2 sequence header"))?;
                if !matches!(code,32|48) {
                    let mut r = Input::new(body);
                    picture = self.picture(&mut r,h,code)?;
                    used = 13+r.pos/8;
                    if !unknown && end!=used { return Err(bad("VC-2 picture length mismatch")); }
                }
            }
            self.rest = &data[used..];
            self.previous = used;
            if picture.is_some() { return Ok(picture); }
        }
    }
}
impl Iterator for Decoder<'_> {
    type Item = R<Picture>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done { return None; }
        match self.step() {
            Ok(Some(p))=>Some(Ok(p)),
            Ok(None)=>{ self.done = true; None },
            Err(e)=>{ self.done = true; Some(Err(e)) },
        }
    }
}
