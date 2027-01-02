//! Coefficient syntax (§5.11) and its probability contexts (§8.3).

use super::*;

fn scan(tx: usize, class: usize) -> R<&'static [usize]> {
    let order: &[usize] = match (ADJUSTED_TX_SIZE[tx],class) {
        (0,0) => &DEFAULT_SCAN_4X4,
        (0,1) => &MCOL_SCAN_4X4,
        (0,2) => &MROW_SCAN_4X4,
        (1,0) => &DEFAULT_SCAN_8X8,
        (1,1) => &MCOL_SCAN_8X8,
        (1,2) => &MROW_SCAN_8X8,
        (2,0) => &DEFAULT_SCAN_16X16,
        (2,1) => &MCOL_SCAN_16X16,
        (2,2) => &MROW_SCAN_16X16,
        (3,0) => &DEFAULT_SCAN_32X32,
        (5,0) => &DEFAULT_SCAN_4X8,
        (5,1) => &MCOL_SCAN_4X8,
        (5,2) => &MROW_SCAN_4X8,
        (6,0) => &DEFAULT_SCAN_8X4,
        (6,1) => &MCOL_SCAN_8X4,
        (6,2) => &MROW_SCAN_8X4,
        (7,0) => &DEFAULT_SCAN_8X16,
        (7,1) => &MCOL_SCAN_8X16,
        (7,2) => &MROW_SCAN_8X16,
        (8,0) => &DEFAULT_SCAN_16X8,
        (8,1) => &MCOL_SCAN_16X8,
        (8,2) => &MROW_SCAN_16X8,
        (9,0) => &DEFAULT_SCAN_16X32,
        (10,0) => &DEFAULT_SCAN_32X16,
        (13,0) => &DEFAULT_SCAN_4X16,
        (13,1) => &MCOL_SCAN_4X16,
        (13,2) => &MROW_SCAN_4X16,
        (14,0) => &DEFAULT_SCAN_16X4,
        (14,1) => &MCOL_SCAN_16X4,
        (14,2) => &MROW_SCAN_16X4,
        (15,0) => &DEFAULT_SCAN_8X32,
        (16,0) => &DEFAULT_SCAN_32X8,
        _ => return Err(invalid("invalid AV1 coefficient scan")),
    };
    Ok(order)
}

// Each referenced level is at most four places below or to the
// right. A zero border represents all positions outside the transform.
const STRIDE: usize = 36;
fn base_context(levels: &[u8], x: usize, y: usize, tx: usize, class: usize, large: bool) -> usize {
    let base = y*STRIDE+x;
    let pos = x|y;
    let count = if large { 3 } else { 5 };
    let mut mag = 0usize;
    for &[dy,dx] in &SIG_REF_DIFF_OFFSET[class][..count] {
        mag += levels[base+dy*STRIDE+dx].min(if large {15} else {3}) as usize;
    }
    if large {
        let near = match class { 0 => x < 2 && y < 2, 1 => x == 0, _ => y == 0 };
        return mag.div_ceil(2).min(6) + if pos == 0 { 0 } else if near { 7 } else { 14 };
    }
    let ctx = mag.div_ceil(2).min(4);
    if class != 0 { return ctx + 26 + 5*(if class == 1 { x } else { y }).min(2); }
    if pos == 0 { return 0; }
    // Coeff_Base_Ctx_Offset uses the original shape, even when a 64
    // point dimension carries only 32 coefficients.
    let offset = if TX_WIDTH[tx] < TX_HEIGHT[tx] && y < 2 { 11 }
        else if TX_HEIGHT[tx] < TX_WIDTH[tx] && x < 2 { 16 }
        else if x+y == 1 { 1 } else if x+y < 4 { 6 } else { 21 };
    ctx+offset
}

#[derive(Default,Copy,Clone)]
pub(super) struct Context {
    pub dc: i8,
    pub level: u8,
    pub tx: u8,
    pub kind: u8,
    pub ready: bool,
}

impl<T: Sample> Tile<'_, T> {
    fn contexts(&self, block: &Block, p: usize, x: usize, y: usize, tx: usize) -> (usize,usize) {
        let plane = &self.frame.planes[p];
        let (w,h) = (TX_WIDTH[tx],TX_HEIGHT[tx]);
        let (bw,bh) = block.dimensions(plane);
        let mut sign = 0;
        let mut magnitude = |c: Context| {
            sign += c.dc as i32;
            (c.level as usize).max((p != 0 && c.dc != 0) as usize)
        };
        let mut a = 0;
        let mut l = 0;
        if y > self.top >> plane.sy {
            for i in (x..(x+w).min(plane.w)).step_by(4) { a = a.max(magnitude(plane.cell(i,y-1))); }
        }
        if x > self.left >> plane.sx {
            for j in (y..(y+h).min(plane.h)).step_by(4) { l = l.max(magnitude(plane.cell(x-1,j))); }
        }
        let skip = if p != 0 { 7+(a != 0) as usize+(l != 0) as usize+3*(bw*bh > w*h) as usize }
            else if (bw,bh) == (w,h) { 0 }
            else if a.max(l) == 0 { 1 }
            else if a.min(l) == 0 { 2+(a.max(l) > 3) as usize }
            else { 4+(a.max(l) > 3) as usize+(a.min(l) > 3) as usize };
        (skip,if sign == 0 { 0 } else if sign < 0 { 1 } else { 2 })
    }

    fn transform_type(&mut self, b: &Block, p: usize, tx: usize, x: usize, y: usize) -> R<usize> {
        let square = TX_SIZE_SQR[tx];
        let max = TX_SIZE_SQR_UP[tx];
        let params = &self.h.params;
        if b.lossless || max > 3 { return Ok(0); }
        if b.inter {
            let set: &[usize] = if max == 3 || params.reduced_tx { &[9,0] }
                else if square == 2 { &[9,10,11,0,1,2,4,5,3,6,7,8] }
                else { &[9,10,11,12,13,14,15,0,1,2,4,5,3,6,7,8] };
            if p != 0 {
                let plane = &self.frame.planes[p];
                let k = self.frame.planes[0].cell(b.x.max(x << plane.sx),b.y.max(y << plane.sy)).kind as usize;
                return Ok(if set.contains(&k) { k } else { 0 });
            }
            if params.index(b.segment,params.q) == 0 { return Ok(0); }
            let cdf: &mut [u16] = match set.len() {
                2 => &mut self.c.inter_tx_type_set3[square],
                12 => &mut self.c.inter_tx_type_set2,
                _ => &mut self.c.inter_tx_type_set1[square],
            };
            return Ok(set[self.r.read(cdf)?]);
        }
        if max == 3 { return Ok(0); }
        if p != 0 { return Ok(MODE_TO_TXFM[b.mode[1]]); }
        if params.index(b.segment,params.q) == 0 { return Ok(0); }
        let mode = b.filter.map_or(b.mode[0],|f| [0,1,2,6,0][f]);
        Ok(if params.reduced_tx || square == 2 {
            [9,0,3,1,2][self.r.read(&mut self.c.intra_tx_type_set2[square][mode])?]
        } else {
            [9,0,10,11,3,1,2][self.r.read(&mut self.c.intra_tx_type_set1[square][mode])?]
        })
    }

    fn eob(&mut self, n: usize, tx_ctx: usize, plane: usize, class: usize) -> R<usize> {
        let c = &mut self.c;
        let i = (class != 0) as usize;
        let cdf: &mut [u16] = match n {
            16 => &mut c.eob_pt_16[plane][i],
            32 => &mut c.eob_pt_32[plane][i],
            64 => &mut c.eob_pt_64[plane][i],
            128 => &mut c.eob_pt_128[plane][i],
            256 => &mut c.eob_pt_256[plane][i],
            512 => &mut c.eob_pt_512[plane],
            _ => &mut c.eob_pt_1024[plane],
        };
        let group = self.r.read(cdf)?;
        if group < 2 { return Ok(group+1); }
        let high = self.r.read(&mut c.eob_extra[tx_ctx][plane][group-2])?;
        Ok(1+((2+high) << (group-2))+self.r.literal((group-2) as u32)? as usize)
    }

    pub(super) fn coefficients(&mut self, block: &Block, p: usize, x: usize, y: usize, tx: usize) -> R<Context> {
        let mut cell = Context { tx:tx as u8, ready:true, ..Context::default() };
        if block.skip { return Ok(cell); }
        let (skip,dc) = self.contexts(block,p,x,y,tx);
        let ctx = (TX_SIZE_SQR[tx]+TX_SIZE_SQR_UP[tx]+1)/2;
        if self.r.read(&mut self.c.txb_skip[ctx][skip])? != 0 { return Ok(cell); }
        let kind = self.transform_type(block,p,tx,x,y)?;
        cell.kind = kind as u8;
        let class = if kind < 10 { 0 } else if kind%2 == 1 { 1 } else { 2 };
        let order = scan(tx,class)?;
        let pt = (p != 0) as usize;
        let n = order.len();
        let eob = self.eob(n,ctx,pt,class)?;
        let shift = TX_WIDTH_LOG2[ADJUSTED_TX_SIZE[tx]];
        debug_assert_eq!(n,1 << (shift+TX_HEIGHT_LOG2[ADJUSTED_TX_SIZE[tx]]));
        let col = (1<<shift)-1;
        let mut levels = [0u8;STRIDE*STRIDE];
        let coeff = &mut self.coeffs[..if eob==1 {1} else {n}];
        coeff.fill(0);
        for i in (0..eob).rev() {
            let pos = order[i];
            let (cx,cy) = (pos&col,pos>>shift);
            let mut level = if i == eob-1 {
                let k = if i == 0 { 0 } else if i <= n/8 { 1 } else if i <= n/4 { 2 } else { 3 };
                1+self.r.read(&mut self.c.coeff_base_eob[ctx][pt][k])?
            } else {
                let k = base_context(&levels,cx,cy,tx,class,false);
                self.r.read(&mut self.c.coeff_base[ctx][pt][k])?
            };
            if level > 2 {
                let k = base_context(&levels,cx,cy,tx,class,true);
                for _ in 0..4 {
                    let extra = self.r.read(&mut self.c.coeff_br[ctx.min(3)][pt][k])?;
                    level += extra;
                    if extra != 3 { break; }
                }
            }
            levels[cy*STRIDE+cx] = level as u8;
            coeff[pos] = level as i32;
        }
        for &pos in &order[..eob] {
            let v = &mut coeff[pos];
            if *v == 0 { continue; }
            let negative = if pos == 0 { self.r.read(&mut self.c.dc_sign[pt][dc])? != 0 } else { self.r.bit()? };
            if *v > 14 {
                let mut n = 0;
                while !self.r.bit()? {
                    n += 1;
                    require(n < 20, "AV1 coefficient Golomb code exceeds 20 bits")?;
                }
                *v = (1 << n)+self.r.literal(n)? as i32+14;
            }
            if pos == 0 { cell.dc = if negative { -1 } else { 1 }; }
            *v &= 0xfffff;
            cell.level = (cell.level as i32 + *v).min(63) as u8;
            if negative { *v = -*v; }
        }
        let a = &self.h.params;
        let (w,h) = (TX_WIDTH[tx],TX_HEIGHT[tx]);
        let residual = &mut self.residuals[..w*h];
        transform::inverse_into(residual,coeff,tx,kind,self.s.format.depth,a.index(block.segment,self.q),
            a.offsets[p],a.qm[p],p != 0,block.lossless)?;
        let plane = &mut self.frame.planes[p];
        let max = (1 << self.s.format.depth)-1;
        for (j,row) in residual.chunks_exact(w).enumerate() {
            let at = plane.index(x,y+j);
            for (dst,&v) in plane.data[at..at+w].iter_mut().zip(row) {
                // Both the sample and the rounded residual are bounded by
                // the transform precision (§7.13.3), well within i32.
                *dst = T::clipped((dst.word() as i32).wrapping_add(v).clamp(0,max) as u16);
            }
        }
        Ok(cell)
    }
}
