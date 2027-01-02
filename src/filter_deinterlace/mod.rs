use crate::{corrupt, unsupported, PErr, R};

fn bad(reason: &str) -> PErr { corrupt("invalid_bitstream", reason) }
fn limit(reason: &str) -> PErr { unsupported("unsupported_format", reason) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Rgb, Yuv444, Yuv422, Yuv420 }

impl Layout {
    fn sampling(self, channel: usize) -> (usize,usize) {
        match (self,channel) {
            (_,0) => (1,1),
            (Self::Yuv422,_) => (2,1),
            (Self::Yuv420,_) => (2,2),
            _ => (1,1),
        }
    }
}

/// Planar R/G/B or Y/Cb/Cr. Partial chroma cells include the last column or row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: usize,
    pub height: usize,
    pub depth: u8,
    pub layout: Layout,
}

impl Format {
    fn check(self) -> R<()> {
        if !(8..=16).contains(&self.depth) { return Err(limit("expected 8 through 16 bits per sample")); }
        if self.width == 0 || self.height == 0 { return Err(bad("empty image dimensions")); }
        if self.width > (1<<25)/self.height { return Err(limit("image exceeds 32 Mi pixels")); }
        Ok(())
    }

    fn shape(self,c:usize) -> (usize,usize) {
        let (sx,sy) = self.layout.sampling(c);
        (self.width.div_ceil(sx),self.height.div_ceil(sy))
    }

    fn peak(self) -> u16 { ((1u32<<self.depth)-1) as u16 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub format: Format,
    pub planes: [Vec<u16>;3],
}

impl Frame {
    pub fn validate(&self) -> R<()> {
        let f = self.format;
        f.check()?;
        for (c,p) in self.planes.iter().enumerate() {
            let (w,h) = f.shape(c);
            if p.len()!=w*h { return Err(bad("plane length disagrees with sampling and dimensions")); }
            if p.iter().any(|&x| x>f.peak()) { return Err(bad("plane sample exceeds declared depth")); }
        }
        Ok(())
    }

    /// One byte per sample at 8 bits, otherwise one little-endian word.
    pub fn read(format: Format, bytes: &[u8]) -> R<Self> {
        format.check()?;
        let size = usize::from(format.depth.div_ceil(8));
        let counts: [usize;3] = std::array::from_fn(|i| {
            let (w,h) = format.shape(i);
            w*h
        });
        if counts.iter().sum::<usize>()*size != bytes.len() { return Err(bad("raw frame length mismatch")); }
        let mut data = bytes.chunks_exact(size).map(|p| if size==1 { u16::from(p[0]) }
            else { u16::from_le_bytes([p[0],p[1]]) });
        let frame = Self { format, planes:counts.map(|n| data.by_ref().take(n).collect()) };
        frame.validate()?;
        Ok(frame)
    }

    pub fn bytes(&self) -> R<Vec<u8>> {
        self.validate()?;
        let mut out = Vec::new();
        for &v in self.planes.iter().flatten() {
            if self.format.depth==8 { out.push(v as u8); }
            else { out.extend_from_slice(&v.to_le_bytes()); }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod storage {
    use super::*;

    #[test]
    fn odd_planes_and_depths() {
        for depth in 8..=16 {
            for (layout,n) in [(Layout::Rgb,45),(Layout::Yuv444,45),(Layout::Yuv422,33),(Layout::Yuv420,27)] {
                let f = Format { width:5,height:3,layout,depth };
                let bytes = vec![1;n*if depth==8 { 1 } else { 2 }];
                assert_eq!(Frame::read(f,&bytes).unwrap().bytes().unwrap(),bytes);
                assert!(Frame::read(f,&bytes[1..]).is_err());
                assert!(Frame::read(Format { width:usize::MAX,..f },&bytes).is_err());
                if depth>8 && depth<16 { assert!(Frame::read(f,&vec![255;bytes.len()]).is_err()); }
            }
        }
    }
}

/// Parity applies independently to the rows of each stored plane.
/// For 4:2:0 the chroma rows must already be in field order.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Parity { Top, Bottom }

impl Parity {
    fn other(self) -> Self { if self==Self::Top { Self::Bottom } else { Self::Top } }
    fn offset(self) -> usize { usize::from(self==Self::Bottom) }
}

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Field {
    pub format: Format,
    pub parity: Parity,
    pub planes: [Vec<u16>;3],
}

fn extract(frame:&Frame,parity:Parity) -> Field {
    let format = frame.format;
    let planes = std::array::from_fn(|c| {
        let (w,_) = format.shape(c);
        frame.planes[c].chunks_exact(w).skip(parity.offset()).step_by(2).flatten().copied().collect()
    });
    Field { format,parity,planes }
}

pub fn separate(frame:&Frame,first:Parity) -> R<[Field;2]> {
    frame.validate()?;
    Ok([extract(frame,first),extract(frame,first.other())])
}

pub fn weave(a:&Field,b:&Field) -> R<Frame> {
    let f = a.format;
    f.check()?;
    if b.format!=f || a.parity==b.parity { return Err(bad("fields must have opposite parity and matching formats")); }
    for field in [a,b] {
        for (c,p) in field.planes.iter().enumerate() {
            let (w,h) = f.shape(c);
            if p.len()!=w*((h+1-field.parity.offset())/2) || p.iter().any(|&v| v>f.peak()) {
                return Err(bad("invalid field plane length or sample"));
            }
        }
    }
    let planes = std::array::from_fn(|c| {
        let (w,h) = f.shape(c);
        let mut out = Vec::with_capacity(w*h);
        for y in 0..h {
            let field = if y%2==a.parity.offset() { a } else { b };
            let i = (y/2)*w;
            out.extend_from_slice(&field.planes[c][i..i+w]);
        }
        out
    });
    Ok(Frame { format:f,planes })
}

fn pair(a:&Frame,b:&Frame,threshold:u16) -> R<()> {
    a.validate()?;
    if a.format!=b.format || threshold>a.format.peak() { return Err(bad("incompatible frames or threshold")); }
    b.validate()
}

/// Return two progressive frames in display order, one at each field time.
/// Compare matching parities over time. Weave static pixels and interpolate
/// vertically where the local three-row neighbourhood has changed.
pub fn double_rate(previous:&Frame,current:&Frame,next:&Frame,first:Parity,threshold:u16) -> R<[Frame;2]> {
    pair(current,previous,threshold)?;
    pair(current,next,threshold)?;
    let f = current.format;
    if f.height<2 { return Err(limit("a single line has no second field")); }
    let progressive = |parity:Parity| {
        let mut out = current.clone();
        for (c,p) in current.planes.iter().enumerate() {
            let (w,h) = f.shape(c);
            if h==1 { continue; }
            for y in (1-parity.offset()..h).step_by(2) {
                let up = if y==0 { 1 } else { y-1 };
                let down = if y+1==h { y-1 } else { y+1 };
                for x in 0..w {
                    let changed = [y,up,down].iter().any(|&v| {
                        let i = v*w+x;
                        p[i].abs_diff(previous.planes[c][i])>threshold || p[i].abs_diff(next.planes[c][i])>threshold
                    });
                    if changed {
                        let sum = u32::from(p[up*w+x])+u32::from(p[down*w+x]);
                        out.planes[c][y*w+x] = sum.div_ceil(2) as u16;
                    }
                }
            }
        }
        out
    };
    Ok([progressive(first),progressive(first.other())])
}

fn check_group<const N:usize>(frames:[&Frame;N]) -> R<()> {
    let f = frames[0].format;
    if f.height<2 { return Err(limit("2:3 cadence requires two nonempty fields")); }
    for frame in frames {
        if frame.format!=f { return Err(bad("incompatible cadence frames")); }
        frame.validate()?;
    }
    Ok(())
}

// Compare borrowed rows so verifying a repeat needs no temporary fields.
fn repeated(a:&Frame,b:&Frame,parity:Parity) -> bool {
    a.planes.iter().zip(&b.planes).enumerate().all(|(c,(p,q))| {
        let (w,_) = a.format.shape(c);
        p.chunks_exact(w).zip(q.chunks_exact(w)).skip(parity.offset()).step_by(2)
            .all(|(x,y)| x==y)
    })
}

/// Four progressive frames to ten fields, paired into five pictures.
pub fn pulldown(frames:[&Frame;4],first:Parity) -> R<[Frame;5]> {
    check_group(frames)?;
    let [a,b,c,d] = frames;
    let mixed = weave(&extract(b,first),&extract(c,first.other()))?;
    let last = weave(&extract(c,first),&extract(d,first.other()))?;
    Ok([a.clone(),b.clone(),mixed,last,d.clone()])
}

/// Undo an aligned 2:3 group. Both repeated fields must match exactly.
pub fn inverse(frames:[&Frame;5],first:Parity) -> R<[Frame;4]> {
    check_group(frames)?;
    let [a,b,bc,cd,d] = frames;
    if !repeated(b,bc,first) || !repeated(cd,d,first.other()) {
        return Err(bad("repeated fields do not match the 2:3 cadence"));
    }
    let c = weave(&extract(cd,first),&extract(bc,first.other()))?;
    Ok([a.clone(),b.clone(),c,d.clone()])
}

pub fn duplicate(a:&Frame,b:&Frame,tolerance:u16) -> R<bool> {
    pair(a,b,tolerance)?;
    Ok(a.planes.iter().flatten().zip(b.planes.iter().flatten()).all(|(&x,&y)| x.abs_diff(y)<=tolerance))
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Scan { Interlaced, Progressive, Inconclusive }

/// Count moving line extrema. Static areas cannot establish the scan mode.
pub fn detect(previous:&Frame,current:&Frame,threshold:u16) -> R<Scan> {
    pair(previous,current,threshold)?;
    let f = current.format;
    let mut moving = 0usize;
    let mut comb = 0usize;
    for c in 0..if f.layout==Layout::Rgb { 3 } else { 1 } {
        let p = &current.planes[c];
        for i in f.width..p.len()-f.width {
            if p[i].abs_diff(previous.planes[c][i])<=threshold { continue; }
            moving += 1;
            let (a,b) = (p[i-f.width],p[i+f.width]);
            if p[i].abs_diff(a)>threshold && p[i].abs_diff(b)>threshold && (p[i]>a)==(p[i]>b) { comb+=1; }
        }
    }
    Ok(if moving==0 { Scan::Inconclusive } else if comb*4>=moving { Scan::Interlaced }
        else if comb*20<=moving { Scan::Progressive } else { Scan::Inconclusive })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lines(rows:[u8;5]) -> Frame {
        Frame::read(Format {width:1,height:5,depth:8,layout:Layout::Rgb},&rows.repeat(3)).unwrap()
    }

    #[test]
    fn moving_and_static() {
        let a = lines([0;5]);
        let b = lines([10,100,20,200,30]);
        let [x,y] = double_rate(&a,&b,&b,Parity::Top,2).unwrap();
        assert_eq!(x,lines([10,15,20,25,30]));
        assert_eq!(y,lines([100,100,150,200,200]));
        assert_eq!(double_rate(&b,&b,&b,Parity::Bottom,2).unwrap(),[b.clone(),b.clone()]);
        assert_eq!(detect(&a,&b,2).unwrap(),Scan::Interlaced);
        assert_eq!(detect(&b,&b,2).unwrap(),Scan::Inconclusive);
        assert_eq!(detect(&a,&lines([10;5]),2).unwrap(),Scan::Progressive);
        assert!(duplicate(&a,&lines([2;5]),2).unwrap());
        assert!(!duplicate(&a,&lines([3;5]),2).unwrap());
    }

    #[test]
    fn cadence_needs_two_fields() {
        let f = Frame::read(Format { width:1,height:1,depth:8,layout:Layout::Rgb },&[1,2,3]).unwrap();
        for parity in [Parity::Top,Parity::Bottom] {
            assert!(pulldown([&f;4],parity).is_err());
            assert!(inverse([&f;5],parity).is_err());
        }
    }

    #[test]
    fn cadence() {
        let src = [10,20,30,40].map(|v| lines([v;5]));
        for parity in [Parity::Top,Parity::Bottom] {
            let mut out = pulldown(src.each_ref(),parity).unwrap();
            let order:Vec<_> = out.iter().flat_map(|f| separate(f,parity).unwrap().map(|field| field.planes[0][0])).collect();
            assert_eq!(order,[10,10,20,20,20,30,30,40,40,40]);
            assert_eq!(inverse(out.each_ref(),parity).unwrap(),src);
            out[3].planes[2][parity.other().offset()] += 1;
            assert!(inverse(out.each_ref(),parity).is_err());
            out[3].planes[2][parity.other().offset()] -= 1;
            out[2].planes[0][parity.offset()] += 1;
            assert!(inverse(out.each_ref(),parity).is_err());
        }
    }

    #[test]
    fn short_field() {
        let f = lines([0,1,2,3,4]);
        let [a,mut b] = separate(&f,Parity::Bottom).unwrap();
        assert_eq!(a.planes[0],[1,3]);
        assert_eq!(weave(&a,&b).unwrap(),f);
        b.planes[2].pop();
        assert!(weave(&a,&b).is_err());
        assert!(weave(&a,&a).is_err());
    }
}
