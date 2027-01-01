//! Picture order counts (§8.3.1), reference marking (§8.3.2) and bumping (C.5.2).

use super::*;
use headers::Limits;

fn picture_order(previous: i32, lsb: u32, modulus: i32) -> R<i32> {
    let low = previous & (modulus - 1);
    let mut delta = lsb as i32 - low;
    if delta <= -modulus / 2 {
        delta += modulus;
    } else if delta > modulus / 2 {
        delta -= modulus;
    }
    previous.checked_add(delta).ok_or_else(|| invalid("picture order count overflow"))
}

#[derive(Clone)]
struct Entry {
    poc: i32,
    index: u32,
    reference: bool,
    latency: Option<u64>,
}

#[derive(Default, Clone)]
pub(super) struct Buffer {
    entries: Vec<Entry>,
    previous: Option<i32>,
    last_output: Option<i32>,
    no_rasl: bool,
}

impl Buffer {
    pub fn reference(&self, index: u32) -> Option<i32> {
        self.entries.iter().find(|e| e.index == index && e.reference).map(|e| e.poc)
    }

    /// The pictures that later ones can refer to.
    pub fn references(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.iter().filter(|e| e.reference).map(|e| e.index)
    }

    pub fn pending(&self, index: u32) -> bool {
        self.entries.iter().any(|e| e.index == index && e.latency.is_some())
    }

    fn bump(&mut self, out: &mut Vec<u32>) -> R<()> {
        let first = self.entries.iter_mut().filter(|e| e.latency.is_some()).min_by_key(|e| e.poc)
            .ok_or_else(|| invalid("DPB full of references"))?;
        require(self.last_output < Some(first.poc), "non-increasing HEVC output order")?;
        self.last_output = Some(first.poc);
        out.push(first.index);
        first.latency = None;
        self.entries.retain(|e| e.reference || e.latency.is_some());
        Ok(())
    }

    fn enforce(&mut self, l: Limits, before: bool, out: &mut Vec<u32>) -> R<()> {
        loop {
            let waiting = self.entries.iter().filter_map(|e| e.latency);
            let late = l.latency.is_some_and(|max| waiting.clone().any(|age| age >= max));
            if !late && waiting.count() <= l.reorder && (!before || self.entries.len() < l.capacity) {
                return Ok(());
            }
            self.bump(out)?;
        }
    }

    fn mark(&mut self, slice: &Slice, poc: i32, modulus: i32) -> R<()> {
        let mut keep = Vec::new();
        for &(delta, used) in &slice.short {
            let target = poc.checked_add(delta).ok_or_else(|| invalid("short-term POC overflow"))?;
            let found = self.entries.iter().any(|e| e.reference && e.poc == target);
            require(!used || found, &format!("POC {poc} needs missing short-term POC {target}"))?;
            if found { keep.push(target); }
        }
        for r in &slice.long {
            let msb = r.cycle.map(|v| (poc & -modulus) as i64 - v * modulus as i64);
            let mut candidates = self.entries.iter().filter(|e| e.reference &&
                e.poc & (modulus - 1) == r.lsb as i32 && msb.is_none_or(|m| e.poc as i64 == m + r.lsb as i64));
            if let Some(e) = candidates.next() {
                require(candidates.next().is_none() && !keep.contains(&e.poc), "ambiguous long-term reference")?;
                keep.push(e.poc);
            } else if r.used {
                return Err(invalid(&format!("POC {poc} needs missing long-term reference with LSB {}", r.lsb)));
            }
        }
        for e in &mut self.entries {
            e.reference = keep.contains(&e.poc);
        }
        self.entries.retain(|e| e.reference || e.latency.is_some());
        Ok(())
    }

    pub fn add(&mut self, index: u32, nal: Nal, s: &Sps, slice: &Slice, out: &mut Vec<u32>) -> R<()> {
        let modulus = 1 << s.poc_bits;
        let reset = nal.irap() && (nal.kind <= 20 || self.previous.is_none());
        if nal.irap() { self.no_rasl = reset; }
        // §8.3.3.1 permits ignoring RASL pictures at a random access point.
        if self.no_rasl && matches!(nal.kind, 8 | 9) { return Ok(()); }
        let poc = if reset {
            if nal.kind == 21 || slice.discard {
                *self = Self::default();
            } else {
                self.flush(out)?;
            }
            self.no_rasl = true;
            slice.lsb as i32
        } else {
            let previous = self.previous.ok_or_else(|| unsupported("non_idr_start_not_supported", "HEVC start needs an IRAP"))?;
            picture_order(previous, slice.lsb, modulus)?
        };
        if nal.tid == 0 && (nal.irap() || matches!(nal.kind, 1 | 3 | 5)) {
            self.previous = Some(poc);
        }
        self.mark(slice, poc, modulus)?;
        require(!self.entries.iter().any(|e| e.poc == poc), "duplicate POC in DPB")?;
        self.enforce(s.limits, true, out)?;
        if slice.output {
            for entry in &mut self.entries {
                if entry.poc > poc {
                    if let Some(age) = &mut entry.latency { *age += 1; }
                }
            }
        }
        self.entries.push(Entry { poc, index, reference: true,
            latency: slice.output.then_some(0) });
        self.enforce(s.limits, false, out)
    }

    // The next IRAP decides whether to output the remaining pictures.
    pub fn end_sequence(&mut self) {
        self.previous = None;
    }

    pub fn flush(&mut self, out: &mut Vec<u32>) -> R<()> {
        while self.entries.iter().any(|e| e.latency.is_some()) {
            self.bump(out)?;
        }
        *self = Self::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_and_half_range() {
        assert_eq!(picture_order(15, 1, 16).unwrap(), 17);
        assert_eq!(picture_order(1, 15, 16).unwrap(), -1);
        assert_eq!(picture_order(8, 0, 16).unwrap(), 16);
        assert_eq!(picture_order(0, 8, 16).unwrap(), 8);
        assert!(picture_order(i32::MAX, 0, 16).is_err());
    }

    #[test]
    fn long_term_cycle_disambiguates_references() {
        let mut buffer = Buffer::default();
        for (index, poc) in [(0, 1), (1, 17)] {
            buffer.entries.push(Entry { poc, index, reference: true, latency: None });
        }
        let mut slice = Slice { long: vec![headers::Long { lsb: 1, used: true, cycle: None }], ..Slice::default() };
        assert!(buffer.mark(&slice, 34, 16).is_err());
        slice.long[0].cycle = Some(2);
        buffer.mark(&slice, 34, 16).unwrap();
        assert_eq!(buffer.reference(0), Some(1));
        assert_eq!(buffer.reference(1), None);
    }

    #[test]
    fn bump_in_display_order_keep_references() {
        let mut buffer = Buffer::default();
        for (i, poc) in [0, 3, 1, 2].into_iter().enumerate() {
            buffer.entries.push(Entry { poc, index: i as u32, reference: poc == 3, latency: Some(0) });
        }
        let mut out = Vec::new();
        buffer.enforce(Limits { capacity: 5, reorder: 0, latency: None }, false, &mut out).unwrap();
        assert_eq!(out, [0, 2, 3, 1]);
        assert_eq!(buffer.entries.len(), 1);
        let slice = Slice { short: vec![(-1, true), (2, false)], ..Slice::default() };
        buffer.mark(&slice, 4, 16).unwrap();
        assert!(buffer.mark(&slice, 5, 16).is_err());
    }
}
