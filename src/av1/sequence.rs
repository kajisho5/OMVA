//! Sequence header and operating point 0 (§5.5).

use super::*;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Format {
    pub profile: u32,
    pub depth: u32,
    pub mono: bool,
    pub sub: (u32, u32),
    pub color: ColorInfo,
}

#[derive(Clone,Default)]
pub(super) struct Sequence {
    pub identity: Vec<u8>,
    pub format: Format,
    pub still: bool,
    pub reduced: bool,
    pub op: u32,
    pub level: u32,
    pub timed: Vec<u32>,
    pub removal: u32,
    pub presentation: u32,
    pub size_bits: (u32, u32),
    pub max: (u32, u32),
    pub id_bits: u32,
    pub delta_bits: u32,
    pub sb: u32,
    pub filter_intra: bool,
    pub edge_filter: bool,
    pub inter_intra: bool,
    pub masked: bool,
    pub warped: bool,
    pub dual: bool,
    pub hint_bits: u32,
    pub joint: bool,
    pub ref_mvs: bool,
    pub screen: Option<bool>,
    pub integer: Option<bool>,
    pub superres: bool,
    pub cdef: bool,
    pub restoration: bool,
    pub separate_uv: bool,
    pub grain: bool,
}

impl Sequence {
    pub fn read(b: &mut Bits) -> R<Self> {
        let mut s = Self::default();
        let mut original = b.clone();
        let mut variable = Vec::new();
        s.format.profile = b.read(3)?;
        require(s.format.profile <= 2, "reserved AV1 profile")?;
        s.still = b.flag()?;
        s.reduced = b.flag()?;
        if s.reduced {
            require(s.still, "reduced header without still_picture")?;
            s.level = b.read(5)?;
        } else {
            s.timing(b,&mut variable)?;
        }
        s.size_bits = (b.read(4)?+1,b.read(4)?+1);
        s.max = s.dimensions(b)?;
        if !s.reduced && b.flag()? {
            s.delta_bits = b.read(4)?+2;
            s.id_bits = s.delta_bits + b.read(3)?+1;
            require(s.id_bits <= 16, "AV1 frame ID exceeds 16 bits")?;
        }
        s.sb = if b.flag()? { 128 } else { 64 };
        s.filter_intra = b.flag()?;
        s.edge_filter = b.flag()?;
        if !s.reduced {
            s.inter_intra = b.flag()?;
            s.masked = b.flag()?;
            s.warped = b.flag()?;
            s.dual = b.flag()?;
            let hints = b.flag()?;
            if hints {
                s.joint = b.flag()?;
                s.ref_mvs = b.flag()?;
            }
            if !b.flag()? { s.screen = Some(b.flag()?); }
            if s.screen != Some(false) && !b.flag()? { s.integer = Some(b.flag()?); }
            if hints { s.hint_bits = b.read(3)?+1; }
        }
        s.superres = b.flag()?;
        s.cdef = b.flag()?;
        s.restoration = b.flag()?;
        s.color(b)?;
        s.grain = b.flag()?;
        // §7.5 excludes only operating_parameters_info from equality.
        // Copy the bounded syntax bits, never the optional trailing padding.
        for i in 0..b.position() {
            let bit = original.read(1)? as u8;
            s.identity.push(if variable.iter().any(|r| r.contains(&i)) { 0 } else { bit });
        }
        trailing(b)?;
        Ok(s)
    }

    fn timing(&mut self, b: &mut Bits, variable: &mut Vec<std::ops::Range<usize>>) -> R<()> {
        let mut delay = 0;
        if b.flag()? {
            require(b.read(32)? != 0 && b.read(32)? != 0, "zero AV1 display clock")?;
            let equal = b.flag()?;
            if equal {
                let mut n = 0;
                while !b.flag()? {
                    n += 1;
                    require(n < 32, "AV1 picture interval out of range")?;
                }
                b.skip(n)?;
            }
            if b.flag()? {
                delay = b.read(5)?+1;
                require(b.read(32)? != 0, "zero AV1 decoding tick")?;
                self.removal = b.read(5)?+1;
                let length = b.read(5)?+1;
                if !equal { self.presentation = length; }
            }
        }
        let initial = b.flag()?;
        let mut points = Vec::new();
        for i in 0..=b.read(5)? {
            let op = b.read(12)?;
            require(!points.contains(&op),"duplicate AV1 operating point")?;
            points.push(op);
            let level = b.read(5)?;
            if i == 0 {
                self.op = op;
                self.level = level;
            }
            if level > 7 { b.flag()?; }
            if delay > 0 && b.flag()? {
                self.timed.push(op);
                let start = b.position();
                b.skip((2*delay+1) as usize)?;
                variable.push(start..b.position());
            }
            if initial && b.flag()? {
                require(b.read(4)? < 10, "invalid initial display delay")?;
            }
        }
        Ok(())
    }

    fn color(&mut self, b: &mut Bits) -> R<()> {
        let f = &mut self.format;
        f.depth = if !b.flag()? { 8 } else if f.profile == 2 && b.flag()? { 12 } else { 10 };
        f.mono = f.profile != 1 && b.flag()?;
        let c = &mut f.color;
        if b.flag()? {
            c.colour_primaries = Some(b.read(8)? as u8);
            c.transfer_characteristics = Some(b.read(8)? as u8);
            c.matrix_coefficients = Some(b.read(8)? as u8);
        }
        if f.mono {
            c.full_range = b.flag()?;
            f.sub = (1,1);
            return Ok(());
        }
        if (c.colour_primaries,c.transfer_characteristics,c.matrix_coefficients) == (Some(1),Some(13),Some(0)) {
            c.full_range = true;
            require(f.profile == 1 || f.depth == 12, "RGB outside AV1 profile")?;
        } else {
            c.full_range = b.flag()?;
            f.sub = match f.profile {
                0 => (1,1),
                1 => (0,0),
                _ if f.depth != 12 => (1,0),
                _ if b.flag()? => (1,b.read(1)?),
                _ => (0,0),
            };
            require(c.matrix_coefficients != Some(0) || f.sub == (0,0), "subsampled AV1 RGB")?;
            if f.sub == (1,1) {
                c.chroma_location = match b.read(2)? {
                    0 => None, 1 => Some(0), 2 => Some(2),
                    _ => return Err(invalid("reserved AV1 chroma sample position")),
                };
            }
        }
        self.separate_uv = b.flag()?;
        Ok(())
    }

    pub fn dimensions(&self, b: &mut Bits) -> R<(u32,u32)> {
        Ok((b.read(self.size_bits.0)?+1,b.read(self.size_bits.1)?+1))
    }

    // Annex A constrains the upscaled picture, including for superres.
    pub fn limits(&self, width: u32, height: u32) -> R<(usize,usize)> {
        let (area,w,h,tiles,cols) = match self.level {
            0 => (147456,2048,1152,8,4),
            1 => (278784,2816,1584,8,4),
            4 => (665856,4352,2448,16,6),
            5 => (1065024,5504,3096,16,6),
            8 | 9 => (2359296,6144,3456,32,8),
            12..=15 => (8912896,8192,4352,64,8),
            16..=19 => (35651584,16384,8704,128,16),
            31 => {
                if width as u64 * height as u64 > 35651584 {
                    return Err(unsupported("dimensions_exceeded","AV1 level 31 picture exceeds 35651584 samples"));
                }
                return Ok((4096,64));
            }
            _ => return Err(invalid("undefined AV1 level")),
        };
        require(width <= w && height <= h && width*height <= area, "picture exceeds AV1 level")?;
        Ok((tiles,cols))
    }

    pub fn distance(&self, a: i32, b: i32) -> i32 {
        if self.hint_bits == 0 { return 0; }
        let m = 1 << (self.hint_bits-1);
        ((a-b) & (m-1)) - ((a-b) & m)
    }
}
