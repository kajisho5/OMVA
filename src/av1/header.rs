//! Uncompressed frame headers (§5.9) and the eight reference slots.

use super::*;
use params::Params;
use sequence::Format;
use tiles::Layout;

#[derive(Default,Clone)]
pub(super) struct Header {
    pub format: Format,
    pub kind: u32,
    pub show: bool,
    pub showable: bool,
    pub existing: Option<usize>,
    pub refresh: u32,
    pub id: u32,
    pub hint: i32,
    pub refs: [usize;7],
    pub hints: [i32;7],
    pub primary: Option<usize>,
    pub up: u32,
    pub height: u32,
    pub width: u32,
    pub render: (u32,u32),
    pub denom: u32,
    pub screen: bool,
    pub resilient: bool,
    pub integer: bool,
    pub intrabc: bool,
    pub high_precision: bool,
    pub interpolation: u32,
    pub motion_switch: bool,
    pub use_mvs: bool,
    pub adapt: bool,
    pub save: bool,
    pub layout: Layout,
    pub params: Params,
}

impl Header {
    pub fn key(&self) -> bool { self.kind == 0 }
    pub fn intra(&self) -> bool { self.kind & 1 == 0 }

    fn size(&mut self, b: &mut Bits, s: &Sequence, resize: bool, found: Option<&Header>) -> R<()> {
        (self.up,self.height) = if let Some(r) = found {
            (r.up,r.height)
        } else if resize { s.dimensions(b)? } else { s.max };
        require(self.up <= s.max.0 && self.height <= s.max.1,"AV1 frame exceeds sequence dimensions")?;
        self.denom = if s.superres && b.flag()? { 9+b.read(3)? } else { 8 };
        self.width = (self.up*8 + self.denom/2)/self.denom;
        self.render = if let Some(r) = found { r.render }
            else if b.flag()? { (b.read(16)?+1,b.read(16)?+1) }
            else { (self.up,self.height) };
        Ok(())
    }

    pub fn skip_pair(&self, s: &Sequence) -> Option<[usize;2]> {
        let d = |i: usize, hint| s.distance(self.hints[i],hint);
        let earlier = |hint| (0..7).filter(|&i| d(i,hint) < 0).min_by_key(|&i| -d(i,hint));
        let first = earlier(self.hint)?;
        let second = (0..7).filter(|&i| d(i,self.hint) > 0).min_by_key(|&i| d(i,self.hint))
            .or_else(|| earlier(self.hints[first]))?;
        Some([first.min(second),first.max(second)])
    }
}

#[derive(Clone,Default)]
pub(super) struct References {
    slots: [Option<Arc<Header>>;8],
    previous: Option<u32>,
}

impl References {
    pub fn empty(&self) -> bool { self.previous.is_none() }

    pub fn get(&self, i: usize) -> R<&Header> {
        self.slots[i].as_deref().ok_or_else(|| invalid(&format!("missing AV1 reference slot {i}")))
    }

    pub fn update(&mut self, h: Arc<Header>) {
        if h.existing.is_none() || h.key() { self.previous = Some(h.id); }
        for (i,slot) in self.slots.iter_mut().enumerate() {
            if h.refresh >> i & 1 != 0 { *slot = Some(h.clone()); }
        }
    }

    // §7.8. Ties go to the last slot when looking for the latest
    // frame, and to the first slot when looking for the earliest.
    fn short(&self, s: &Sequence, hint: i32, last: usize, gold: usize) -> R<[usize;7]> {
        let mut indices = [8;7];
        let d = |i: usize| s.distance(self.slots[i].as_ref().map_or(0, |p| p.hint),hint);
        require(d(last) < 0 && d(gold) < 0,"AV1 LAST or GOLDEN hint is not earlier")?;
        indices[0] = last;
        indices[3] = gold;
        for i in [6,4,5] {
            let later = (0..8).filter(|j| !indices.contains(j) && d(*j) >= 0);
            let index = if i == 6 { later.max_by_key(|&j| d(j)) } else { later.min_by_key(|&j| d(j)) };
            if let Some(j) = index { indices[i] = j; }
        }
        let earliest = (0..8).min_by_key(|&j| d(j)).unwrap_or(last);
        for i in [1,2,4,5,6] {
            if indices[i] == 8 {
                indices[i] = (0..8).filter(|j| !indices.contains(j) && d(*j) < 0)
                    .max_by_key(|&j| d(j)).unwrap_or(earliest);
            }
        }
        Ok(indices)
    }

    fn inter(&self, b: &mut Bits, s: &Sequence, h: &mut Header, resize: bool, resilient: bool) -> R<()> {
        let short = s.hint_bits != 0 && b.flag()?;
        if short { h.refs = self.short(s,h.hint,b.read(3)? as usize,b.read(3)? as usize)?; }
        for i in 0..7 {
            if !short { h.refs[i] = b.read(3)? as usize; }
            let r = self.get(h.refs[i])?;
            require(r.format == s.format, "incompatible AV1 reference format")?;
            if s.id_bits > 0 {
                let delta = b.read(s.delta_bits)?+1;
                let id = (h.id+(1 << s.id_bits)-delta) & ((1 << s.id_bits)-1);
                require(id == r.id,"AV1 reference ID mismatch")?;
            }
            h.hints[i] = r.hint;
        }
        let mut found = None;
        if resize && !resilient {
            for i in h.refs {
                if b.flag()? {
                    found = Some(self.get(i)?);
                    break;
                }
            }
        }
        h.size(b,s,resize,found)?;
        for i in h.refs {
            let r = self.get(i)?;
            require(r.up <= 2*h.width && r.height <= 2*h.height &&
                h.width <= 16*r.up && h.height <= 16*r.height, "AV1 reference scaling out of range")?;
        }
        h.high_precision = !h.integer && b.flag()?;
        h.interpolation = if b.flag()? { 4 } else { b.read(2)? };
        h.motion_switch = b.flag()?;
        h.use_mvs = !resilient && s.ref_mvs && b.flag()?;
        Ok(())
    }

    pub fn read(&mut self, b: &mut Bits, s: &Sequence, layer: Layer) -> R<Arc<Header>> {
        if !s.reduced && b.flag()? {
            let i = b.read(3)? as usize;
            b.skip(s.presentation as usize)?;
            let mut h = self.get(i)?.clone();
            require(h.showable && h.format == s.format, "AV1 reference cannot be shown")?;
            require(h.id == b.read(s.id_bits)?, "AV1 display frame ID mismatch")?;
            h.existing = Some(i);
            h.refresh = if h.key() { 255 } else { 0 };
            h.show = true;
            h.showable = !h.key();
            return Ok(Arc::new(h));
        }
        let mut h = Header { format: s.format, ..Header::default() };
        if !s.reduced { h.kind = b.read(2)?; }
        h.show = s.reduced || b.flag()?;
        if h.show { b.skip(s.presentation as usize)?; }
        h.showable = if h.show { !h.key() } else { b.flag()? };
        let reset = h.key() && h.show;
        let switch = h.kind == 3;
        let resilient = switch || reset || b.flag()?;
        h.resilient = resilient;
        if reset { *self = Self::default(); }
        h.adapt = !b.flag()?;
        h.screen = match s.screen { Some(x) => x, None => b.flag()? };
        h.integer = h.screen && match s.integer { Some(x) => x, None => b.flag()? };
        if h.intra() { h.integer = true; }
        if s.id_bits != 0 {
            h.id = b.read(s.id_bits)?;
            let mask = (1 << s.id_bits)-1;
            let age = |id| h.id.wrapping_sub(id) & mask;
            if let Some(id) = self.previous {
                require(age(id) > 0 && age(id) < (1 << (s.id_bits-1)), "invalid AV1 frame ID progression")?;
            }
            for r in &mut self.slots {
                if r.as_ref().is_some_and(|p| age(p.id) > 1 << s.delta_bits) { *r = None; }
            }
        }
        let resize = switch || (!s.reduced && b.flag()?);
        h.hint = b.read(s.hint_bits)? as i32;
        let primary = if h.intra() || resilient { 7 } else { b.read(3)? as usize };
        if s.removal > 0 && b.flag()? {
            for &op in &s.timed {
                if layer.included(op) { b.skip(s.removal as usize)?; }
            }
        }
        h.refresh = if reset || switch { 255 } else { b.read(8)? };
        require(h.kind != 2 || h.refresh != 255,"AV1 intra-only frame refreshes all slots")?;
        if (!h.intra() || h.refresh != 255) && resilient && s.hint_bits > 0 {
            for slot in &mut self.slots {
                let hint = b.read(s.hint_bits)? as i32;
                if slot.as_ref().is_some_and(|r| r.hint != hint) { *slot = None; }
            }
        }
        if h.intra() {
            h.size(b,s,resize,None)?;
            h.intrabc = h.screen && h.width == h.up && b.flag()?;
        } else {
            self.inter(b,s,&mut h,resize,resilient)?;
        }
        h.save = !s.reduced && h.adapt && !b.flag()?;
        h.primary = h.refs.get(primary).copied();
        h.layout = Layout::read(b,s,&h)?;
        h.params = Params::read(b,s,&h,self)?;
        Ok(Arc::new(h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_extension_and_short_references() {
        let s = Sequence { hint_bits:4,..Sequence::default() };
        assert_eq!(s.distance(1,15),2);
        assert_eq!(s.distance(15,1),-2);
        assert_eq!(s.distance(8,0),-8);
        let mut r = References::default();
        for (i,hint) in [15,14,13,10,1,2,5,12].into_iter().enumerate() {
            r.update(Arc::new(Header { hint,refresh:1 << i,..Header::default() }));
        }
        assert_eq!(r.short(&s,0,0,3).unwrap(),[0,1,2,3,4,5,6]);
        assert!(r.short(&s,0,4,3).is_err());
    }
}
