use super::*;
use crate::bits::BitReader;

pub(super) struct Bits<'a>(pub BitReader<'a>);

impl<'a> Bits<'a> {
    pub fn new(bytes: &'a [u8]) -> R<Self> {
        require(bytes.len() <= usize::MAX / 8, "NAL unit too long to address in bits")?;
        Ok(Self(BitReader::new(bytes)))
    }

    pub fn u(&mut self, n: u32) -> R<u32> {
        self.0.read(n)
    }

    pub fn flag(&mut self) -> R<bool> {
        self.0.flag()
    }

    pub fn skip(&mut self, n: usize) -> R<()> {
        self.0.skip(n)
    }

    pub fn ue(&mut self, max: u32) -> R<u32> {
        let n = self.0.peek(32).leading_zeros();
        require(n < 32, "overlong Exp-Golomb code")?;
        self.skip(n as usize)?;
        let v = self.u(n + 1)? - 1;
        require(v <= max, &format!("Exp-Golomb value {v} exceeds {max}"))?;
        Ok(v)
    }

    pub fn se(&mut self, lo: i32, hi: i32) -> R<i32> {
        let v = self.ue(i32::MAX as u32)? as i32;
        let value = if v & 1 == 0 { -(v >> 1) } else { (v >> 1) + 1 };
        require((lo..=hi).contains(&value), "signed Exp-Golomb value outside range")?;
        Ok(value)
    }

    pub fn index(&mut self, count: usize) -> R<usize> {
        require(count != 0, "index into an empty table")?;
        let i = self.u(usize::BITS - (count - 1).leading_zeros())? as usize;
        require(i < count, "index outside table")?;
        Ok(i)
    }

    pub fn align(&mut self) -> R<()> {
        require(self.flag()?, "missing alignment one bit")?;
        let n = (8 - self.0.position() % 8) % 8;
        require(self.u(n as u32)? == 0, "nonzero alignment padding")
    }

    pub fn extension(&mut self) -> R<()> {
        // Reserved extension data end at the last one bit in the RBSP.
        let n = self.0.remaining();
        let mut last = self.0.clone();
        last.skip(n.saturating_sub(8))?;
        let tail = last.peek(8).trailing_zeros() as usize;
        require(tail < n.min(8), "missing RBSP stop bit after extension")?;
        self.skip(n - tail - 1)
    }

    pub fn end(&mut self) -> R<()> {
        self.align()?;
        require(self.0.remaining() == 0, "data after RBSP trailing bits")
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Nal {
    pub kind: u8,
    pub tid: u8,
    pub layer: u8,
}

impl Nal {
    pub fn parse(data: &[u8]) -> R<Self> {
        let &[a, b] = data.first_chunk().ok_or_else(|| invalid("short NAL unit header"))?;
        let layer = (a & 1) << 5 | b >> 3;
        let kind = (a >> 1) & 63;
        require(a < 128 && layer < 63 && b & 7 != 0, "invalid HEVC NAL unit header")?;
        let tid = (b & 7) - 1;
        if layer == 0 {
            require(tid == 0 || !matches!(kind, 16..=23 | 32 | 33 | 36 | 37), "nonzero TemporalId")?;
        }
        Ok(Self { kind, tid, layer })
    }

    pub fn irap(self) -> bool {
        (16..=23).contains(&self.kind)
    }
}

/// Remove emulation prevention bytes before interpreting the syntax (§7.3.1).
pub(super) fn rbsp(bytes: &[u8]) -> R<Vec<u8>> {
    let mut data = Vec::new();
    let mut zeros = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if zeros == 2 {
            require(b >= 3, "unescaped start code in NAL unit")?;
            if b == 3 {
                require(bytes.get(i + 1).is_none_or(|&n| n <= 3), "invalid emulation prevention byte")?;
                zeros = 0;
                continue;
            }
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        data.push(b);
    }
    Ok(data)
}

// Entry point sizes count emulation prevention bytes, while the CABAC
// reader operates on RBSP bytes (§7.4.7.1). The aligned header ends in a nonzero byte.
pub(super) fn entry_points(bytes: &[u8], header: usize, starts: &mut [usize]) -> R<()> {
    if starts.is_empty() { return Ok(()); }
    let mut rbsp = 0;
    let mut zeros = 0;
    let mut boundary = None;
    let mut next = starts.iter_mut().peekable();
    for (raw, &b) in bytes.iter().enumerate() {
        if rbsp == header && boundary.is_none() { boundary = Some(raw); }
        if let Some(base) = boundary {
            if next.peek().is_some_and(|pos| raw - base == **pos) {
                if let Some(pos) = next.next() { *pos = rbsp - header; }
                if next.peek().is_none() { return Ok(()); }
            }
        }
        if zeros == 2 && b == 3 {
            zeros = 0;
        } else {
            zeros = if b == 0 { zeros + 1 } else { 0 };
            rbsp += 1;
        }
    }
    Err(invalid("entry point beyond slice"))
}

/// Split an Annex B stream at the boundaries in §7.4.2.4.4.
pub fn access_units(stream: &[u8], mut visit: impl FnMut(&[&[u8]]) -> R<()>) -> R<()> {
    let mut au = Vec::new();
    let mut picture = false;
    let mut rest = stream;
    let mut started = false;
    loop {
        let start = rest.windows(3).position(|w| w == [0, 0, 1]);
        let chunk = &rest[..start.unwrap_or(rest.len())];
        if started {
            let n = chunk.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            let unit = &chunk[..n];
            let nal = Nal::parse(unit)?;
            if nal.layer == 0 {
                let vcl = nal.kind < 32;
                let first = vcl && unit.get(2).is_some_and(|&b| b >= 128);
                if picture && (first || matches!(nal.kind, 32..=35 | 39 | 41..=44 | 48..=55)) {
                    visit(&au)?;
                    au.clear();
                    picture = false;
                }
                picture |= vcl;
                au.push(unit);
            }
        } else {
            require(start.is_some() && chunk.iter().all(|&b| b == 0), "missing Annex B start code")?;
        }
        let Some(at) = start else { break };
        rest = &rest[at + 3..];
        started = true;
    }
    require(!au.is_empty(), "no base layer NAL units")?;
    visit(&au)
}

// Annex D.2.20. Hashes apply to the coded picture, before conformance cropping.
pub(super) fn hash(data: &[u8], components: usize) -> R<Option<Vec<u8>>> {
    fn number(data: &mut &[u8]) -> R<usize> {
        let mut n = 0usize;
        loop {
            let (&byte, rest) = data.split_first().ok_or_else(|| invalid("short SEI header"))?;
            *data = rest;
            n = n.checked_add(byte as usize).ok_or_else(|| invalid("SEI length overflow"))?;
            if byte != 255 {
                return Ok(n);
            }
        }
    }
    let mut rest = data;
    let mut result = None;
    while rest != [128] {
        let kind = number(&mut rest)?;
        let len = number(&mut rest)?;
        let (payload, tail) = rest.split_at_checked(len).ok_or_else(|| invalid("short SEI message"))?;
        if kind == 132 {
            let width = match payload.first() {
                Some(0) => 16,
                Some(1) => 2,
                Some(2) => 4,
                _ => return Err(invalid("invalid decoded picture hash method")),
            };
            require(len == 1 + width * components && result.is_none(), "invalid decoded picture hash")?;
            result = Some(payload.to_vec());
        }
        rest = tail;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_unit_boundaries() {
        let mut bytes = Vec::new();
        for (kind, first) in [(32, 0), (19, 128), (19, 64), (40, 128), (39, 128), (1, 128), (1, 128)] {
            bytes.extend([0, 0, 0, 1, kind << 1, 1, first, 128]);
        }
        let mut counts = Vec::new();
        access_units(&bytes, |au| { counts.push(au.len()); Ok(()) }).unwrap();
        assert_eq!(counts, [4, 2, 1]);
        assert_eq!(rbsp(&[0, 0, 3, 1, 0, 0, 3, 3]).unwrap(), [0, 0, 1, 0, 0, 3]);
        assert!(rbsp(&[0, 0, 3, 4]).is_err());
        assert!(Nal::parse(&[0, 0]).is_err());
    }

    #[test]
    fn entry_offsets_count_emulation_prevention_bytes() {
        let bytes = [0,0,3,1,128, 1,0,0,3,2, 5,6, 7,8];
        let mut starts = [5,7];
        entry_points(&bytes, 4, &mut starts).unwrap();
        assert_eq!(starts,[4,6]);
        assert!(entry_points(&bytes,4,&mut [9]).is_err());
    }

    #[test]
    fn suffix_hash_after_another_message() {
        let data = [5, 1, 99, 132, 7, 1, 0, 1, 2, 3, 4, 5, 128];
        assert_eq!(hash(&data, 3).unwrap().unwrap(), [1, 0, 1, 2, 3, 4, 5]);
        for i in 0..data.len() { assert!(hash(&data[..i], 3).is_err()); }
        assert!(hash(&data, 1).is_err());
    }
}
