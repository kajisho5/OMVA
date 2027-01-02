//! Layer sets, sublayers, timing and buffer parameters (§§7.3.2–5).
use super::*;

#[derive(Clone,Copy,Default)]
pub(super) struct Limits {
    pub level: u32,
    pub samples: u64,
    pub slices: u32,
    pub tiles: u32,
    pub columns: u32,
}

impl Limits {
    pub fn new(level: u32) -> R<Self> {
        // Table A.2. A level of 15.5 has no picture size constraint.
        let (samples,slices,tiles,columns) = match level {
            16 => (36864,16,1,1),
            32 => (122880,16,1,1),
            35 => (245760,20,1,1),
            48 => (552960,30,4,2),
            51 => (983040,40,9,3),
            64|67 => (2228224,75,25,5),
            80|83|86 => (8912896,200,110,10),
            96|99|102 => (35651584,600,440,20),
            105 => (80216064,1000,990,30),
            255 => (u64::MAX,u32::MAX,u32::MAX,u32::MAX),
            _ => return Err(bad(&format!("unknown VVC level {level}"))),
        };
        Ok(Self { level,samples,slices,tiles,columns })
    }

    pub fn capacity(&self, width: u32, height: u32) -> R<u32> {
        let n = width as u64*height as u64;
        check(n != 0,"empty VVC sequence")?;
        if self.level != 255 {
            let side = width.max(height) as u64;
            check(n <= self.samples && side*side <= self.samples*8,"VVC dimensions exceed level")?;
        }
        if n > 80216064 { return Err(missing("VVC still picture larger than level 6.3")); }
        Ok(if 2*n <= self.samples { 16 } else if 3*n <= 2*self.samples { 12 } else { 8 })
    }

    pub fn read(b: &mut Reader, profile: bool, max: u32) -> R<Self> {
        if profile { b.skip(8)?; }
        let limit = Self::new(b.u(8)?)?;
        b.skip(2)?;
        if profile {
            if b.flag()? {
                b.skip(3)?;
                check(b.u(4)? <= 8,"invalid VVC bit depth constraint")?;
                // Two chroma bits followed by the fixed constraint
                // groups up to and including virtual boundaries.
                b.skip(64)?;
                let extra = b.u(8)?;
                check(extra == 0 || extra >= 6,"short VVC additional constraints")?;
                b.skip(extra as usize)?;
            }
            b.align()?;
        }
        let flags = b.u(max)?;
        b.align()?;
        b.skip(8*flags.count_ones() as usize)?;
        if profile {
            let n = b.u(8)?;
            b.skip(n as usize*32)?;
        }
        Ok(limit)
    }
}

#[derive(Clone,Copy,Default)]
pub(super) struct Buffer {
    pub size: u32,
    pub reorder: u32,
    pub latency: Option<u64>,
}

impl Buffer {
    pub fn read(b: &mut Reader, max: u32, each: bool, capacity: u32) -> R<Self> {
        let mut prev = Self::default();
        for _ in (if each { 0 } else { max })..=max {
            let size = b.ue(capacity-1)?+1;
            let reorder = b.ue(size-1)?;
            check(size >= prev.size && reorder >= prev.reorder,"decreasing VVC sublayer buffer limits")?;
            let inc = b.ue(u32::MAX-1)?;
            let latency = (inc > 0).then(|| reorder as u64+inc as u64-1);
            prev = Self { size,reorder,latency };
        }
        Ok(prev)
    }
}

pub(super) struct Timing {
    hrd: u32,
    du: bool,
    last: u32,
}

impl Timing {
    pub fn read(b: &mut Reader) -> R<Self> {
        check(b.u(32)? != 0 && b.u(32)? != 0,"zero VVC timing divisor or scale")?;
        let hrd = b.u(2)?.count_ones();
        let mut du = false;
        let mut last = 0;
        if hrd != 0 {
            b.skip(1)?;
            du = b.flag()?;
            b.skip(if du { 20 } else { 8 })?;
            last = b.ue(31)?;
        }
        Ok(Self { hrd,du,last })
    }

    pub fn sublayers(&self, b: &mut Reader, max: u32, each: bool) -> R<()> {
        for _ in (if each { 0 } else { max })..=max {
            if b.flag()? || b.flag()? { b.ue(2047)?; }
            else if self.hrd != 0 && self.last == 0 { b.skip(1)?; }
            for _ in 0..self.hrd {
                for _ in 0..=self.last {
                    for _ in 0..if self.du { 4 } else { 2 } { b.ue(u32::MAX-1)?; }
                    b.skip(1)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn capability(b: &mut Reader) -> R<()> {
    b.skip(4)?;
    for _ in 0..=b.u(4)? { Limits::read(b,true,0)?; }
    b.extension()
}

pub(super) fn point(b: &mut Reader) -> R<()> {
    let ols = b.flag()?;
    let tid = b.flag()?;
    if ols { b.ue(256)?; }
    if tid { check(b.u(3)? != 0,"zero VVC operating point temporal id plus one")?; }
    b.extension()
}

pub(super) struct Video {
    pub id: usize,
    pub layers: Vec<u32>,
    pub max: u32,
    pub limits: Limits,
}

impl Video {
    pub fn read(b: &mut Reader) -> R<Self> {
        let id = b.u(4)? as usize;
        let n = b.u(6)?+1;
        let max = b.u(3)?;
        check(id > 0 && n <= 56 && max < 7,"invalid VVC VPS id or layer count")?;
        let default_tid = n == 1 || max == 0 || b.flag()?;
        let independent = n == 1 || b.flag()?;
        let mut layers = Vec::new();
        let mut masks = Vec::new();
        for i in 0..n {
            let layer = b.u(6)?;
            check(layer < 56 && layers.last().is_none_or(|&l| l < layer),"invalid VVC layer order")?;
            layers.push(layer);
            let mut refs = 0;
            if i > 0 && !independent && !b.flag()? {
                let explicit = b.flag()?;
                for &dep in &masks {
                    if b.flag()? {
                        refs |= dep;
                        if explicit { b.skip(3)?; }
                    }
                }
                check(refs != 0,"dependent VVC layer without a reference")?;
            }
            masks.push(refs | (1u64 << i));
        }
        let single = n == 1 || independent && b.flag()?;
        let mut total = n;
        let mut multi = 0;
        if !single {
            let mode = if independent { 2 } else { b.u(2)? };
            if mode == 3 { return Err(missing("reserved VVC output layer set mode")); }
            if mode == 2 {
                total = b.u(8)?+2;
                for ols in 1..total {
                    let mut set = 0u64;
                    for &mask in &masks { if b.flag()? { set |= mask; } }
                    if set == 0 {
                        return Err(bad(&format!("empty VVC output layer set {ols} of {total} (zero-based)")));
                    }
                    multi += (set.count_ones() > 1) as u32;
                }
            } else { multi = n-1; }
            check(multi > 0,"VVC VPS missing a multi-layer output set")?;
        }
        let count = if n == 1 { 1 } else { b.u(8)?+1 };
        check(count <= total,"too many VVC profile tier level entries")?;
        let tid = |b: &mut Reader| -> R<u32> {
            let v = if default_tid { max } else { b.u(3)? };
            check(v <= max,"VVC sublayer exceeds VPS maximum")?;
            Ok(v)
        };
        let mut entries = Vec::new();
        for i in 0..count { entries.push((i == 0 || b.flag()?,tid(b)?)); }
        b.align()?;
        let mut levels = Vec::new();
        for (profile,t) in entries { levels.push(Limits::read(b,profile,t)?); }
        let mut limits = levels[0];
        if count > 1 && count != total {
            for i in 0..total {
                let j = b.u(8)? as usize;
                check(j < levels.len(),"invalid VVC layer set level index")?;
                if i == 0 { limits = levels[j]; }
            }
        }
        if !single {
            let num = b.ue(multi-1)?+1;
            let each = max > 0 && b.flag()?;
            for _ in 0..num {
                let t = tid(b)?;
                Buffer::read(b,t,each,16)?;
            }
            for _ in 0..multi {
                b.ue(u32::MAX)?;
                b.ue(u32::MAX)?;
                b.skip(2)?;
                b.ue(8)?;
                if num > 1 && num != multi { b.ue(num-1)?; }
            }
            if b.flag()? {
                let timing = Timing::read(b)?;
                let each = max > 0 && b.flag()?;
                let count = b.ue(multi-1)?+1;
                for _ in 0..count {
                    let t = tid(b)?;
                    timing.sublayers(b,t,each)?;
                }
                if count > 1 && count != multi {
                    for _ in 0..multi { b.ue(count-1)?; }
                }
            }
        }
        b.extension()?;
        Ok(Self { id,layers,max,limits })
    }
}

#[test]
fn level_and_dpb_limits() {
    let limits = Limits::new(64).unwrap();
    assert_eq!(limits.capacity(1920,1080).unwrap(),8);
    assert_eq!(limits.capacity(1280,960).unwrap(),12);
    assert_eq!(limits.capacity(1280,720).unwrap(),16);
    assert!(limits.capacity(4096,1080).is_err());
    assert!(limits.capacity(5000,16).is_err());
    assert!(Buffer::read(&mut Reader::new(&[0xa0]),0,false,8).is_err());
    let b = Buffer::read(&mut Reader::new(&[0xe0]),0,false,8).unwrap();
    assert_eq!((b.size,b.reorder,b.latency),(1,0,None));
}

#[test]
fn explicit_ols_must_select_an_output_layer() {
    // VPS id 1, two independent layers, explicit OLS flags 11 and 00.
    let bits = concat!("0001","000001","000","1","000000","000001","0","00000001","11","00","000");
    let data = bits.as_bytes().chunks(8).map(|s|
        s.iter().fold(0u8,|acc,&v| (acc<<1)|(v-b'0'))).collect::<Vec<_>>();
    match Video::read(&mut Reader::new(&data)) {
        Err(e) => assert!(e.message.contains("empty VVC output layer set 2 of 3")),
        Ok(_) => panic!("accepted an empty output layer set"),
    }
}
