//! Uncompressed header (§6.2) and persistent state (§§7.2, 8.2, 8.10).

use super::*;

#[derive(Default,Clone,Copy,PartialEq)]
pub(super) struct Format {
    pub profile: u32,
    pub depth: u32,
    pub space: u32,
    pub full: bool,
    pub sub: (u32,u32),
}

impl Format {
    fn read(b: &mut Bits, profile: u32) -> R<Self> {
        let depth = if profile < 2 { 8 } else if b.flag()? { 12 } else { 10 };
        let space = b.read(3)?;
        require(space != 6,"reserved VP9 color space")?;
        let full = space == 7 || b.flag()?;
        let sub = if profile & 1 == 0 {
            require(space != 7,"VP9 RGB in a subsampled profile")?;
            (1,1)
        } else {
            let sub = if space == 7 { (0,0) } else { (b.read(1)?,b.read(1)?) };
            require(sub != (1,1),"VP9 4:2:0 in an odd profile")?;
            require(!b.flag()?,"nonzero VP9 color reserved bit")?;
            sub
        };
        Ok(Self { profile,depth,space,full,sub })
    }
}

#[derive(Clone,Default)]
pub(super) struct Parameters {
    pub deltas: [i32;6],
    pub features: [[Option<i32>;4];8],
    pub absolute: bool,
}

#[derive(Default,Clone)]
pub(super) struct Header {
    pub format: Format,
    pub key: bool,
    pub intra: bool,
    pub resilient: bool,
    pub show: bool,
    pub existing: Option<usize>,
    pub refresh: u32,
    pub refs: [usize;3],
    pub bias: [bool;4],
    pub width: u32,
    pub height: u32,
    pub render: (u32,u32),
    pub previous_mvs: bool,
    pub high_precision: bool,
    pub interpolation: usize,
    pub save: bool,
    pub parallel: bool,
    pub context: usize,
    pub reset: u8,
    pub params: Parameters,
    pub level: i32,
    pub sharp: u32,
    pub deltas: bool,
    pub q: i32,
    pub offsets: [i32;3],
    pub lossless: bool,
    pub segments: bool,
    pub update_map: bool,
    pub temporal: bool,
    pub tree: [u8;7],
    pub prediction: [u8;3],
    pub cols: u32,
    pub rows: u32,
    pub length: usize,
}

fn dimensions(b: &mut Bits) -> R<(u32,u32)> { Ok((b.read(16)?+1,b.read(16)?+1)) }

fn signed(b: &mut Bits, bits: u32) -> R<i32> {
    let v = b.read(bits)? as i32;
    Ok(if b.flag()? { -v } else { v })
}

impl Header {
    fn parameters(&mut self, b: &mut Bits) -> R<()> {
        self.level = b.read(6)? as i32;
        self.sharp = b.read(3)?;
        self.deltas = b.flag()?;
        if self.deltas && b.flag()? {
            for v in &mut self.params.deltas {
                if b.flag()? { *v = signed(b,6)?; }
            }
        }
        self.q = b.read(8)? as i32;
        for v in &mut self.offsets {
            if b.flag()? { *v = signed(b,4)?; }
        }
        self.lossless = self.q == 0 && self.offsets == [0;3];
        self.segments = b.flag()?;
        if self.segments {
            self.update_map = b.flag()?;
            if self.update_map {
                let prob = |b: &mut Bits| -> R<u8> { Ok(if b.flag()? { b.read(8)? as u8 } else { 255 }) };
                for p in &mut self.tree { *p = prob(b)?; }
                self.temporal = b.flag()?;
                if self.temporal {
                    for p in &mut self.prediction { *p = prob(b)?; }
                }
            }
            if b.flag()? {
                self.params.absolute = b.flag()?;
                for row in &mut self.params.features {
                    for (slot,n) in row.iter_mut().zip([8,6,2,0]) {
                        *slot = if b.flag()? {
                            let mut v = b.read(n)? as i32;
                            if n >= 6 && b.flag()? {
                                require(!self.params.absolute,"negative VP9 absolute segment value")?;
                                v = -v;
                            }
                            Some(v)
                        } else { None };
                    }
                }
            }
        }
        Ok(())
    }

    fn layout(&mut self, b: &mut Bits) -> R<()> {
        let sb = self.width.div_ceil(64);
        while 64 << self.cols < sb { self.cols += 1; }
        while sb >> (self.cols+1) >= 4 && b.flag()? { self.cols += 1; }
        self.rows = if b.flag()? { 1+b.read(1)? } else { 0 };
        self.length = b.read(16)? as usize;
        require(self.cols <= 6 && self.length > 0,"invalid VP9 tile grid or empty compressed header")?;
        // A chunk carries no level field. Bound storage by the largest
        // picture and tile column limits of any level in Annex A.
        require(self.cols <= 4 && self.width as u64*self.height as u64 <= 35651584,
            "VP9 picture exceeds level 6.2")
    }

    pub fn partitions<'a>(&self, mut data: &'a [u8]) -> R<(&'a [u8],Vec<&'a [u8]>)> {
        if self.existing.is_some() {
            require(data.iter().all(|&v| v == 0),"nonzero VP9 show-existing padding")?;
            return Ok((&[],Vec::new()));
        }
        require(data.len() >= self.length,"truncated VP9 compressed header")?;
        let compressed;
        (compressed,data) = data.split_at(self.length);
        let count = 1 << (self.cols+self.rows);
        let mut tiles = Vec::with_capacity(count);
        for i in 0..count {
            let n = if i+1 == count { data.len() } else {
                require(data.len() >= 4,"truncated VP9 tile size")?;
                let n = u32::from_be_bytes([data[0],data[1],data[2],data[3]]);
                data = &data[4..];
                n as usize
            };
            require(n > 0 && n <= data.len(),"empty or truncated VP9 tile")?;
            tiles.push(&data[..n]);
            data = &data[n..];
        }
        Ok((compressed,tiles))
    }
}

#[derive(Default,Clone)]
pub(super) struct State {
    refs: [Option<Header>;8],
    last: Option<Header>,
    contexts: u8,
}

impl State {
    fn get(&self, i: usize) -> R<&Header> {
        self.refs[i].as_ref().ok_or_else(|| invalid(&format!("missing VP9 reference slot {i}")))
    }

    pub fn update(&mut self, h: Header) {
        if h.existing.is_some() { return; }
        self.contexts |= h.reset;
        if h.save { self.contexts |= 1 << h.context; }
        for (i,slot) in self.refs.iter_mut().enumerate() {
            if h.refresh >> i & 1 != 0 { *slot = Some(h.clone()); }
        }
        self.last = Some(h);
    }

    fn inter(&self, h: &mut Header, b: &mut Bits, profile: u32) -> R<()> {
        h.format = self.last.as_ref().ok_or_else(|| invalid("VP9 inter frame before intra"))?.format;
        require(profile == h.format.profile,"VP9 inter profile changed")?;
        h.refresh = b.read(8)?;
        for i in 0..3 {
            h.refs[i] = b.read(3)? as usize;
            h.bias[i+1] = b.flag()?;
            require(self.get(h.refs[i])?.format == h.format,"incompatible VP9 reference format")?;
        }
        for i in h.refs {
            if b.flag()? {
                let r = self.get(i)?;
                (h.width,h.height) = (r.width,r.height);
                break;
            }
        }
        if h.width == 0 { (h.width,h.height) = dimensions(b)?; }
        let mut valid = false;
        for i in h.refs {
            let r = self.get(i)?;
            valid |= 2*h.width >= r.width && 2*h.height >= r.height &&
                h.width <= 16*r.width && h.height <= 16*r.height;
        }
        require(valid,"VP9 reference scale out of range")?;
        h.previous_mvs = !h.resilient && self.last.as_ref().is_some_and(|r|
            r.show && (r.width,r.height) == (h.width,h.height));
        Ok(())
    }

    pub fn read(&self, b: &mut Bits) -> R<Header> {
        require(b.read(2)? == 2,"invalid VP9 frame marker")?;
        let profile = b.read(1)?+2*b.read(1)?;
        require(profile != 3 || !b.flag()?,"nonzero VP9 profile reserved bit")?;
        if b.flag()? {
            let i = b.read(3)? as usize;
            let mut h = self.get(i)?.clone();
            h.existing = Some(i);
            h.show = true;
            h.refresh = 0;
            h.length = 0;
            require(b.read((8-b.position()%8) as u32%8)? == 0,"nonzero VP9 display alignment")?;
            return Ok(h);
        }
        let mut h = Header { key:!b.flag()?,show:b.flag()?,resilient:b.flag()?,..Header::default() };
        h.intra = h.key || (!h.show && b.flag()?);
        let reset = if !h.key && !h.resilient { b.read(2)? } else { 0 };
        if h.intra {
            require(b.read(24)? == 0x498342,"invalid VP9 frame sync code")?;
            h.format = if h.key || profile > 0 { Format::read(b,profile)? }
                else { Format { depth:8,space:1,sub:(1,1),..Format::default() } };
            h.refresh = if h.key { 255 } else { b.read(8)? };
            (h.width,h.height) = dimensions(b)?;
        } else { self.inter(&mut h,b,profile)?; }
        h.render = if b.flag()? { dimensions(b)? } else { (h.width,h.height) };
        if !h.intra {
            h.high_precision = b.flag()?;
            h.interpolation = if b.flag()? { 4 } else { [1,0,2,3][b.read(2)? as usize] };
        }
        h.save = !h.resilient && b.flag()?;
        h.parallel = h.resilient || b.flag()?;
        h.context = b.read(2)? as usize;
        if h.intra || h.resilient {
            h.params.deltas = [1,0,-1,-1,0,0];
            h.reset = if h.key || h.resilient || reset == 3 { 15 }
                else if reset == 2 { 1 << h.context } else { 0 };
            h.context = 0;
        } else if let Some(prev) = &self.last { h.params = prev.params.clone(); }
        require((self.contexts | h.reset) >> h.context & 1 != 0,"uninitialized VP9 probability context")?;
        h.parameters(b)?;
        h.layout(b)?;
        require(b.read((8-b.position()%8) as u32%8)? == 0,"nonzero VP9 header alignment")?;
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_constraints() {
        for (profile,code,depth,sub) in [(0,0,8,(1,1)),(1,8,8,(1,0)),(2,128,12,(1,1)),(3,112,10,(0,0))] {
            let f = Format::read(&mut Bits::new(&[code]),profile).unwrap();
            assert_eq!((f.depth,f.sub),(depth,sub));
        }
        for (profile,code) in [(0,224),(1,12),(1,2),(2,96),(3,120)] {
            assert!(Format::read(&mut Bits::new(&[code]),profile).is_err());
        }
    }

    #[test]
    fn signed_offsets_and_absolute_segments() {
        assert_eq!(signed(&mut Bits::new(&[0x78]),4).unwrap(),-7);
        assert_eq!(signed(&mut Bits::new(&[0xf0]),4).unwrap(),15);
        let mut b = crate::bits::BitWriter::default();
        b.put(0,21);
        b.put(0b10111,5); // segmentation, no map, new data, absolute, Q
        b.put(3,8);
        b.flag(true);
        b.put(0,31);
        let e = Header::default().parameters(&mut Bits::new(&b.finish())).unwrap_err();
        assert!(e.message.contains("absolute"));
    }

    #[test]
    fn vectors_of_the_previous_picture_need_its_size_and_that_it_was_shown() {
        // The size is that of the first reference.
        let bits = [0,0,0b1000];
        let of = |width, show| Header { width,height:64,show,..Header::default() };
        let previous = |last, resilient| {
            let state = State { refs:std::array::from_fn(|_| Some(of(64,true))),last:Some(last),contexts:0 };
            let mut h = Header { resilient,..Header::default() };
            state.inter(&mut h,&mut Bits::new(&bits),0).unwrap();
            assert_eq!((h.width,h.height),(64,64));
            h.previous_mvs
        };
        assert!(previous(of(64,true),false));
        assert!(!previous(of(64,false),false));
        assert!(!previous(of(72,true),false));
        assert!(!previous(of(64,true),true));
    }
}
