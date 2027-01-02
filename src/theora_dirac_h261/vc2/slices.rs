use super::*;

fn ld_size(p:&Params,i:usize) -> usize {
    let (n,d) = (p.a as u64,p.b as u64);
    let start = n*i as u64;
    ((start+n)/d-start/d) as usize
}
fn width(bytes:usize) -> usize { (usize::BITS-(8*bytes-8).leading_zeros()) as usize }

// Generate the same raster of bands for both directions. For low
// delay chroma a position contributes C1 immediately followed by C2.
fn visit(planes:&[Plane;3],p:&Params,i:usize,q:u8,first:usize,count:usize,
    mut apply:impl FnMut(usize,usize,Quant) -> R<()>) -> R<()> {
    let (sx,sy) = (i%p.grid.0,i/p.grid.0);
    for (j,&band) in planes[first].bands.iter().enumerate() {
        let quant = Quant::new(q.saturating_sub(p.matrix[j]));
        let [x0,y0,x1,y1] = band.rect(p.grid,sx,sy);
        for y in y0..y1 {
            for x in x0..x1 {
                let at = band.at(x,y);
                for c in first..first+count { apply(c,at,quant)?; }
            }
        }
    }
    Ok(())
}

fn unpack(planes:&mut [Plane;3],p:&Params,i:usize,q:u8,first:usize,count:usize,r:&mut Input<'_>) -> R<()> {
    let (sx,sy) = (i%p.grid.0,i/p.grid.0);
    for j in 0..planes[first].bands.len() {
        let band = planes[first].bands[j];
        let quant = Quant::new(q.saturating_sub(p.matrix[j]));
        let [x0,y0,x1,y1] = band.rect(p.grid,sx,sy);
        for y in y0..y1 {
            for x in x0..x1 {
                for plane in &mut planes[first..first+count] {
                    if r.left()==0 { return Ok(()); }
                    plane.data[band.at(x,y)] = quant.decode(r.signed()?)?;
                }
            }
        }
    }
    Ok(())
}
pub(super) fn decode(r:&mut Input<'_>,profile:Profile,p:&mut Params,planes:&mut [Plane;3],i:usize) -> R<()> {
    let q;
    if profile==Profile::LowDelay {
        let size = ld_size(p,i);
        let mut bits = r.take(size*8)?;
        q = bits.literal(7)? as u8;
        let n = bits.literal(width(size))?;
        let mut y = bits.take(n)?;
        unpack(planes,p,i,q,0,1,&mut y)?;
        unpack(planes,p,i,q,1,2,&mut bits)?;
    } else {
        r.bytes(p.a)?;
        q = r.bytes(1)?[0];
        for c in 0..3 {
            let length = usize::from(r.bytes(1)?[0]).checked_mul(p.b).ok_or_else(|| bad("VC-2 slice size overflow"))?;
            if length>r.left()/8 { return Err(bad("short High Quality slice")); }
            unpack(planes,p,i,q,c,1,&mut r.take(length*8)?)?;
        }
    }
    p.quantizers.push(q);
    Ok(())
}

fn channel(planes:&[Plane;3],p:&Params,i:usize,q:u8,c:usize,count:usize,explicit:bool) -> R<Output> {
    let mut b = Output::default();
    let mut pending = 0;
    visit(planes,p,i,q,c,count,|plane,at,quant| {
        let value = quant.encode(planes[plane].data[at])?;
        if value!=0 {
            for _ in 0..pending { b.bit(true); }
            pending = 0;
            b.signed(value);
        } else { pending+=1; }
        Ok(())
    })?;
    // Bounded reads supply a suffix of ones. Spell out the zero
    // coefficients in HQ for byte-exact playback on readers that
    // continue looking ahead at the end of a component.
    // Give a neutral component a nonempty code too. One byte
    // suffices even for a whole plane of zeros.
    if explicit {
        for _ in 0..if b.len==0 { pending.min(8) } else { pending } { b.bit(true); }
    }
    Ok(b)
}

struct Slice { q:u8,parts:Vec<Output> }
impl Slice {
    fn size(&self) -> usize { self.parts.iter().map(|v| v.len).sum() }
    fn ld_fits(&self,bytes:usize) -> bool { 7+width(bytes)+self.size()<=8*bytes }
    fn ld_pack(&self,size:usize) -> Vec<u8> {
        let mut b = Output::default();
        b.put(7,self.q as usize);
        b.put(width(size),self.parts[0].len);
        b.append(&self.parts[0]);
        b.append(&self.parts[1]);
        while b.len%8!=0 { b.bit(true); }
        b.data.resize(size,255);
        b.data
    }
    fn hq_pack(self,prefix:&[u8],scale:usize) -> R<Vec<u8>> {
        let mut v = prefix.to_vec();
        v.push(self.q);
        for mut part in self.parts {
            while part.len%8!=0 { part.bit(true); }
            let count = part.data.len().div_ceil(scale);
            if count>255 || count*scale>MAX_UNIT-v.len().min(MAX_UNIT) { return Err(no("VC-2 slice exceeds length code")); }
            v.push(count as u8);
            v.extend(part.data);
            v.resize(v.len()+count*scale-(part.len/8),255);
        }
        Ok(v)
    }
}

pub(super) fn encode(cfg:&Config,h:Header,planes:&[Plane;3],p:&mut Params) -> R<Vec<Vec<u8>>> {
    let n = cells(cfg.slices)?;
    let ld = cfg.profile==Profile::LowDelay;
    let mut coded = Vec::new();
    let mut scale = 1;
    let mut bytes = 0;
    let mut largest = 1;
    p.grid = cfg.slices;
    p.matrix = match &cfg.matrix { Some(v)=>v.clone(),None=>cfg.transform.default_matrix()?.to_vec() };
    (p.a,p.b) = cfg.low_delay_bytes.unwrap_or((1,1));
    p.check(h)?;
    for i in 0..n {
        let q = cfg.slice_quantizers.get(i).copied().unwrap_or(cfg.quantizer);
        let one = |q:u8| -> R<Slice> {
            let mut parts = vec![channel(planes,p,i,q,0,1,!ld)?];
            if ld { parts.push(channel(planes,p,i,q,1,2,false)?); }
            else { for c in 1..3 { parts.push(channel(planes,p,i,q,c,1,true)?); } }
            Ok(Slice {q,parts})
        };
        let mut slice = one(q)?;
        if ld && cfg.low_delay_bytes.is_some() {
            let budget = ld_size(p,i);
            if !slice.ld_fits(budget) {
                let (mut lo,mut hi) = (q,127u8);
                while hi-lo>1 {
                    let mid = lo+(hi-lo)/2;
                    if one(mid)?.ld_fits(budget) { hi = mid; } else { lo = mid; }
                }
                slice = one(hi)?;
                if !slice.ld_fits(budget) { return Err(no("Low Delay slice cannot fit")); }
            }
        }
        if ld {
            largest = largest.max((7+slice.size()).div_ceil(8));
            while !slice.ld_fits(largest) { largest+=1; }
        }
        for v in &slice.parts {
            scale = scale.max(v.data.len().div_ceil(255));
            bytes+=v.data.len();
        }
        if bytes>MAX_UNIT { return Err(no("VC-2 coded slices exceed budget")); }
        coded.push(slice);
    }
    if ld {
        if cfg.low_delay_bytes.is_none() {
            // A reader using bit_length(8*n) rather than the
            // specified ceil(log2(8*n-7)) disagrees at powers of two.
            // Only the automatic size may be moved off this boundary.
            p.a = largest+usize::from(largest.is_power_of_two());
            p.b = 1;
        }
    } else {
        p.a = cfg.prefix.len();
        p.b = if cfg.scaler==0 { scale } else { cfg.scaler };
    }
    p.check(h)?;
    let mut units = Vec::new();
    let mut total = 0;
    for (i,slice) in coded.into_iter().enumerate() {
        let unit = if ld { slice.ld_pack(ld_size(p,i)) } else { slice.hq_pack(&cfg.prefix,p.b)? };
        total+=unit.len();
        if total>MAX_UNIT { return Err(no("VC-2 picture exceeds byte budget")); }
        units.push(unit);
    }
    Ok(units)
}
