//! CTU filter selection, §§7.3.11.2–3, 9.3.4.2.2.
use super::*;

impl Coding<'_,'_> {
    pub(super) fn filters(&mut self) -> R<Ctb> {
        let stride = self.p.layout.stride as usize;
        let left = (self.addr%stride > 0 && self.available(self.addr-1)).then(|| self.canvas.units[self.addr-1]);
        let up = (self.addr >= stride && self.available(self.addr-stride)).then(|| self.canvas.units[self.addr-stride]);
        let mut ctb = Ctb { slice:self.slice,tile:self.tile,..Ctb::default() };
        if self.sh.sao != [false;2] {
            if left.is_some() && self.c.bin(57,0)? { ctb.sao = left.unwrap().sao; }
            else if up.is_some() && self.c.bin(57,0)? { ctb.sao = up.unwrap().sao; }
            else {
                let bits = self.s.depth.min(10);
                for k in 0..if self.s.format == 0 { 1 } else { 3 } {
                    if !self.sh.sao[k.min(1)] { continue; }
                    let kind = if k == 2 { ctb.sao[1].kind }
                        else if self.c.bin(58,0)? { 1+self.c.bypass()? as u32 } else { 0 };
                    if kind == 0 { continue; }
                    let mut offset = [0;4];
                    for x in &mut offset {
                        *x = (self.c.unary((1<<(bits-5))-1)? << (self.s.depth-bits)) as i32;
                    }
                    let class = if kind == 1 {
                        for x in &mut offset { if *x != 0 && self.c.bypass()? { *x = -*x; } }
                        self.c.bits(5)?
                    } else {
                        offset[2] *= -1;
                        offset[3] *= -1;
                        if k == 2 { ctb.sao[1].class } else { self.c.bits(2)? }
                    };
                    ctb.sao[k] = Sao { kind,class,offset };
                }
            }
        }
        let a = &self.sh.alf;
        if a.enabled {
            for k in 0..3 {
                if k > 0 && a.chroma[k-1].is_none() { continue; }
                let ctx = 3*k+left.is_some_and(|v| v.alf[k].is_some()) as usize
                    +up.is_some_and(|v| v.alf[k].is_some()) as usize;
                if !self.c.bin(52,ctx)? { continue; }
                let index = if k == 0 {
                    if !a.luma.is_empty() && self.c.bin(53,0)? {
                        let id = a.luma[self.c.truncated(a.luma.len() as u32)? as usize];
                        check(!self.aps.filter(id)?.luma.is_empty(),"VVC APS has no luma filter")?;
                        16+id
                    } else { self.c.bits(4)? as usize }
                } else {
                    let n = self.aps.filter(a.chroma[k-1].unwrap())?.chroma.len();
                    check(n > 0,"VVC APS has no chroma filter")?;
                    let mut index = 0;
                    while index+1 < n && self.c.bin(56,k-1)? { index += 1; }
                    index
                };
                ctb.alf[k] = Some(index);
            }
            for (k,&id) in a.cc.iter().enumerate() {
                if let Some(id) = id {
                    let n = self.aps.filter(id)?.cc[k].len();
                    check(n > 0,"VVC APS has no cross-component filter")?;
                    let ctx = left.is_some_and(|v| v.cc[k] > 0) as usize+up.is_some_and(|v| v.cc[k] > 0) as usize;
                    if self.c.bin(54+k,ctx)? { ctb.cc[k] = 1+self.c.unary(n as u32-1)? as usize; }
                }
            }
        }
        Ok(ctb)
    }
}
