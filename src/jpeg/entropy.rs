//! JPEG Huffman coding, T.81 Annexes C, F and G.
use super::SCAN;
use crate::{corrupt, PErr, R};

#[derive(Clone)]
pub(super) struct Table {
    first: [u16; 16],
    count: [u8; 16],
    base: [u16; 16],
    values: Vec<u8>,
    // Short codes store length and symbol in the high and low byte.
    prefix: [u16; 256],
}

impl Table {
    pub(super) fn new(counts: &[u8], values: &[u8]) -> R<Self> {
        if counts.len() != 16 || values.is_empty() || values.len() > 256
            || counts.iter().map(|&v| v as usize).sum::<usize>() != values.len()
        {
            return Err(corrupt("invalid_bitstream", "JPEG DHT has invalid symbol counts"));
        }
        let mut table = Table {
            first: [0; 16], count: [0; 16], base: [0; 16],
            values: values.to_vec(), prefix: [0; 256],
        };
        let mut code = 0;
        let mut pos = 0;
        for (i, &n) in counts.iter().enumerate() {
            let len = i + 1;
            let end = code + n as usize;
            // The all-ones code is reserved at every length (Annex C).
            if end >= 1 << len {
                return Err(corrupt("invalid_bitstream", "JPEG DHT exhausts the Huffman code space"));
            }
            table.first[i] = code as u16;
            table.count[i] = n;
            table.base[i] = pos as u16;
            if len <= 8 {
                for c in code..end {
                    let a = c << (8-len);
                    let b = (c+1) << (8-len);
                    table.prefix[a..b].fill((len as u16) << 8 | u16::from(values[pos+c-code]));
                }
            }
            code = end << 1;
            pos += n as usize;
        }
        Ok(table)
    }
}

pub(super) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    word: u32,
    bits: u8,
    eob_run: u32,
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8], offset: usize) -> Self {
        Self { data, pos: offset, word: 0, bits: 0, eob_run: 0 }
    }

    fn error(&self, message: &str) -> PErr {
        corrupt("invalid_bitstream", &format!("JPEG entropy at byte {}: {message}", self.pos))
    }

    // Only the low 'bits' bits of word are live. No request exceeds 14 bits.
    fn refill(&mut self) -> R<()> {
        let &byte = self.data.get(self.pos).ok_or_else(|| self.error("truncated scan"))?;
        if byte == 0xff {
            if self.data.get(self.pos+1) != Some(&0) {
                return Err(self.error("marker or end of input inside a block"));
            }
            self.pos += 1;
        }
        self.pos += 1;
        self.word = self.word << 8 | u32::from(byte);
        self.bits += 8;
        Ok(())
    }

    fn read(&mut self, n: u8) -> R<u32> {
        while self.bits < n { self.refill()?; }
        self.bits -= n;
        Ok((self.word >> self.bits) & ((1 << n) - 1))
    }

    fn symbol(&mut self, table: &Table) -> R<u8> {
        // A short final code can end just before a marker. Never consume the
        // marker to fill the lookup window.
        if self.bits < 8 && self.data.get(self.pos).is_some_and(|&b| b != 0xff) {
            self.refill()?;
        }
        let mut code = 0;
        let mut start = 0;
        if self.bits >= 8 {
            code = self.read(8)? as u16;
            let entry = table.prefix[code as usize];
            if entry != 0 {
                self.bits += 8 - (entry >> 8) as u8;
                return Ok(entry as u8);
            }
            start = 8;
        }
        for i in start..16 {
            code = (code << 1) | self.read(1)? as u16;
            let offset = code.wrapping_sub(table.first[i]);
            if offset < u16::from(table.count[i]) {
                return Ok(table.values[(table.base[i] + offset) as usize]);
            }
        }
        Err(self.error("unassigned Huffman code"))
    }

    // T.81 F.2.2, RECEIVE followed by EXTEND.
    fn amplitude(&mut self, n: u8) -> R<i32> {
        if n == 0 { return Ok(0); }
        let value = self.read(n)? as i32;
        Ok(if value < 1 << (n-1) { value + 1 - (1 << n) } else { value })
    }

    pub(super) fn block(&mut self, coeff: &mut [i32; 64], dc: Option<&Table>, ac: Option<&Table>,
                        pred: &mut i32, [ss, se, ah, al]: [u8; 4]) -> R<()> {
        let sequential = ss == 0 && se == 63 && ah == 0 && al == 0;
        if ss > se || se > 63 || ah > 13 || al > 13 || (ah != 0 && ah != al+1)
            || (ss == 0 && se != 0 && !sequential)
        {
            return Err(self.error("invalid spectral band or point transform"));
        }
        if ss == 0 {
            if ah == 0 {
                let n = self.symbol(dc.ok_or_else(|| self.error("missing DC table"))?)?;
                if n > 11 { return Err(self.error("DC category exceeds 11")); }
                let diff = self.amplitude(n)?;
                // The predictor lives in the point-transformed domain. The DC
                // point transform is an arithmetic right shift, even for Al > 10.
                *pred = pred.checked_add(diff)
                    .filter(|&x| x >= (-1024 >> al) && x <= (1023 >> al))
                    .ok_or_else(|| self.error("DC value exceeds 11-bit precision"))?;
                coeff[0] = *pred << al;
            } else {
                coeff[0] |= (self.read(1)? as i32) << al;
                if !((-1024 >> al)..=(1023 >> al)).contains(&(coeff[0] >> al)) {
                    return Err(self.error("refined DC value exceeds 11-bit precision"));
                }
            }
            if se == 0 { return Ok(()); }
        }
        let table = ac.ok_or_else(|| self.error("missing AC table"))?;
        let band = &SCAN[ss.max(1) as usize..=se as usize];
        if ah == 0 {
            self.first_ac(coeff, table, band, al, sequential)
        } else {
            self.refine_ac(coeff, table, band, al)
        }
    }

    fn first_ac(&mut self, coeff: &mut [i32; 64], table: &Table, band: &[usize],
                al: u8, sequential: bool) -> R<()> {
        if sequential { coeff[1..].fill(0); }
        else { for &p in band { coeff[p] = 0; } }
        if self.eob_run != 0 {
            self.eob_run -= 1;
            return Ok(());
        }
        let mut k = 0;
        while k < band.len() {
            let rs = self.symbol(table)?;
            let run = rs >> 4;
            let n = rs & 15;
            if n == 0 && run != 15 {
                if sequential && run != 0 { return Err(self.error("EOB run in a sequential scan")); }
                self.eob_run = (1 << run) + self.read(run)? - 1;
                break;
            }
            if n + al > 10 && n != 0 { return Err(self.error("AC magnitude exceeds 10 bits")); }
            // ZRL places a sixteenth zero after the fifteen skipped zeros.
            k += run as usize;
            if k >= band.len() { return Err(self.error("AC run exceeds spectral band")); }
            coeff[band[k]] = self.amplitude(n)? << al;
            k += 1;
        }
        Ok(())
    }

    fn correct(&mut self, value: &mut i32, step: i32) -> R<()> {
        if self.read(1)? != 0 {
            let change = if *value < 0 { -step } else { step };
            *value = value.checked_add(change).filter(|&v| (-1023..=1023).contains(&v))
                .ok_or_else(|| self.error("refined AC magnitude exceeds 10 bits"))?;
        }
        Ok(())
    }

    fn refine_ac(&mut self, coeff: &mut [i32; 64], table: &Table, band: &[usize], al: u8) -> R<()> {
        let step = 1 << al;
        let mut k = 0;
        while k < band.len() && self.eob_run == 0 {
            let rs = self.symbol(table)?;
            let mut run = rs >> 4;
            let new = match rs & 15 {
                0 if run < 15 => {
                    self.eob_run = (1 << run) + self.read(run)?;
                    break;
                }
                0 => 0,
                1 if al < 10 => self.amplitude(1)? * step,
                _ => return Err(self.error("invalid AC refinement category")),
            };
            // G.1.2.3 sends the new sign before the correction bits. Previously
            // nonzero positions receive corrections but do not count in the run.
            loop {
                if k == band.len() { return Err(self.error("refinement run exceeds spectral band")); }
                let value = &mut coeff[band[k]];
                k += 1;
                if *value != 0 {
                    self.correct(value, step)?;
                } else if run == 0 {
                    *value = new;
                    break;
                } else {
                    run -= 1;
                }
            }
        }
        if self.eob_run != 0 {
            for &p in &band[k..] {
                if coeff[p] != 0 { self.correct(&mut coeff[p], step)?; }
            }
            self.eob_run -= 1;
        }
        Ok(())
    }

    fn boundary(&mut self) -> R<u8> {
        if self.eob_run != 0 { return Err(self.error("EOB run crosses scan or restart boundary")); }
        let pad = self.bits;
        if pad >= 8 || self.read(pad)? != (1 << pad) - 1 {
            return Err(self.error("invalid padding before marker"));
        }
        if self.data.get(self.pos) != Some(&0xff) { return Err(self.error("expected marker")); }
        while self.data.get(self.pos+1) == Some(&0xff) { self.pos += 1; }
        self.data.get(self.pos+1).copied().filter(|&v| v != 0)
            .ok_or_else(|| self.error("missing marker after scan interval"))
    }

    pub(super) fn restart(&mut self, index: u8) -> R<()> {
        let marker = self.boundary()?;
        if index > 7 || marker != 0xd0 + index {
            return Err(self.error(&format!("expected RST{index}, found ff{marker:02x}")));
        }
        self.pos += 2;
        Ok(())
    }

    pub(super) fn finish(mut self) -> R<usize> {
        if (0xd0..=0xd7).contains(&self.boundary()?) {
            return Err(self.error("unexpected restart at end of scan"));
        }
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(len: usize, symbols: &[u8]) -> Table {
        let mut counts = [0; 16];
        counts[len-1] = symbols.len() as u8;
        Table::new(&counts, symbols).unwrap()
    }

    #[test]
    fn reserve_the_all_ones_code_at_every_length() {
        let mut counts = [0; 16];
        assert!(Table::new(&counts, &[]).is_err());
        assert!(Table::new(&counts[..15], &[0]).is_err());
        counts[0] = 1;
        assert!(Table::new(&counts, &[0,1]).is_err());
        counts[1] = 2;
        assert!(Table::new(&counts, &[0,1,2]).is_err());
        counts.fill(1);
        counts[15] = 2;
        assert!(Table::new(&counts, &[0; 17]).is_err());
        counts[15] = 1;
        let t = Table::new(&counts, &(1..=16).collect::<Vec<u8>>()).unwrap();
        // 1111 1111 1111 1110 is the last usable 16-bit code.
        let mut r = Reader::new(&[0xff,0,0xfe,0xff,0xd9], 0);
        assert_eq!(r.symbol(&t).unwrap(), 16);
        assert_eq!(r.finish().unwrap(), 3);
        assert!(Reader::new(&[0xff,0,0xff,0], 0).symbol(&t).is_err());
    }

    #[test]
    fn sequential_difference_runs_and_spectral_order() -> R<()> {
        let dc = table(1, &[2]);
        let ac = table(2, &[0x11,0xf0,0]);
        // DC -2, one zero and +1, sixteen zeros, one zero and +1, EOB.
        let mut r = Reader::new(&[0x25,0x37,0xff,0xd9], 0);
        let mut block = [8;64];
        let mut pred = 1;
        r.block(&mut block, Some(&dc), Some(&ac), &mut pred, [0,63,0,0])?;
        assert_eq!(pred, -1);
        let mut expected = [0;64];
        expected[0] = -1;
        expected[8] = 1;
        expected[40] = 1;
        assert_eq!(block, expected);
        assert_eq!(r.finish()?, 2);
        Ok(())
    }

    #[test]
    fn dc_refines_signed_value_without_a_table() -> R<()> {
        let mut block = [0;64];
        let mut pred = 0;
        let mut r = Reader::new(&[0x3f,0xff,0xda], 0);
        r.block(&mut block, Some(&table(1,&[1])), None, &mut pred, [0,0,0,1])?;
        assert_eq!((pred,block[0]), (-1,-2));
        r.finish()?;
        let mut r = Reader::new(&[0xff,0,0xff,0xd9], 0);
        r.block(&mut block, None, None, &mut pred, [0,0,1,0])?;
        assert_eq!((pred,block[0]), (-1,-1));
        assert_eq!(r.finish()?, 2);
        Ok(())
    }

    #[test]
    fn first_ac_band_and_eob_run_end_together() -> R<()> {
        let ac = table(2, &[0x02,0x10]);
        // 00 01 gives -2. 01 1 covers this block and two more.
        let mut r = Reader::new(&[0x17,0xff,0xd9], 0);
        for i in 0..3 {
            let mut block = [0;64];
            block[0] = 17;
            r.block(&mut block, None, Some(&ac), &mut 0, [3,5,0,2])?;
            assert_eq!(block[16], if i == 0 { -8 } else { 0 });
            assert_eq!(block[0], 17);
        }
        assert_eq!(r.finish()?, 1);
        Ok(())
    }

    #[test]
    fn new_sign_precedes_corrections_and_eob_continues_them() -> R<()> {
        let ac = table(2, &[0x11,0x10]);
        // New negative after one zero, two corrections, EOB2, two corrections.
        let mut r = Reader::new(&[0x1a,0xff,0,0xff,0xd9], 0);
        let mut a = [0;64];
        a[1] = 4;
        a[16] = -2;
        a[2] = -6;
        r.block(&mut a, None, Some(&ac), &mut 0, [1,5,1,0])?;
        assert_eq!([a[1],a[8],a[16],a[9],a[2]], [5,0,-3,-1,-7]);
        let mut b = [0;64];
        b[8] = 2;
        r.block(&mut b, None, Some(&ac), &mut 0, [1,5,1,0])?;
        assert_eq!(b[8], 3);
        assert_eq!(r.finish()?, 3);
        Ok(())
    }

    #[test]
    fn refinement_zrl_counts_only_sixteen_zeros() -> R<()> {
        let ac = table(2, &[0xf0,1]);
        // ZRL with one correction. The next symbol inserts +2.
        let mut r = Reader::new(&[0x2f,0xff,0xd9], 0);
        let mut b = [0;64];
        b[1] = -4;
        r.block(&mut b, None, Some(&ac), &mut 0, [1,18,2,1])?;
        assert_eq!(b[1], -6);
        assert_eq!(b[26], 2);
        assert_eq!(r.finish()?, 1);
        Ok(())
    }

    #[test]
    fn padding_stuffing_and_restart_sequence() -> R<()> {
        let t = table(1, &[0]);
        let mut r = Reader::new(&[8,0x3f,0xff,0xff,0xd7,0x3f,0xff,0xff,0xd9], 1);
        for index in 0..2 {
            r.block(&mut [0;64], Some(&t), Some(&t), &mut 0, [0,63,0,0])?;
            if index == 0 { r.restart(7)?; }
        }
        assert_eq!(r.finish()?, 7);
        let mut pad = Reader::new(&[0x3e,0xff,0xd9], 0);
        pad.block(&mut [0;64], Some(&t), Some(&t), &mut 0, [0,63,0,0])?;
        assert!(pad.finish().is_err());
        assert!(Reader::new(&[0xff,0xd0], 0).restart(1).is_err());
        assert!(Reader::new(&[0xff,0xd0], 0).finish().is_err());
        assert!(Reader::new(&[0xff,0], 0).finish().is_err());
        assert!(Reader::new(&[0xff], 0).finish().is_err());
        assert!(Reader::new(&[], usize::MAX).finish().is_err());
        Ok(())
    }

    #[test]
    fn reject_impossible_symbols_runs_and_precision() {
        for (dc, ac, params) in [
            (12,0,[0,63,0,0]), (0,11,[0,63,0,0]), (0,0x10,[0,63,0,0]),
            (0,0xf0,[1,15,0,0]), (0,0xf0,[1,15,1,0]), (0,2,[1,63,1,0]),
            (0,0x21,[62,63,0,0]), (0,1,[1,63,0,10]), (0,0,[1,64,0,0]),
        ] {
            let mut r = Reader::new(&[0,0,0,0xff,0xd9], 0);
            assert!(r.block(&mut [0;64], Some(&table(1,&[dc])), Some(&table(1,&[ac])),
                            &mut 0, params).is_err());
        }
        let mut r = Reader::new(&[0x7f,0xff,0xd9], 0);
        assert!(r.block(&mut [0;64], Some(&table(1,&[1])), None, &mut 1023, [0,0,0,0]).is_err());
        let mut short = Reader::new(&[0xff,0xd9], 0);
        assert!(short.symbol(&table(1,&[0])).is_err());
        let mut run = Reader::new(&[0x3f,0xff,0xd0], 0);
        run.block(&mut [0;64], None, Some(&table(1,&[0x10])), &mut 0, [1,63,0,0]).unwrap();
        assert!(run.restart(0).is_err());
    }
}
