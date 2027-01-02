//! Picture order, reference marking (§8.3) and output order (Annex C.5.2).
use super::*;
use header::{Header,Slice};
use params::Buffer;
use sequence::Reference;

fn poc(previous: Option<i32>, bits: u32, low: u32, cycle: Option<u32>, reset: bool) -> R<i32> {
    let span = 1i64 << bits;
    let low = low as i64;
    let upper = if let Some(msb) = cycle { msb as i64*span }
        else if reset { 0 }
        else {
            let prev = previous.ok_or_else(|| bad("missing previous VVC temporal-id-zero picture"))? as i64;
            let last = prev & (span-1);
            let base = prev-last;
            if last-low >= span/2 { base+span }
            else if low-last > span/2 { base-span }
            else { base }
        };
    (upper+low).try_into().map_err(|_| bad("VVC picture order count overflow"))
}

struct Slot<T> {
    poc: i32, tid: u8, reference: bool, generated: bool, output: bool, latency: u64, data: T,
}

#[derive(Clone,Copy)]
pub(super) struct Order {
    pub poc: i32, pub random_access: bool, pub output: bool, pub skip: bool, pub recovering: bool,
}

pub(super) struct Dpb<T> {
    slots: Vec<Slot<T>>,
    previous: Option<i32>, last: Option<i32>, fresh: bool,
    hide_rasl: bool, recovery: Option<i32>,
}

impl<T> Default for Dpb<T> {
    fn default() -> Self {
        Self { slots:Vec::new(),previous:None,last:None,fresh:true,hide_rasl:false,recovery:None }
    }
}

impl<T: Clone> Dpb<T> {
    pub fn eos(&mut self) { self.fresh = true; }

    fn bump(&mut self, out: &mut Vec<T>) -> R<()> {
        let (k,slot) = self.slots.iter_mut().enumerate().filter(|(_,s)| s.output)
            .min_by_key(|(_,s)| s.poc).ok_or_else(|| bad("full VVC reference buffer with no picture for output"))?;
        check(self.last.is_none_or(|prev| prev < slot.poc),"VVC picture out of output order")?;
        self.last = Some(slot.poc);
        slot.output = false;
        if slot.reference { out.push(slot.data.clone()); }
        else { out.push(self.slots.swap_remove(k).data); }
        Ok(())
    }

    pub fn finish(&mut self, out: &mut Vec<T>) -> R<()> {
        for slot in &mut self.slots { slot.reference = false; }
        while self.slots.iter().any(|s| s.output) { self.bump(out)?; }
        *self = Self::default();
        Ok(())
    }

    fn key(r: Reference, base: &mut i64, current: i32, bits: u32) -> R<(i64,bool)> {
        let span = 1i64 << bits;
        let mask = span-1;
        Ok(match r {
            Reference::Short(delta) => { *base += delta as i64; (*base,false) }
            Reference::Long(Some(low),Some(cycle)) =>
                (((current as i64)&!mask)-cycle as i64*span+low as i64,false),
            Reference::Long(Some(low),None) => (low as i64,true),
            Reference::Long(None,_) => return Err(bad("missing VVC long-term picture number")),
            Reference::Layer(_) => return Err(missing("VVC inter-layer reference in base layer")),
        })
    }

    fn lookup(&self, r: Reference, base: &mut i64, current: i32, bits: u32) -> R<Option<usize>> {
        let (value,only_low) = Self::key(r,base,current,bits)?;
        self.find(value,only_low,bits)
    }

    fn find(&self, value: i64, only_low: bool, bits: u32) -> R<Option<usize>> {
        let mask = (1i64<<bits)-1;
        let mut found = None;
        for (i,s) in self.slots.iter().enumerate() {
            if !s.reference { continue; }
            let key = if only_low { s.poc as i64 & mask } else { s.poc as i64 };
            if key == value {
                check(found.is_none(),"ambiguous VVC long-term picture number")?;
                found = Some(i);
            }
        }
        Ok(found)
    }

    // §8.3.4 generates one reference for each distinct missing POC
    // at the start of a gradual refresh. All share the same samples.
    fn generate(&mut self, slice: &Slice, current: i32, tid: u8, s: &Sequence, blank: impl FnOnce() -> T) -> R<()> {
        let picture = std::cell::LazyCell::new(blank);
        for list in &slice.lists {
            let mut base = current as i64;
            for &r in list {
                let (value,low) = Self::key(r,&mut base,current,s.lists.bits)?;
                if self.find(value,low,s.lists.bits)?.is_some() { continue; }
                let poc = i32::try_from(value).map_err(|_| bad("VVC generated POC overflow"))?;
                check(poc != current && self.slots.len()+1 < s.buffer.size as usize,"invalid VVC GDR reference set")?;
                self.slots.push(Slot { poc,tid,reference:true,generated:true,output:false,latency:0,data:(*picture).clone() });
            }
        }
        Ok(())
    }

    fn mark(&mut self, slices: &mut [Slice], order: Order, bits: u32, tid: u8) -> R<()> {
        let mut keep = None;
        for slice in slices {
            let mut used = [0u16;2];
            for (i,list) in slice.lists.iter().enumerate() {
                let mut base = order.poc as i64;
                for (j,&r) in list.iter().enumerate() {
                    let active = j < slice.active[i];
                    let Some(index) = self.lookup(r,&mut base,order.poc,bits)? else {
                        if active && !order.skip {
                            return Err(bad(&format!("missing VVC reference L{i}[{j}] at POC {}",order.poc)));
                        }
                        if active { slice.refs[i].push(None); }
                        continue;
                    };
                    let slot = &self.slots[index];
                    check(!slot.generated || order.recovering,"VVC generated reference after gradual refresh")?;
                    let long = matches!(r,Reference::Long(..));
                    used[long as usize] |= 1 << index;
                    if active {
                        check(slot.tid <= tid && (slice.nal != 1 || slot.tid < tid),"invalid VVC reference sublayer")?;
                        slice.refs[i].push(Some(slot.poc));
                    }
                }
            }
            check(used[0]&used[1] == 0,"short and long VVC references to the same picture")?;
            check(keep.is_none_or(|v| v == used),"inconsistent VVC reference sets between slices")?;
            keep = Some(used);
        }
        let [short,long] = keep.ok_or_else(|| bad("missing VVC slices"))?;
        for (i,slot) in self.slots.iter_mut().enumerate() {
            slot.reference = (short|long)&(1 << i) != 0;
        }
        self.slots.retain(|s| s.reference || s.output);
        Ok(())
    }

    pub fn prepare(&mut self, s: &Sequence, h: &Header, slices: &mut [Slice], tid: u8, out: &mut Vec<T>, blank: impl FnOnce() -> T) -> R<Order> {
        let first = slices.first().ok_or_else(|| bad("no VVC slice header"))?;
        let same = slices.iter().all(|v| v.nal == first.nal);
        let irap = same && matches!(first.nal,7..=9);
        let gdr = same && first.nal == 10;
        let leading = slices.iter().all(|v| matches!(v.nal,2|3));
        let rasl = leading && slices.iter().any(|v| v.nal == 3);
        check(!self.fresh || irap || gdr,"VVC sequence starts without random access or gradual refresh")?;
        // §7.4.3.8 allows an IRAP picture when the access flag is zero.
        if (h.access && !irap && !gdr) || h.gdr != gdr {
            return Err(bad(&format!("inconsistent VVC access point flags at POC LSB {}: access {}, GDR {}, first NAL type {}",
                h.lsb,h.access,h.gdr,first.nal)));
        }
        let reset = self.fresh || irap && first.nal != 9;
        if reset {
            if first.discard { *self = Self::default(); }
            else { self.finish(out)?; }
        }
        let current = poc(self.previous,s.lists.bits,h.lsb,h.cycle,reset)?;
        check(!self.slots.iter().any(|v| v.poc == current),"duplicate VVC POC in buffer")?;
        if tid == 0 && !h.non_ref && !leading { self.previous = Some(current); }
        if irap { self.hide_rasl = reset; }
        if gdr && reset {
            self.recovery = Some(current.checked_add(h.recovery as i32).ok_or_else(|| bad("VVC recovery POC overflow"))?);
        }
        self.fresh = false;
        let skip = rasl && self.hide_rasl;
        // A zero recovery interval makes the GDR picture itself the
        // recovery point (§7.4.3.8, Eq. 76 and Annex A.3.1).
        let recovering = self.recovery.is_some_and(|limit| current < limit);
        let output = h.output && !skip && !recovering;
        let order = Order { poc:current,random_access:irap,output,skip,recovering };
        if gdr && reset && recovering { self.generate(first,current,tid,s,blank)?; }
        self.mark(slices,order,s.lists.bits,tid)?;
        while self.slots.len() >= s.buffer.size as usize { self.bump(out)?; }
        Ok(order)
    }

    pub fn get(&self, poc: i32) -> R<&T> {
        self.slots.iter().find(|v| v.reference && v.poc == poc).map(|v| &v.data)
            .ok_or_else(|| bad("missing VVC decoded reference"))
    }

    pub fn store(&mut self, buffer: Buffer, order: Order, tid: u8, reference: bool, data: T, out: &mut Vec<T>) -> R<()> {
        if order.output {
            for slot in &mut self.slots {
                if slot.output && slot.poc > order.poc { slot.latency += 1; }
            }
        }
        if reference || order.output {
            self.slots.push(Slot { poc:order.poc,tid,reference,generated:false,output:order.output,latency:0,data });
        }
        while self.slots.iter().filter(|s| s.output).count() > buffer.reorder as usize
            || buffer.latency.is_some_and(|limit| self.slots.iter().any(|s| s.output && s.latency >= limit)) {
            self.bump(out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_reference_keys() {
        let mut base = 5;
        let mut key = |r| Dpb::<i32>::key(r,&mut base,5,8).unwrap();
        assert_eq!(key(Reference::Short(-2)),(3,false));
        assert_eq!(key(Reference::Long(Some(255),Some(1))),(-1,false));
        assert_eq!(key(Reference::Short(-3)),(0,false));
        assert_eq!(key(Reference::Long(Some(255),None)),(255,true));
    }

    #[test]
    fn asymmetric_half_cycle_and_explicit_msb() {
        assert_eq!(poc(Some(8),4,0,None,false).unwrap(),16);
        assert_eq!(poc(Some(0),4,8,None,false).unwrap(),8);
        assert_eq!(poc(Some(0),4,9,None,false).unwrap(),-7);
        assert_eq!(poc(Some(-7),4,10,None,false).unwrap(),-6);
        assert_eq!(poc(None,8,1,Some(3),true).unwrap(),769);
        assert!(poc(None,16,1,Some(32768),true).is_err());
    }

    #[test]
    fn latency_bumps_in_poc_order_and_preserves_references() {
        let b = Buffer { size:4,reorder:2,latency:Some(2) };
        let mut d = Dpb::default();
        let mut out = Vec::new();
        for poc in [5,1,2] {
            let order = Order { poc,random_access:false,output:true,skip:false,recovering:false };
            d.store(b,order,0,poc == 5,poc,&mut out).unwrap();
        }
        assert_eq!(out,[1,2,5]);
        assert_eq!(*d.get(5).unwrap(),5);
        assert!(d.get(2).is_err());
        d.finish(&mut out).unwrap();
        assert_eq!(out,[1,2,5]);
    }

    #[test]
    fn long_term_cycle_and_short_term_base_are_independent() {
        let mut d = Dpb::default();
        for poc in [3,17,19] {
            d.slots.push(Slot { poc,tid:0,reference:true,generated:false,output:false,latency:0,data:poc });
        }
        let mut base = 20;
        assert_eq!(d.lookup(Reference::Short(-1),&mut base,20,4).unwrap(),Some(2));
        assert!(d.lookup(Reference::Long(Some(3),None),&mut base,20,4).is_err());
        assert_eq!(d.lookup(Reference::Long(Some(3),Some(1)),&mut base,20,4).unwrap(),Some(0));
        assert_eq!(d.lookup(Reference::Short(-2),&mut base,20,4).unwrap(),Some(1));
    }
}
