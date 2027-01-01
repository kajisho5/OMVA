use super::{invalid, R};

// Number of Rice quotients followed by the two orders, §7.1.1.
#[derive(Clone,Copy)]
pub(super) struct Code(pub u32,pub u32,pub u32);

impl Code {
    pub const FIRST: Self = Self(0,0,5);

    pub fn dc(diff: i32) -> Self {
        match diff.unsigned_abs() {
            0 => Self(0,0,0),
            1 => Self(0,0,1),
            2 => Self(2,2,3),
            _ => Self(0,0,3),
        }
    }

    pub fn run(n: u32) -> Self {
        match n {
            0..=1 => Self(3,0,1),
            2..=3 => Self(2,0,1),
            4 => Self(0,0,0),
            5..=8 => Self(2,1,2),
            9..=14 => Self(0,0,1),
            _ => Self(0,0,2),
        }
    }

    pub fn level(n: u32) -> Self {
        match n {
            0 => Self(3,0,2),
            1 => Self(2,0,1),
            2 => Self(3,0,1),
            3 => Self(0,0,0),
            4..=7 => Self(0,0,1),
            _ => Self(0,0,2),
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn bits(&mut self, n: u32) -> R<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.data.get(self.pos/8)
                .ok_or_else(|| invalid(&format!("component ends at bit {}",self.pos)))?;
            v = (v << 1) | u32::from(byte >> (7-self.pos%8) & 1);
            self.pos += 1;
        }
        Ok(v)
    }

    fn code(&mut self, Code(limit,rice,exp): Code) -> R<u32> {
        let mut q = 0;
        while self.bits(1)? == 0 {
            q += 1;
            if q > 32 { return Err(invalid("excessive VLC prefix")); }
        }
        if q < limit { return Ok((q << rice) + self.bits(rice)?); }
        let k = q-limit+exp;
        if k > 30 { return Err(invalid("VLC outside coefficient range")); }
        Ok((limit << rice) + ((1 << k) - (1 << exp)) + self.bits(k)?)
    }

    fn signed(&mut self, code: Code) -> R<i32> {
        let n = self.code(code)?;
        Ok((n >> 1) as i32 ^ -((n & 1) as i32))
    }

    fn end(&mut self, pad: usize) -> R<bool> {
        let left = self.data.len()*8 - self.pos;
        if left > pad { return Ok(false); }
        let start = self.pos;
        let zero = self.bits(left as u32)? == 0;
        self.pos = start;
        Ok(zero)
    }
}

pub(super) fn coefficients(data: &[u8], blocks: &mut [[i32;64]], scan: &[usize;64]) -> R<()> {
    let mut r = Reader { data, pos: 0 };
    let mut dc = r.signed(Code::FIRST)?;
    blocks[0][0] = dc;
    let mut diff = 3;
    for block in &mut blocks[1..] {
        let n = r.signed(Code::dc(diff))?;
        diff = if diff < 0 { -n } else { n };
        dc = dc.checked_add(diff).ok_or_else(|| invalid("DC overflow"))?;
        block[0] = dc;
    }
    // With 24-bit magnitudes even the largest scale and matrix weight
    // leave headroom in both signed 64-bit transform passes.
    if blocks.iter().any(|b| b[0].unsigned_abs() >= 1<<24) {
        return Err(invalid("DC exceeds transform range"));
    }
    let count = blocks.len();
    let mut i = count;
    let (mut run,mut level) = (4,1);
    while !r.end(31)? {
        run = r.code(Code::run(run))?;
        if run as usize >= 64*count-i { return Err(invalid("AC run past slice")); }
        i += run as usize;
        level = r.code(Code::level(level))?;
        if level >= (1<<24)-1 { return Err(invalid("AC exceeds transform range")); }
        let mag = (level+1) as i32;
        blocks[i%count][scan[i/count]] = if r.bits(1)? == 0 { mag } else { -mag };
        i += 1;
    }
    Ok(())
}

pub(super) fn alpha(data: &[u8], depth: u8, samples: &mut [u16]) -> R<()> {
    let mut r = Reader { data, pos: 0 };
    let mask = (1i32 << depth)-1;
    let mut prev = -1;
    let mut i = 0;
    while i < samples.len() {
        if r.bits(1)? == 0 {
            let d = r.bits(if depth == 8 { 3 } else { 6 })? as i32 + 1;
            prev += if r.bits(1)? == 0 { d } else { -d };
            if !(0..=mask).contains(&prev) { return Err(invalid("alpha difference outside range")); }
        } else {
            prev = (prev + r.bits(u32::from(depth))? as i32) & mask;
        }
        let n = if r.bits(1)? == 1 { 1 } else {
            match r.bits(4)? {
                0 => {
                    let v = r.bits(11)?;
                    if v < 16 { return Err(invalid("noncanonical long alpha run")); }
                    v+1
                }
                v => v+1,
            }
        } as usize;
        if n > samples.len()-i { return Err(invalid("alpha run exceeds slice")); }
        samples[i..i+n].fill(prev as u16);
        i += n;
    }
    if !r.end(7)? { return Err(invalid("invalid alpha padding")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rise_from_rice_to_exponential() {
        for (word,value) in [(0x80,0),(0xe0,3),(0x40,4),(0x70,7),(0x20,8),(0x24,9)] {
            let mut r = Reader { data: &[word], pos: 0 };
            assert_eq!(r.code(Code::dc(2)).unwrap(), value);
        }
    }

    #[test]
    fn alpha_run() {
        let full = [0x80,0x03,0xff,0x80];
        assert!(alpha(&full,8,&mut [0;256]).is_err());
        alpha(&full,8,&mut [0;2048]).unwrap();
        let mut v = [0;3];
        alpha(&[0x80,0x08],8,&mut v).unwrap();
        assert_eq!(v,[255;3]);
        assert!(alpha(&[0x80,0x0c],8,&mut v).is_err());
        assert!(alpha(&[0x80,0x09],8,&mut v).is_err());
    }

    #[test]
    fn limit_padding() {
        for n in [0,1,31,32] {
            let mut r = Reader { data: &[0;4], pos: 32-n };
            assert_eq!(r.end(31).unwrap(), n < 32);
        }
    }
}
