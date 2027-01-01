//! Tile layout (§5.9) and tile groups (§5.11).

use super::*;

#[derive(Clone,Default)]
pub(super) struct Layout {
    pub x: Vec<u32>,
    pub y: Vec<u32>,
    pub update: usize,
    bits: u32,
    bytes: usize,
}

fn log2(n: u32) -> u32 { n.next_power_of_two().ilog2() }

fn uniform(b: &mut Bits, n: u32, mut bits: u32) -> R<(Vec<u32>,u32)> {
    let max = log2(n.min(64));
    require(bits <= max, "AV1 tile count exceeds grid")?;
    while bits < max && b.flag()? { bits += 1; }
    let step = n.div_ceil(1 << bits);
    Ok(((0..n).step_by(step as usize).chain([n]).collect(),bits))
}

fn variable(b: &mut Bits, n: u32, max: u32) -> R<(Vec<u32>,u32)> {
    let mut v = vec![0];
    let mut at = 0;
    while at < n {
        require(v.len() <= 64, "too many AV1 tile boundaries")?;
        at += ns(b,max.min(n-at))?+1;
        v.push(at);
    }
    let bits = log2(v.len() as u32-1);
    Ok((v,bits))
}

impl Layout {
    pub fn read(b: &mut Bits, s: &Sequence, h: &Header) -> R<Self> {
        let w = h.width.div_ceil(s.sb);
        let rows = h.height.div_ceil(s.sb);
        let max = 4096/s.sb;
        let area = 4096*2304/(s.sb*s.sb);
        let min_x = log2(w.div_ceil(max));
        let min = min_x.max(log2((w*rows).div_ceil(area)));
        let ((x,xb),(y,yb)) = if b.flag()? {
            let x = uniform(b,w,min_x)?;
            let y = uniform(b,rows,min.saturating_sub(x.1))?;
            (x,y)
        } else {
            let x = variable(b,w,max)?;
            let widest = x.0.windows(2).map(|p| p[1]-p[0]).max().unwrap_or(1);
            let limit = if min > 0 { (rows*w) >> (min+1) } else { rows*w };
            (x,variable(b,rows,(limit/widest).max(1))?)
        };
        let bits = xb+yb;
        let count = (x.len()-1)*(y.len()-1);
        let update = b.read(bits)? as usize;

        let bytes = if bits == 0 { 0 } else { b.read(2)? as usize+1 };
        let layout = Self { x,y,bits,update,bytes };
        require(layout.update < count,"invalid AV1 context update tile")?;
        Ok(layout)
    }

    fn count(&self) -> usize { (self.x.len()-1)*(self.y.len()-1) }
}

pub(super) struct Picture<'a> {
    pub h: Arc<Header>,
    pub layer: Layer,
    pub header: &'a [u8],
    pub tiles: Vec<&'a [u8]>,
}

impl<'a> Picture<'a> {
    // Check the advertised level before allocating any picture storage.
    // The header alone can be inspected even for a nonconforming level.
    pub fn validate(&self, s: &Sequence) -> R<()> {
        let (tiles,cols) = s.limits(self.h.up,self.h.height)?;
        let layout = &self.h.layout;
        require(layout.count() <= tiles && layout.x.len()-1 <= cols, "AV1 tile grid exceeds level")
    }

    pub fn complete(&self) -> bool {
        self.h.existing.is_some() || self.tiles.len() == self.h.layout.count()
    }

    pub fn group(&mut self, data: &'a [u8], combined: bool) -> R<()> {
        let layout = &self.h.layout;
        let count = layout.count();
        let mut b = Bits::new(data);
        let (start,end) = if count > 1 && b.flag()? {
            require(!combined,"explicit AV1 tile range in frame OBU")?;
            (b.read(layout.bits)? as usize,b.read(layout.bits)? as usize)
        } else { (0,count-1) };
        require(start == self.tiles.len() && start <= end && end < count,"invalid AV1 tile group range")?;
        align(&mut b)?;
        let mut rest = &data[b.position()/8..];
        for i in start..=end {
            let len = if i == end { rest.len() } else {
                let mut bytes = [0u8;4];
                require(rest.len() >= layout.bytes, "truncated AV1 tile size")?;
                bytes[..layout.bytes].copy_from_slice(&rest[..layout.bytes]);
                rest = &rest[layout.bytes..];
                (u32::from_le_bytes(bytes) as usize).checked_add(1).ok_or_else(|| invalid("AV1 tile size overflow"))?
            };
            require(len > 0 && len <= rest.len(), "empty or truncated AV1 tile")?;
            self.tiles.push(&rest[..len]);
            rest = &rest[len..];
        }
        Ok(())
    }
}
