//! Segmentation, skip, per-superblock deltas and intra modes.

use super::*;

fn delta(r: &mut Symbols, cdf: &mut [u16]) -> R<i32> {
    let mut mag = r.read(cdf)? as i32;
    if mag == 3 {
        let n = r.literal(3)?+1;
        mag = (1 << n)+1+r.literal(n)? as i32;
    }
    Ok(if mag != 0 && r.bit()? { -mag } else { mag })
}

fn deinterleave(code: usize, pred: usize, last: usize) -> R<usize> {
    require(code <= last && pred <= last,"invalid AV1 segment ID")?;
    if code > 2*pred.min(last-pred) {
        return Ok(if 2*pred <= last { code } else { last-code });
    }
    Ok(if code & 1 == 1 { pred+code.div_ceil(2) } else { pred-code/2 })
}

impl<T: Sample> Tile<'_, T> {
    fn segment(&mut self, b: &mut Block, a: Option<Info>, l: Option<Info>) -> R<usize> {
        let p = &self.h.params;
        if !self.h.intra() {
            if p.temporal && !b.skip {
                let ctx = a.is_some_and(|v| v.predicted) as usize+l.is_some_and(|v| v.predicted) as usize;
                b.predicted = self.r.read(&mut self.c.segment_id_predicted[ctx])? != 0;
            }
            if b.predicted || !p.update_map {
                let Some(id) = self.h.primary else { return Ok(0); };
                let prev = self.slots.get(id)?;
                if prev.segments.is_empty() || prev.h.width.div_ceil(8) != self.h.width.div_ceil(8) ||
                    prev.h.height.div_ceil(8) != self.h.height.div_ceil(8) { return Ok(0); }
                let mut seg = 7;
                for j in (b.y..(b.y+b.h()).min(self.bottom)).step_by(4) {
                    for i in (b.x..(b.x+b.w()).min(self.right)).step_by(4) {
                        seg = seg.min(prev.segments[j/4*prev.stride+i/4]);
                    }
                }
                return Ok(seg as usize);
            }
        }
        let (ctx,pred) = match (a,l) {
            (Some(a),Some(l)) => {
                let d = self.frame.info(b.x-1,b.y-1).segment;
                let (a,l) = (a.segment,l.segment);
                let ctx = if a == l && l == d { 2 } else { (d == a || d == l || a == l) as usize };
                (ctx,if d == a { a } else { l })
            }
            (Some(n),None) | (None,Some(n)) => (0,n.segment),
            _ => (0,0),
        };
        if b.skip { return Ok(pred as usize); }
        deinterleave(self.r.read(&mut self.c.segment_id[ctx])?,pred as usize,self.h.params.last)
    }

    fn updates(&mut self, b: &Block) -> R<()> {
        let p = &self.h.params;
        let stride = self.frame.stride/64;
        let start = (b.y-self.frame.top)/64*stride+b.x/64;
        if !b.skip && self.frame.cdef[start].is_none() {
            let v = self.r.literal(p.cdef_bits)? as u8;
            for j in 0..b.h().div_ceil(64) {
                for i in 0..b.w().div_ceil(64) { self.frame.cdef[start+j*stride+i] = Some(v); }
            }
        }
        if !std::mem::take(&mut self.deltas) || (b.skip && b.w() == self.s.sb as usize && b.w() == b.h()) {
            return Ok(());
        }
        if let Some(shift) = p.delta_q {
            self.q = (self.q+(delta(&mut self.r,&mut self.c.delta_q)? << shift)).clamp(1,255);
        }
        if let Some(shift) = p.delta_lf {
            let n = if !p.multi { 1 } else if self.s.format.mono { 2 } else { 4 };
            for i in 0..n {
                let cdf = if p.multi { &mut self.c.delta_lf_multi[i] } else { &mut self.c.delta_lf };
                self.lf[i] = (self.lf[i]+(delta(&mut self.r,cdf)? << shift)).clamp(-63,63);
            }
        }
        Ok(())
    }

    fn tx_size(&mut self, b: &Block, a: Option<Info>, l: Option<Info>) -> R<usize> {
        if b.lossless { return Ok(0); }
        let mut tx = MAX_TX_SIZE_RECT[b.size];
        if !self.h.params.select_tx || b.size == 0 { return Ok(tx); }
        let plane = &self.frame.planes[0];
        let aw = a.map_or(0,|v| if v.inter { NUM_4X4_BLOCKS_WIDE[v.size as usize]*4 }
            else { TX_WIDTH[plane.cell(b.x,b.y-1).tx as usize] });
        let lh = l.map_or(0,|v| if v.inter { NUM_4X4_BLOCKS_HIGH[v.size as usize]*4 }
            else { TX_HEIGHT[plane.cell(b.x-1,b.y).tx as usize] });
        let ctx = (aw >= TX_WIDTH[tx]) as usize+(lh >= TX_HEIGHT[tx]) as usize;
        let cdf: &mut [u16] = match TX_SIZE_SQR_UP[tx] {
            1 => &mut self.c.tx_8x8[ctx],
            2 => &mut self.c.tx_16x16[ctx],
            3 => &mut self.c.tx_32x32[ctx],
            _ => &mut self.c.tx_64x64[ctx],
        };
        for _ in 0..self.r.read(cdf)? { tx = SPLIT_TX_SIZE[tx]; }
        Ok(tx)
    }

    fn angle(&mut self, b: &Block, plane: usize) -> R<i32> {
        let m = b.mode[plane];
        if b.size < 3 || !(1..=8).contains(&m) { return Ok(0); }
        Ok(self.r.read(&mut self.c.angle_delta[m-1])? as i32-3)
    }

    fn intra_modes(&mut self, b: &mut Block) -> R<()> {
        b.angle[0] = self.angle(b,0)?;
        if b.chroma {
            let allow = if b.lossless { b.dimensions(&self.frame.planes[1]) == (4,4) }
                else { b.w().max(b.h()) <= 32 };
            let cdf: &mut [u16] = if allow { &mut self.c.uv_mode_cfl_allowed[b.mode[0]] }
                else { &mut self.c.uv_mode_cfl_not_allowed[b.mode[0]] };
            b.mode[1] = self.r.read(cdf)?;
            if b.mode[1] == 13 {
                let signs = self.r.read(&mut self.c.cfl_sign)?+1;
                let sign = [signs/3,signs%3];
                for i in 0..2 {
                    if sign[i] != 0 {
                        let ctx = (sign[i]-1)*3+sign[1-i];
                        let a = 1+self.r.read(&mut self.c.cfl_alpha[ctx])? as i32;
                        b.alpha[i] = if sign[i] == 1 { -a } else { a };
                    }
                }
            }
            b.angle[1] = self.angle(b,1)?;
        }
        if b.size >= 3 && b.w().max(b.h()) <= 64 && self.h.screen { self.palette(b)?; }
        if self.s.filter_intra && b.mode[0] == 0 && b.colors[0].is_empty() && b.w().max(b.h()) <= 32 &&
            self.r.read(&mut self.c.filter_intra[b.size])? != 0 {
            b.filter = Some(self.r.read(&mut self.c.filter_intra_mode)?);
        }
        self.tokens(b)
    }

    fn split(&mut self, b: &mut Block, x: usize, y: usize, tx: usize, depth: usize) -> R<()> {
        if x >= self.right || y >= self.bottom { return Ok(()); }
        let (w,h) = (TX_WIDTH[tx],TX_HEIGHT[tx]);
        if tx != 0 && depth < 2 {
            let plane = &self.frame.planes[0];
            let above = if y == self.top { 64 } else {
                let a = self.frame.info(x,y-1);
                if y == b.y && a.skip && a.inter { NUM_4X4_BLOCKS_WIDE[a.size as usize]*4 }
                else { TX_WIDTH[plane.cell(x,y-1).tx as usize] }
            };
            let left = if x == self.left { 64 } else {
                let l = self.frame.info(x-1,y);
                if x == b.x && l.skip && l.inter { NUM_4X4_BLOCKS_HIGH[l.size as usize]*4 }
                else { TX_HEIGHT[plane.cell(x-1,y).tx as usize] }
            };
            let max = TX_SIZE_SQR_UP[b.tx];
            let ctx = 6*(4-max)+3*(max != TX_SIZE_SQR_UP[tx]) as usize+(above < w) as usize+(left < h) as usize;
            if self.r.read(&mut self.c.txfm_split[ctx])? != 0 {
                let sub = SPLIT_TX_SIZE[tx];
                for j in (y..y+h).step_by(TX_HEIGHT[sub]) {
                    for i in (x..x+w).step_by(TX_WIDTH[sub]) { self.split(b,i,j,sub,depth+1)?; }
                }
                return Ok(());
            }
        }
        self.frame.planes[0].set(x,y,tx,Context { tx:tx as u8,..Context::default() });
        b.splits.push((x,y,tx));
        Ok(())
    }

    fn inter_tx(&mut self, b: &mut Block) -> R<()> {
        if b.lossless { return Ok(()); }
        b.tx = MAX_TX_SIZE_RECT[b.size];
        if !b.skip && b.size != 0 && self.h.params.select_tx {
            for y in (b.y..b.y+b.h()).step_by(TX_HEIGHT[b.tx]) {
                for x in (b.x..b.x+b.w()).step_by(TX_WIDTH[b.tx]) { self.split(b,x,y,b.tx,0)?; }
            }
        }
        Ok(())
    }

    pub(super) fn mode(&mut self, b: &mut Block) -> R<()> {
        let a = (b.y > self.top).then(|| self.frame.info(b.x,b.y-1));
        let l = (b.x > self.left).then(|| self.frame.info(b.x-1,b.y));
        let p = &self.h.params;
        if p.pre_skip { b.segment = self.segment(b,a,l)?; }
        let ctx = a.is_some_and(|i| i.skip) as usize+l.is_some_and(|i| i.skip) as usize;
        if p.skip.is_some() && b.w().min(b.h()) >= 8 && p.features[b.segment][5..].iter().all(Option::is_none) {
            let i = a.is_some_and(|v| v.skip_mode) as usize+l.is_some_and(|v| v.skip_mode) as usize;
            b.skip_mode = self.r.read(&mut self.c.skip_mode[i])? != 0;
        }
        b.skip = b.skip_mode || p.features[b.segment][6].is_some() || self.r.read(&mut self.c.skip[ctx])? != 0;
        if p.enabled && !p.pre_skip { b.segment = self.segment(b,a,l)?; }
        b.lossless = p.lossless[b.segment];
        self.updates(b)?;
        if !self.h.intra() {
            let f = p.features[b.segment];
            let ctx = match (a,l) {
                (Some(u),Some(v)) if !u.inter && !v.inter => 3,
                (Some(u),Some(v)) => (!u.inter || !v.inter) as usize,
                (Some(u),_) | (_,Some(u)) => 2*(!u.inter as usize),
                _ => 0,
            };
            b.inter = if b.skip_mode { true } else if let Some(r) = f[5] { r != 0 }
                else { f[7].is_some() || self.r.read(&mut self.c.is_inter[ctx])? != 0 };
            if b.inter {
                self.inter_mode(b,a,l)?;
                self.inter_tx(b)?;
                return self.compensate(b);
            }
            b.mode[0] = self.r.read(&mut self.c.y_mode[SIZE_GROUP[b.size]])?;
            self.intra_modes(b)?;
            b.tx = self.tx_size(b,a,l)?;
            return Ok(());
        }
        if self.h.intrabc && self.r.read(&mut self.c.intrabc)? != 0 {
            self.copy_block(b)?;
            return self.inter_tx(b);
        }
        let mode = |v: Option<Info>| [0,1,2,3,4,4,4,4,3,0,1,2,0][v.map_or(0,|m| m.mode[0] as usize)];
        b.mode[0] = self.r.read(&mut self.c.intra_frame_y_mode[mode(a)][mode(l)])?;
        self.intra_modes(b)?;
        b.tx = self.tx_size(b,a,l)?;
        Ok(())
    }
}

#[test]
fn segment_permutations() {
    for last in 0..8 {
        for pred in 0..=last {
            let mut ids: Vec<_> = (0..=last).map(|code| deinterleave(code,pred,last).unwrap()).collect();
            assert_eq!(ids[0],pred);
            ids.sort_unstable();
            assert_eq!(ids,(0..=last).collect::<Vec<_>>());
        }
        assert!(deinterleave(last+1,0,last).is_err());
    }
}
