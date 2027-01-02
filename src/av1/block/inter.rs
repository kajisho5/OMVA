//! Inter modes and their probability contexts (§§5.11, 8.3).
use super::*;

impl Info {
    fn pair(self) -> bool { self.refs[1] > 0 }
    fn backward(self) -> bool { self.refs[0] >= 5 }
    fn same(self) -> bool { self.backward() == (self.refs[1] >= 5) }
}

fn pair_context(a: Option<Info>, l: Option<Info>) -> usize {
    match (a,l) {
        (Some(u),Some(v)) if u.pair() && v.pair() => 4,
        (Some(u),Some(v)) if u.pair() => 2+(v.backward() || !v.inter) as usize,
        (Some(u),Some(v)) if v.pair() => 2+(u.backward() || !u.inter) as usize,
        (Some(u),Some(v)) => (u.backward() != v.backward()) as usize,
        (Some(u),_) | (_,Some(u)) => if u.pair() { 3 } else { u.backward() as usize },
        _ => 1,
    }
}

fn type_context(a: Option<Info>, l: Option<Info>) -> usize {
    match (a,l) {
        (Some(u),Some(v)) if u.inter && v.inter => {
            let same = (u.backward() == v.backward()) as usize;
            match (u.pair(),v.pair()) {
                (false,false) => 1+2*same,
                (true,false) => if u.same() { 3+same } else { 1 },
                (false,true) => if v.same() { 3+same } else { 1 },
                _ if u.same() && v.same() => 3+same,
                _ => 2*(u.same() || v.same()) as usize,
            }
        }
        (Some(u),Some(v)) if u.pair() || v.pair() => 1+2*(if u.pair() { u } else { v }).same() as usize,
        (Some(u),None) | (None,Some(u)) if u.pair() => 4*u.same() as usize,
        _ => 2,
    }
}

impl<T: Sample> Tile<'_, T> {
    fn references(&mut self, b: &Block, a: Option<Info>, l: Option<Info>) -> R<[u8;2]> {
        let p = &self.h.params;
        if let Some(pair) = p.skip.filter(|_| b.skip_mode) { return Ok(pair.map(|i| (i+1) as u8)); }
        let f = p.features[b.segment];
        if let Some(id) = f[5] { return Ok([id as u8,0]); }
        if f[6].is_some() || f[7].is_some() { return Ok([1,0]); }
        let mut n = [0i32;8];
        for v in [a,l].into_iter().flatten() {
            for r in v.refs { n[r as usize] += 1; }
        }
        let ctx = |x: i32,y: i32| (1+(x-y).signum()) as usize;
        let fwd = ctx(n[1]+n[2]+n[3]+n[4],n[5]+n[6]+n[7]);
        let early = ctx(n[1]+n[2],n[3]+n[4]);
        let late = ctx(n[5]+n[6],n[7]);
        let near = ctx(n[1],n[2]);
        let far = ctx(n[3],n[4]);
        let back = ctx(n[5],n[6]);
        let (c,r) = (&mut self.c,&mut self.r);
        let pair = p.select_ref && b.w().min(b.h()) >= 8 && r.read(&mut c.comp_mode[pair_context(a,l)])? != 0;
        if !pair {
            let one = &mut c.single_ref;
            let id = if r.read(&mut one[fwd][0])? != 0 {
                if r.read(&mut one[late][1])? != 0 { 7 } else { 5+r.read(&mut one[back][5])? }
            } else if r.read(&mut one[early][2])? != 0 { 3+r.read(&mut one[far][4])? }
            else { 1+r.read(&mut one[near][3])? };
            return Ok([id as u8,0]);
        }
        if r.read(&mut c.comp_ref_type[type_context(a,l)])? == 0 {
            let u = &mut c.uni_comp_ref;
            if r.read(&mut u[fwd][0])? != 0 { return Ok([5,7]); }
            let id = if r.read(&mut u[ctx(n[2],n[3]+n[4])][1])? == 0 { 2 } else { 3+r.read(&mut u[far][2])? };
            return Ok([1,id as u8]);
        }
        let first = if r.read(&mut c.comp_ref[early][0])? == 0 { 1+r.read(&mut c.comp_ref[near][1])? }
            else { 3+r.read(&mut c.comp_ref[far][2])? };
        let second = if r.read(&mut c.comp_bwd_ref[late][0])? == 0 { 5+r.read(&mut c.comp_bwd_ref[back][1])? }
            else { 7 };
        Ok([first as u8,second as u8])
    }

    fn mix(&mut self, b: &mut Block, a: Option<Info>, l: Option<Info>) -> R<()> {
        // 0 distance, 1 average, 2 wedge, 3 difference, 4 intra.
        b.mix = 1;
        if b.skip_mode { return Ok(()); }
        let (c,r) = (&mut self.c,&mut self.r);
        if b.refs[1] == 0 {
            if self.s.inter_intra && (3..=9).contains(&b.size) {
                let ctx = SIZE_GROUP[b.size]-1;
                if r.read(&mut c.inter_intra[ctx])? != 0 {
                    b.ii = Some(r.read(&mut c.inter_intra_mode[ctx])?);
                    b.mix = 4;
                    if r.read(&mut c.wedge_inter_intra[b.size])? != 0 {
                        b.wedge = Some(r.read(&mut c.wedge_index[b.size])?);
                    }
                }
            }
            return Ok(());
        }
        let mut group = 0;
        let dist = b.refs.map(|r| self.s.distance(self.h.hints[r as usize-1],self.h.hint).abs());
        let mut index = 3*(dist[0] == dist[1]) as usize;
        for v in [a,l].into_iter().flatten() {
            if v.pair() {
                group += (v.mix >= 2) as usize;
                index += (v.mix != 0) as usize;
            } else if v.refs[0] == 7 { group += 3; index += 1; }
        }
        if self.s.masked && r.read(&mut c.comp_group_idx[group.min(5)])? != 0 {
            if WEDGE_BITS[b.size] != 0 && r.read(&mut c.compound_type[b.size])? == 0 {
                b.wedge = Some(r.read(&mut c.wedge_index[b.size])?);
                b.mix = 2;
            } else { b.mix = 3; }
            b.invert = r.bit()?;
        } else if self.s.joint { b.mix = r.read(&mut c.compound_idx[index])? as u8; }
        Ok(())
    }

    pub(super) fn inter_mode(&mut self, b: &mut Block, a: Option<Info>, l: Option<Info>) -> R<()> {
        b.refs = self.references(b,a,l)?;
        self.assign(b)?;
        self.mix(b,a,l)?;
        self.motion_mode(b)?;
        if self.h.interpolation != 4 {
            b.filters.fill(self.h.interpolation as u8);
        } else if !b.skip_mode && b.motion != 2 {
            let pair = b.refs[1] != 0;
            if matches!(b.mode[0],16|24) && b.w().min(b.h()) >= 8 &&
                !b.refs.iter().any(|&r| r > 0 && self.h.params.types[r as usize-1] == 1) { return Ok(()); }
            for dir in 0..=self.s.dual as usize {
                let kind = |v: Option<Info>| v.filter(|n| n.refs.contains(&b.refs[0])).map_or(3,|n| n.filters[dir]);
                let (u,v) = (kind(a),kind(l));
                let ctx = if u == v || v == 3 { u } else if u == 3 { v } else { 3 };
                b.filters[dir] = self.r.read(&mut self.c.interp_filter[dir*8+4*pair as usize+ctx as usize])? as u8;
            }
            if !self.s.dual { b.filters[1] = b.filters[0]; }
        }
        Ok(())
    }
}

impl<T: Sample> Tile<'_, T> {
    fn warp_samples(&self, b: &mut Block) {
        let (w,h) = (b.w(),b.h());
        let mut corner = true;
        let mut right = true;
        let mut count = 0;
        let mut fallback = None;
        let mut sample = |x: usize,y: usize| {
            if count == 8 { return; }
            let v = self.frame.info(x,y);
            if v.refs != b.refs || v.inter_intra { return; }
            let (cw,ch) = (4*NUM_4X4_BLOCKS_WIDE[v.size as usize],4*NUM_4X4_BLOCKS_HIGH[v.size as usize]);
            let u = 8*((x & !(cw-1))+cw/2-1) as i32;
            let t = 8*((y & !(ch-1))+ch/2-1) as i32;
            let mv = v.mv[0];
            let cand = [t,u,t+mv[0],u+mv[1]];
            count += 1;
            fallback.get_or_insert(cand);
            if (mv[0]-b.mv[0][0]).abs()+(mv[1]-b.mv[0][1]).abs() <= w.max(h).clamp(16,112) as i32 {
                b.samples.push(cand);
            }
        };
        if b.y > self.top {
            let mut i = 0;
            while i < w.min(self.right-b.x) {
                let n = 4*NUM_4X4_BLOCKS_WIDE[self.frame.info(b.x+i,b.y-1).size as usize];
                if i == 0 && n >= w {
                    corner = b.x%n == 0;
                    right = n-b.x%n <= w;
                }
                sample(b.x+i,b.y-1);
                i += n;
            }
        }
        if b.x > self.left {
            let mut i = 0;
            while i < h.min(self.bottom-b.y) {
                let n = 4*NUM_4X4_BLOCKS_HIGH[self.frame.info(b.x-1,b.y+i).size as usize];
                if i == 0 && n >= h { corner &= b.y%n == 0; }
                sample(b.x-1,b.y+i);
                i += n;
            }
        }
        if corner && b.x > self.left && b.y > self.top { sample(b.x-1,b.y-1); }
        if right && w.max(h) <= 64 && b.y > self.top && b.x+w < self.right { sample(b.x+w,b.y-1); }
        if b.samples.is_empty() { b.samples.extend(fallback); }
    }

    fn motion_mode(&mut self, b: &mut Block) -> R<()> {
        if !self.h.motion_switch || b.w().min(b.h()) < 8 || b.refs[1] != 0 || b.ii.is_some() { return Ok(()); }
        let i = b.refs[0] as usize-1;
        if !self.h.integer && b.mode[0] == 16 && self.h.params.types[i] > 1 { return Ok(()); }
        let above = b.y > self.top && (b.x..(b.x+b.w()).min(self.right)).step_by(8)
            .any(|x| self.frame.info(x|4,b.y-1).inter);
        let left = b.x > self.left && (b.y..(b.y+b.h()).min(self.bottom)).step_by(8)
            .any(|y| self.frame.info(b.x-1,y|4).inter);
        if !above && !left { return Ok(()); }
        let src = &self.slots.get(self.h.refs[i])?.h;
        if self.h.params.warp && !self.h.integer && src.up == self.h.width && src.height == self.h.height {
            self.warp_samples(b);
        }
        b.motion = if b.samples.is_empty() { self.r.read(&mut self.c.use_obmc[b.size])? }
            else { self.r.read(&mut self.c.motion_mode[b.size])? };
        Ok(())
    }
}
