//! Palette colour cache and diagonal token scan (§5.11).

use super::*;

impl<T: Sample> Tile<'_, T> {
    fn cached(&self, x: usize, y: usize, p: usize) -> &[u16] {
        let id = self.frame.info(x,y).palette;
        if id == 0 { &[] } else { &self.frame.colors[id as usize-1][p] }
    }

    fn colors(&mut self, b: &Block, p: usize, n: usize) -> R<Vec<u16>> {
        let mut cache = Vec::new();
        if b.y%64 != 0 { cache.extend_from_slice(self.cached(b.x,b.y-1,p)); }
        if b.x > self.left { cache.extend_from_slice(self.cached(b.x-1,b.y,p)); }
        cache.sort_unstable();
        cache.dedup();
        let depth = self.s.format.depth;
        let mut colors = Vec::new();
        for v in cache {
            if self.r.bit()? { colors.push(v); }
            if colors.len() == n { break; }
        }
        if colors.len() < n {
            let mut v = self.r.literal(depth)?;
            colors.push(v as u16);
            if colors.len() < n {
                let mut bits = depth-3+self.r.literal(2)?;
                let inc = (p == 0) as u32;
                while colors.len() < n {
                    v = (v+self.r.literal(bits)?+inc).min((1 << depth)-1);
                    colors.push(v as u16);
                    let remaining = (1 << depth)-v-inc;
                    bits = bits.min(remaining.next_power_of_two().ilog2());
                }
            }
            colors.sort_unstable();
        }
        Ok(colors)
    }

    pub(super) fn palette(&mut self, b: &mut Block) -> R<()> {
        let k = MI_WIDTH_LOG2[b.size]+MI_HEIGHT_LOG2[b.size]-2;
        if b.mode[0] == 0 {
            let above = b.y > self.top && !self.cached(b.x,b.y-1,0).is_empty();
            let left = b.x > self.left && !self.cached(b.x-1,b.y,0).is_empty();
            if self.r.read(&mut self.c.palette_y_mode[k][above as usize+left as usize])? != 0 {
                let n = 2+self.r.read(&mut self.c.palette_y_size[k])?;
                b.colors[0] = self.colors(b,0,n)?;
            }
        }
        let ctx = (!b.colors[0].is_empty()) as usize;
        if b.chroma && b.mode[1] == 0 && self.r.read(&mut self.c.palette_uv_mode[ctx])? != 0 {
            let n = 2+self.r.read(&mut self.c.palette_uv_size[k])?;
            b.colors[1] = self.colors(b,1,n)?;
            let depth = self.s.format.depth;
            let delta = self.r.bit()?;
            let bits = if delta { depth-4+self.r.literal(2)? } else { depth };
            let mut v = self.r.literal(depth)? as i32;
            b.colors[2].push(v as u16);
            for _ in 1..n {
                let d = self.r.literal(bits)? as i32;
                v = if !delta { d } else {
                    let sign = if d > 0 && self.r.bit()? { -1 } else { 1 };
                    (v+sign*d) & ((1 << depth)-1)
                };
                b.colors[2].push(v as u16);
            }
        }
        Ok(())
    }

    pub(super) fn tokens(&mut self, b: &mut Block) -> R<()> {
        for p in 0..2 {
            let n = b.colors[p].len();
            if n == 0 { continue; }
            let plane = &self.frame.planes[p];
            let (w,h) = b.dimensions(plane);
            let cols = w.min(((self.right-b.x) >> plane.sx).max(4));
            let rows = h.min(((self.bottom-b.y) >> plane.sy).max(4));
            let mut map = vec![0;w*h];
            let bits = n.ilog2();
            let m = (2 << bits)-n;
            let v = self.r.literal(bits)? as usize;
            map[0] = if v < m { v } else { 2*v-m+self.r.bit()? as usize };
            for d in 1..cols+rows-1 {
                for x in (d.saturating_sub(rows-1)..=d.min(cols-1)).rev() {
                    let y = d-x;
                    let i = y*w+x;
                    let mut scores = [0usize;8];
                    if x != 0 { scores[map[i-1]] += 2; }
                    if y != 0 { scores[map[i-w]] += 2; }
                    if x != 0 && y != 0 { scores[map[i-w-1]] += 1; }
                    let mut order = [0,1,2,3,4,5,6,7];
                    order[..n].sort_by_key(|&k| 5-scores[k]);
                    let hash = (0..3).map(|j| scores[order[j]]*PALETTE_COLOR_HASH_MULTIPLIERS[j]).sum::<usize>();
                    let ctx = PALETTE_COLOR_CONTEXT[hash] as usize;
                    let c = &mut self.c;
                    let cdf: &mut [u16] = match (p,n) {
                        (0,2) => &mut c.palette_size_2_y_color[ctx],
                        (0,3) => &mut c.palette_size_3_y_color[ctx],
                        (0,4) => &mut c.palette_size_4_y_color[ctx],
                        (0,5) => &mut c.palette_size_5_y_color[ctx],
                        (0,6) => &mut c.palette_size_6_y_color[ctx],
                        (0,7) => &mut c.palette_size_7_y_color[ctx],
                        (0,8) => &mut c.palette_size_8_y_color[ctx],
                        (1,2) => &mut c.palette_size_2_uv_color[ctx],
                        (1,3) => &mut c.palette_size_3_uv_color[ctx],
                        (1,4) => &mut c.palette_size_4_uv_color[ctx],
                        (1,5) => &mut c.palette_size_5_uv_color[ctx],
                        (1,6) => &mut c.palette_size_6_uv_color[ctx],
                        (1,7) => &mut c.palette_size_7_uv_color[ctx],
                        (1,8) => &mut c.palette_size_8_uv_color[ctx],
                        _ => return Err(invalid("invalid AV1 palette size")),
                    };
                    map[i] = order[self.r.read(cdf)?];
                }
            }
            for y in 0..h {
                for x in 0..w { map[y*w+x] = map[y.min(rows-1)*w+x.min(cols-1)]; }
            }
            b.maps[p] = map;
        }
        Ok(())
    }
}
