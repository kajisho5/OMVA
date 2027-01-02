//! Boolean partitions (§9), forward updates (§6.3), and backward
//! adaptation from observed branch counts (§8.4).

use super::*;
use defaults::*;
use tables::*;

pub(super) struct Bool<'a> {
    data: &'a [u8],
    next: usize,
    // BoolValue occupies the high byte. The next avail bits are
    // already in place to enter it during renormalization (§9.2.2).
    value: u64,
    avail: u32,
    range: u32,
}

impl<'a> Bool<'a> {
    pub fn new(data: &'a [u8]) -> R<Self> {
        let first = *data.first().ok_or_else(|| corrupt("truncated","bitstream overrun"))?;
        let mut r = Self { data,next:1,value:(first as u64) << 56,avail:0,range:255 };
        require(!r.read(128)?,"nonzero VP9 Boolean marker")?;
        Ok(r)
    }

    pub fn position(&self) -> usize { self.next*8-self.avail as usize }

    // Called when fewer than seven bits remain. Six whole bytes fit
    // below the high byte without displacing any previously loaded bit.
    #[inline(never)]
    fn refill(&mut self) -> R<()> {
        let rest = &self.data[self.next..];
        let (bits,n) = if let Some(bytes) = rest.first_chunk::<8>() {
            (u64::from_be_bytes(*bytes) & !65535,6)
        } else {
            if rest.is_empty() { return Err(corrupt("truncated","bitstream overrun")); }
            let mut bytes = [0;8];
            let n = rest.len().min(6);
            bytes[..n].copy_from_slice(&rest[..n]);
            (u64::from_be_bytes(bytes),n)
        };
        self.value |= bits >> (8+self.avail);
        self.next += n;
        self.avail += n as u32*8;
        Ok(())
    }

    #[inline(always)]
    pub fn read(&mut self, p: u8) -> R<bool> {
        // Before the split 128 <= range <= 255. Both subranges are
        // nonempty, so renormalization consumes at most seven bits.
        let split = 1+((self.range.wrapping_sub(1).wrapping_mul(p as u32)) >> 8);
        let boundary = (split as u64) << 56;
        let one = self.value >= boundary;
        let range = if one { self.range.wrapping_sub(split) } else { split };
        let n = range.leading_zeros().wrapping_sub(24);
        if self.avail < n { self.refill()?; }
        self.range = range.wrapping_shl(n);
        self.value = self.value.wrapping_sub(if one { boundary } else { 0 }).wrapping_shl(n);
        self.avail = self.avail.wrapping_sub(n);
        Ok(one)
    }

    pub fn literal(&mut self, n: u32) -> R<u32> {
        let mut v = 0;
        for _ in 0..n { v = 2*v+self.read(128)? as u32; }
        Ok(v)
    }

    pub fn fixed(&mut self, tree: &[i8], probabilities: &[u8]) -> R<usize> {
        let mut i = 0;
        loop {
            let v = tree[i+self.read(probabilities[i/2])? as usize];
            if v <= 0 { return Ok((-v) as usize); }
            i = v as usize;
        }
    }

    fn delta(&mut self) -> R<usize> {
        for (base,n) in [(0,4),(16,4),(32,5)] {
            if !self.read(128)? { return Ok(base+self.literal(n)? as usize); }
        }
        let v = self.literal(7)? as usize;
        Ok(if v < 65 { v+64 } else { 2*v-1+self.read(128)? as usize })
    }

    pub fn finish(self) -> R<()> {
        // A partly used byte may already be in the accumulator.
        require(self.value << 8 == 0 && self.data[self.next..].iter().all(|&v| v == 0),
            "nonzero VP9 Boolean padding")
    }
}

fn remap(old: u8, delta: usize) -> u8 {
    let v = INV_MAP_TABLE[delta] as i32;
    let center = |m: i32| if v > 2*m { v }
        else if v & 1 != 0 { m-(v+1)/2 } else { m+v/2 };
    let m = old as i32-1;
    (if m <= 127 { 1+center(m) } else { 255-center(254-m) }) as u8
}

fn merge(old: u8, [zero,one]: [u32;2], limit: u32, max: u32) -> u8 {
    let total = zero+one;
    if total == 0 { return old; }
    let measured = ((256*zero as u64+total as u64/2)/total as u64).clamp(1,255) as u32;
    let f = max*total.min(limit)/limit;
    ((old as u32*(256-f)+measured*f+128) >> 8) as u8
}

type Probabilities = [u8;INITIAL.len()];

#[derive(Clone)]
pub(super) struct Contexts {
    saved: [Probabilities;4],
    last_key: bool,
}

impl Default for Contexts {
    fn default() -> Self { Self { saved:[INITIAL;4],last_key:false } }
}

impl Contexts {
    pub fn load(&mut self, h: &Header, bytes: &[u8]) -> R<Model> {
        for (i,p) in self.saved.iter_mut().enumerate() {
            if h.reset >> i & 1 != 0 { *p = INITIAL; }
        }
        let mut r = Bool::new(bytes)?;
        let mut m = Model { p:self.saved[h.context],counts:vec![[0;2];INITIAL.len()],tx:0,reference:0,
            fixed:0,variable:[0;2] };
        m.header(h,&mut r)?;
        r.finish()?;
        Ok(m)
    }

    pub fn update(&mut self, h: &Header, m: Model) {
        if h.save {
            let dst = &mut self.saved[h.context];
            if h.parallel || h.resilient { *dst = m.p; }
            else {
                // Intra frames keep forward updates to skip and transform
                // probabilities. All other backward updates start from the
                // saved context, not the compressed header.
                let factor = if self.last_key && !h.intra { 128 } else { 112 };
                for (i,p) in dst.iter_mut().enumerate() {
                    if i < PARTITION { *p = merge(*p,m.counts[i],24,factor); }
                    else if !h.high_precision && ((MV_CLASS0_HP..MV_FR).contains(&i) || i >= MV_HP) {
                        // Precision decisions are adapted only in high precision frames.
                    } else if !h.intra { *p = merge(*p,m.counts[i],20,128); }
                    else if (TX..INTER_MODE).contains(&i) || (SKIP..IS_INTER).contains(&i) {
                        *p = m.p[i];
                    }
                }
            }
        }
        self.last_key = h.key;
    }
}

#[derive(Clone)]
pub(super) struct Model {
    pub p: Probabilities,
    pub counts: Vec<[u32;2]>,
    pub tx: usize,
    pub reference: usize,
    pub fixed: u8,
    pub variable: [u8;2],
}

impl Model {
    fn change(&mut self, r: &mut Bool, start: usize, n: usize) -> R<()> {
        for p in &mut self.p[start..start+n] {
            if r.read(252)? { *p = remap(*p,r.delta()?); }
        }
        Ok(())
    }

    fn header(&mut self, h: &Header, r: &mut Bool) -> R<()> {
        if !h.lossless {
            self.tx = r.literal(2)? as usize;
            if self.tx == 3 { self.tx += r.read(128)? as usize; }
        }
        if self.tx == 4 {
            for t in 1..4 {
                for c in 0..2 { self.change(r,TX+t*6+c*3,t)?; }
            }
        }
        for t in 0..=TX_MODE_TO_BIGGEST_TX_SIZE[self.tx] {
            if r.read(128)? {
                for plane_ref in 0..4 {
                    let base = COEF+(t*4+plane_ref)*108;
                    self.change(r,base,9)?;
                    self.change(r,base+18,90)?;
                }
            }
        }
        self.change(r,SKIP,3)?;
        if h.intra { return Ok(()); }
        self.change(r,INTER_MODE,21)?;
        if h.interpolation == 4 { self.change(r,INTERP_FILTER,8)?; }
        self.change(r,IS_INTER,4)?;
        let [_,last,gold,alt] = h.bias;
        if (last != gold || last != alt) && r.read(128)? {
            self.reference = 1+r.read(128)? as usize;
            (self.fixed,self.variable) = if last == gold { (3,[1,2]) }
                else if last == alt { (2,[1,3]) } else { (1,[2,3]) };
        }
        if self.reference == 2 { self.change(r,COMP_MODE,5)?; }
        if self.reference != 1 { self.change(r,SINGLE_REF,10)?; }
        if self.reference != 0 { self.change(r,COMP_REF,5)?; }
        self.change(r,Y_MODE,36)?;
        self.change(r,PARTITION,48)?;
        let mut mv = |start: usize,n: usize| -> R<()> {
            for p in &mut self.p[start..start+n] {
                if r.read(252)? { *p = (r.literal(7)? as u8)*2+1; }
            }
            Ok(())
        };
        mv(MV_JOINT,3)?;
        for i in 0..2 {
            mv(MV_SIGN+i,1)?;
            mv(MV_CLASS+10*i,10)?;
            mv(MV_CLASS0_BIT+i,1)?;
            mv(MV_BITS+10*i,10)?;
        }
        for i in 0..2 {
            mv(MV_CLASS0_FR+6*i,6)?;
            mv(MV_FR+3*i,3)?;
        }
        if h.high_precision {
            for i in 0..2 {
                mv(MV_CLASS0_HP+i,1)?;
                mv(MV_HP+i,1)?;
            }
        }
        Ok(())
    }

    #[inline]
    pub fn bit(&mut self, r: &mut Bool, i: usize) -> R<bool> {
        let one = r.read(self.p[i])?;
        self.counts[i][one as usize] += 1;
        Ok(one)
    }

    pub fn tree(&mut self, r: &mut Bool, tree: &[i8], base: usize) -> R<usize> {
        let mut i = 0;
        loop {
            let v = tree[i+self.bit(r,base+i/2)? as usize];
            if v <= 0 { return Ok((-v) as usize); }
            i = v as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_equality_and_padding() {
        assert!(Bool::new(&[128]).is_err());
        let mut r = Bool::new(&[64,128]).unwrap();
        assert!(r.read(128).unwrap());
        assert_eq!((r.range,r.value >> 56,r.position()),(128,1,9));
        r.finish().unwrap();
        let mut r = Bool::new(&[0,1]).unwrap();
        assert_eq!(r.fixed(&PARTITION_TREE,&[128;3]).unwrap(),0);
        assert!(r.finish().is_err());
        assert!(Bool::new(&[0]).unwrap().read(128).is_err());
    }

    #[test]
    fn buffered_reader_matches_bit_serial_renormalization() {
        let mut state = 987654321u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        for len in 1..=96 {
            let mut data: Vec<u8> = (0..len).map(|_| next()).collect();
            data[0] &= 127;
            let mut reader = Bool::new(&data).unwrap();
            let mut bits = Bits::new(&data);
            let (mut range,mut value) = (128u32,bits.read(8).unwrap());
            for i in 0..4096 {
                let p = match i%5 { 0 => 0,1 => 255,2 => 128,_ => next() };
                let split = 1+(((range-1)*p as u32) >> 8);
                let one = value >= split;
                if one { range -= split; value -= split; } else { range = split; }
                let actual = reader.read(p);
                while range < 128 && bits.remaining() > 0 {
                    range *= 2;
                    value = value*2+bits.read(1).unwrap();
                }
                if range < 128 {
                    assert_eq!(actual.unwrap_err().code,"truncated");
                    break;
                }
                assert_eq!(actual.unwrap(),one);
                assert_eq!((reader.range,reader.value >> 56,reader.position()),(range,value as u64,bits.position()));
                if i == len && len%2 == 0 {
                    let zero = (0..bits.remaining()).all(|_| bits.read(1).unwrap() == 0);
                    assert_eq!(reader.finish().is_ok(),zero);
                    break;
                }
            }
        }
    }

    #[test]
    fn remapping_covers_every_other_probability() {
        for p in 1..=255 {
            let mut seen = [false;256];
            seen[p as usize] = true;
            for v in 0..254 {
                let q = remap(p,v) as usize;
                assert!(q > 0 && !seen[q]);
                seen[q] = true;
            }
            assert_eq!(remap(p,253),remap(p,254));
        }
    }

    #[test]
    fn adaptation_and_saved_contexts() {
        assert_eq!(merge(90,[0,0],20,128),90);
        assert_eq!(merge(128,[0,20],20,128),65);
        assert_eq!(merge(128,[24,0],24,112),184);
        assert_eq!(merge(128,[1,0],20,128),131);
        let mut ctx = Contexts::default();
        let h = Header { intra:true,key:true,save:true,reset:15,..Header::default() };
        let mut m = ctx.load(&h,&[0;4]).unwrap();
        m.p[SKIP] = 100;
        m.p[COEF] = 1;
        m.counts[COEF] = [0,24];
        let mut r = Bool::new(&[0;4]).unwrap();
        assert_eq!(m.tree(&mut r,&INTRA_MODE_TREE,UV_MODE).unwrap(),0);
        assert_eq!(m.counts[UV_MODE],[1,0]);
        ctx.update(&h,m);
        assert_eq!(ctx.saved[0][SKIP],100);
        assert_eq!(ctx.saved[0][UV_MODE],INITIAL[UV_MODE]);
        assert_eq!(ctx.saved[0][COEF],merge(INITIAL[COEF],[0,24],24,112));
        let mut h = Header { save:true,context:1,..Header::default() };
        let mut m = ctx.load(&h,&[0;16]).unwrap();
        m.counts[COEF] = [0,24];
        ctx.update(&h,m);
        assert_eq!(ctx.saved[1][COEF],merge(INITIAL[COEF],[0,24],24,128));
        h.context = 0;
        h.reset = 2;
        ctx.load(&h,&[0;16]).unwrap();
        assert_eq!(ctx.saved[1],INITIAL);
        assert_eq!(ctx.saved[0][SKIP],100);
    }

    #[test]
    fn initial_probabilities_and_scans() {
        assert_eq!(INITIAL.iter().enumerate().map(|(i,&v)| (i+1)*v as usize).sum::<usize>(),175991394);
        for (i,&v) in INITIAL.iter().enumerate() {
            let unused = i < PARTITION && (9..18).contains(&(i%108)) ||
                (TX..INTER_MODE).contains(&i) && (i-TX)%3 >= (i-TX)/6;
            assert_eq!(v == 0,unused,"node {i}");
        }
        for filter in SUBPEL_FILTERS.iter().flatten() {
            assert_eq!(filter.iter().sum::<i32>(),128);
        }
        for scan in [&DEFAULT_SCAN_4X4[..],&COL_SCAN_4X4,&ROW_SCAN_4X4,&DEFAULT_SCAN_8X8,
            &COL_SCAN_8X8,&ROW_SCAN_8X8,&DEFAULT_SCAN_16X16,&COL_SCAN_16X16,&ROW_SCAN_16X16,
            &DEFAULT_SCAN_32X32] {
            let mut v = scan.to_vec();
            v.sort_unstable();
            assert!(v.into_iter().eq(0..scan.len()));
        }
    }
}
