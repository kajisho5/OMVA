use super::*;
use vlc::{AC,CBP,MBA,MVD};

#[derive(Default)]
struct Writer { data:Vec<u8>,len:usize }
impl Writer {
    fn put(&mut self,n:usize,v:usize) {
        for k in (0..n).rev() {
            if self.len%8==0 { self.data.push(0); }
            self.data[self.len/8] |= ((v>>k&1) as u8)<<(7-self.len%8);
            self.len+=1;
        }
    }
    fn code(&mut self,(n,v):(u8,u8)) { self.put(n as usize,v as usize); }
    fn motion(&mut self,x:i32,base:i32) {
        let d = (x-base+16).rem_euclid(32)-16;
        let (n,v) = MVD[d.unsigned_abs() as usize];
        self.code((n,v+u8::from(d<0 && d!= -16)));
    }
    fn coeff(&mut self,b:&Block,intra:bool) {
        let start = usize::from(intra);
        if intra { self.put(8,if b[0]==128 {255} else {b[0] as usize}); }
        let mut run = 0;
        for (idx,&i) in SCAN.iter().enumerate().skip(start) {
            let c = b[i];
            if c==0 { run+=1; continue; }
            let mag = c.unsigned_abs() as u8;
            if idx==0 && mag==1 {
                self.put(2,2+usize::from(c<0));
            } else if let Some(&(_,_,n,v)) = AC.iter().find(|&&(r,m,_,_)| r==run && m==mag) {
                self.code((n,v));
                self.put(1,usize::from(c<0));
            } else {
                self.put(6,1);
                self.put(6,run as usize);
                self.put(8,c as u8 as usize);
            }
            run = 0;
        }
        self.put(2,2);
    }
    fn finish(mut self,minimum:usize,cap:usize) -> Vec<u8> {
        while self.len%8!=0 { self.put(11,15); }
        // Eight complete MBA stuffing words increase size by eleven
        // bytes without moving the next picture off byte alignment.
        while self.len+88<=minimum.min(cap) {
            for _ in 0..8 { self.put(11,15); }
        }
        self.data
    }
}

struct Analysis {
    intra:bool,mv:Vector,filter:bool,coeff:[Block;6],importance:u32,
}

// Search integer offsets using an evenly spaced grid followed by full
// resolution refinement. No prediction outside the picture is allowed.
fn search(grid:Grid,pos:(usize,usize),input:&[u8],reference:&[u8],hint:Vector) -> Vector {
    let at = pos.1*grid.w+pos.0;
    let mut best = (0,0);
    for step in [2usize,1] {
        let center = best;
        let mut score = u32::MAX;
        let mut trial = |mv:Vector| {
            if !grid.valid(pos,mv) { return; }
            let src = (at as i32+mv.1*grid.w as i32+mv.0) as usize;
            let mut sum = if mv==(0,0) { 0 } else if mv==hint { 8 } else { 16 };
            for y in (0..16).step_by(step) {
                let a = &input[at+y*grid.w..][..16];
                let b = &reference[src+y*grid.w..][..16];
                for x in (0..16).step_by(step) { sum+=u32::from(a[x].abs_diff(b[x])); }
                if sum>=score { return; }
            }
            best = mv;
            score = sum;
        };
        trial((0,0));
        trial(hint);
        if step==2 {
            for dy in -15..=15 { for dx in -15..=15 { trial((dx,dy)); } }
        } else {
            for dy in (center.1-2).max(-15)..=(center.1+2).min(15) {
                for dx in (center.0-2).max(-15)..=(center.0+2).min(15) { trial((dx,dy)); }
            }
        }
    }
    best
}

fn analyze(grid:Grid,input:&[u8],reference:&[u8],age:usize) -> Vec<Analysis> {
    let mut work = Vec::new();
    for g in 0..grid.groups() {
        let mut hint = (0,0);
        for mb in 0..33 {
            let pos = grid.origin(g,mb);
            let mut mv = (0,0);
            let mut filter = false;
            // Section 3.4. Spread forced updates over a cycle instead of
            // imposing a whole CIF refresh on one low-rate time slot.
            let mut intra = reference.is_empty() || (g*33+mb)%132==age-1;
            let mut coeff = [[0;64];6];
            let mut importance = if intra { u32::MAX } else { 0 };
            if !intra {
                mv = search(grid,pos,input,reference,hint);
                let mut costs = [0,0,512];
                for k in 0..6 {
                    let (at,w) = grid.block(pos,k);
                    let v = component(mv,k);
                    let raw = predict(reference,(at,w),v,false);
                    let smooth = predict(reference,(at,w),v,true);
                    let mut mean = 0;
                    for i in 0..64 { mean+=i32::from(input[at+i/8*w+i%8]); }
                    mean = (mean+32)/64;
                    for i in 0..64 {
                        let offset = at+i/8*w+i%8;
                        let x = i32::from(input[offset]);
                        importance+=x.abs_diff(i32::from(reference[offset]));
                        costs[0]+=x.abs_diff(raw[i]);
                        costs[1]+=x.abs_diff(smooth[i]);
                        costs[2]+=x.abs_diff(mean);
                    }
                }
                intra = costs[2]<costs[0].min(costs[1]);
                if intra { mv = (0,0); } else { filter = costs[1]+32<costs[0]; }
            }
            hint = mv;
            for (k,block) in coeff.iter_mut().enumerate() {
                let (at,w) = grid.block(pos,k);
                let p = if intra { [0;64] } else { predict(reference,(at,w),component(mv,k),filter) };
                let mut residual = [0;64];
                for i in 0..64 { residual[i] = i32::from(input[at+i/8*w+i%8])-p[i]; }
                *block = transform(&residual,false);
                if intra { block[0] = ((residual.iter().sum::<i32>()+32)/64).clamp(1,254); }
            }
            work.push(Analysis { intra,mv,filter,coeff,importance });
        }
    }
    work
}

struct Plan { q:i32,finer:usize,last:usize,threshold:u32 }
fn code(grid:Grid,tr:u8,work:&[Analysis],plan:&Plan,minimum:usize,cap:usize) -> Vec<u8> {
    let mut b = Writer::default();
    b.put(20,16);
    b.put(5,tr as usize);
    b.put(7,if grid.w==352 {14} else {6});
    for (g,group) in work.chunks_exact(33).enumerate() {
        let mut prev = (0,0);
        let mut next = 0;
        let mut quant = plan.q-i32::from(g*33<plan.finer);
        b.put(16,1);
        b.put(4,grid.number(g));
        b.put(5,quant as usize);
        b.put(1,0);
        for (mb,a) in group.iter().enumerate() {
            if a.importance<plan.threshold { continue; }
            let q = plan.q-i32::from(g*33+mb<plan.finer);
            let mut blocks = [[0;64];6];
            let mut cbp = 0;
            for (k,block) in blocks.iter_mut().enumerate() {
                if a.intra { block[0] = a.coeff[k][0]; }
                for &i in SCAN.iter().take(plan.last).skip(usize::from(a.intra)) {
                    let x = a.coeff[k][i];
                    let mag = x.abs();
                    if mag*2<3*q { continue; }
                    block[i] = x.signum()*((mag+1-q%2)/(2*q)).clamp(1,127);
                    cbp |= 32>>k;
                }
            }
            let mc = a.mv!=(0,0) || a.filter;
            if !a.intra && !mc && cbp==0 { continue; }
            let change = quant!=q && (a.intra || cbp!=0);
            let kind = match (a.intra,mc,a.filter,cbp!=0,change) {
                (true,_,_,_,_)=>if change {7} else {4},
                (_,false,_,_,_)=>if change {5} else {1},
                (_,_,true,false,_)=>3,
                (_,_,true,true,_)=>if change {6} else {2},
                (_,_,false,false,_)=>9,
                (_,_,false,true,_)=>if change {10} else {8},
            };
            b.code(MBA[mb+1-next]);
            b.put(kind,1);
            if change { quant = q; b.put(5,q as usize); }
            if mb%11==0 || mb!=next { prev = (0,0); }
            if mc {
                b.motion(a.mv.0,prev.0);
                b.motion(a.mv.1,prev.1);
            }
            next = mb+1;
            prev = a.mv;
            if !a.intra && cbp!=0 { b.code(CBP[cbp]); }
            for (k,block) in blocks.iter().enumerate() {
                if a.intra || cbp&(32>>k)!=0 { b.coeff(block,a.intra); }
            }
        }
    }
    b.finish(minimum,cap)
}

#[derive(Clone,Copy,Debug)]
pub enum Rate {
    /// Requested step size divided by two (1 through 31). The section
    /// 5.2 size limit takes precedence for complex pictures.
    Quantizer(u8),
    /// Average elementary stream bits per second, at 30000/1001 ticks.
    Bitrate(u32),
}

pub struct Encoder {
    grid:Grid,rate:Rate,previous:Vec<u8>,age:usize,last:Option<u8>,debt:i64,
    stats:Stats,occupancy:i64,
}
impl Encoder {
    pub fn new(cif:bool,rate:Rate) -> R<Self> {
        if matches!(rate,Rate::Quantizer(0|32..)|Rate::Bitrate(0)) {
            return Err(bad("expected quantizer 1 to 31 or positive bitrate"));
        }
        if let Rate::Bitrate(r) = rate {
            let available = if cif { 256000 } else { 64000 };
            if i64::from(r)*1001>(available-88)*30000 {
                return Err(bad("target exceeds H.261 picture capacity"));
            }
        }
        Ok(Self { grid:Grid::new(cif),rate,previous:Vec::new(),age:0,last:None,debt:0,stats:Stats::default(),occupancy:0 })
    }
    pub fn stats(&self) -> Stats { self.stats }
    pub fn reconstructed(&self) -> &[u8] { &self.previous }
    pub fn force_intra(&mut self) { self.age = 0; }

    /// TR is the picture time modulo 32. Its difference encodes elapsed
    /// ticks including dropped pictures. Repeating TR advances 32 ticks.
    pub fn encode(&mut self,tr:u8,frame:&[u8]) -> R<Vec<u8>> {
        if tr>31 || frame.len()!=self.grid.bytes() { return Err(bad("wrong H.261 frame size or TR")); }
        let intra = self.age==0;
        let cap = if self.grid.w==352 {256000} else {64000};
        let ticks = self.last.map_or(1,|t| i64::from(tr.wrapping_sub(t).wrapping_sub(1)%32+1));
        let (q,budget,minimum,ideal) = match self.rate {
            Rate::Quantizer(q)=>(i32::from(q),cap,0,0),
            Rate::Bitrate(r)=>{
                // Keep fractional bits as multiples of 1/30000. Amortize
                // refresh pictures over subsequent predicted pictures.
                let ideal = ticks*1001*i64::from(r);
                // Leave room for byte alignment, and spend the bits the
                // receiver already needs on residuals before stuffing.
                let floor = self.occupancy-3*1001*i64::from(r)+88*30000;
                let target = ((ideal-self.debt/6).max(floor)/30000).clamp(0,cap as i64) as usize;
                let budget = if intra { (target*3).min(cap) } else { target };
                (1,budget,target,ideal)
            },
        };
        let reference = if intra { &[][..] } else { &self.previous };
        let work = analyze(self.grid,frame,reference,self.age);
        let mut plan = Plan { q,finer:0,last:64,threshold:0 };
        let trial = |p:&Plan| code(self.grid,tr,&work,p,minimum,cap);
        let mut packet = trial(&plan);
        if packet.len()*8>budget {
            // Find the finest affordable quantizer. Keep the actual bytes
            // since VLC lengths and final stuffing need not be monotone.
            let (mut lo,mut hi) = (q,32);
            while hi-lo>1 {
                plan.q = (lo+hi)/2;
                let bytes = trial(&plan);
                if bytes.len()*8<=budget { hi = plan.q; packet = bytes; }
                else { lo = plan.q; }
            }
            if hi<=31 {
                plan.q = hi;
                let (mut a,mut b) = (0,work.len());
                while b-a>1 {
                    plan.finer = (a+b)/2;
                    let bytes = trial(&plan);
                    if bytes.len()*8<=budget { a = plan.finer; packet = bytes; }
                    else { b = plan.finer; }
                }
            } else {
                plan.q = 31;
                plan.last = 0;
                packet = trial(&plan);
                if packet.len()*8>budget && !intra {
                    // At very low rates defer updates of the least
                    // changed blocks and spend the budget on motion.
                    let mut a = 0;
                    let mut b = 384*255+1;
                    plan.last = 64;
                    plan.threshold = b;
                    packet = trial(&plan);
                    while b-a>1 {
                        plan.threshold = (a+b)/2;
                        let bytes = trial(&plan);
                        if bytes.len()*8<=budget { b = plan.threshold; packet = bytes; }
                        else { a = plan.threshold; }
                    }
                } else {
                    let (mut a,mut b) = (0,64);
                    while b-a>1 {
                        plan.last = (a+b)/2;
                        let bytes = trial(&plan);
                        if bytes.len()*8<=budget { a = plan.last; packet = bytes; }
                        else { b = plan.last; }
                    }
                }
            }
        }
        let mut occupancy = 0;
        if let Rate::Bitrate(r) = self.rate {
            // Annex B. The earliest complete picture leaves on a tick.
            // Use a 1/30000-bit unit throughout, including the initial
            // partial picture. Keep the post-removal occupancy below B.
            let step = i64::from(r)*1001;
            let length = packet.len() as i64*8*30000;
            let cycles = ((length-self.occupancy+step-1)/step).max(1);
            occupancy = self.occupancy+cycles*step-length;
            if occupancy>=4*step {
                let mut b = Writer { len:packet.len()*8,data:packet };
                while occupancy>=4*step {
                    for _ in 0..8 { b.put(11,15); }
                    occupancy-=88*30000;
                }
                if occupancy<0 { occupancy+=(-occupancy+step-1)/step*step; }
                packet = b.data;
            }
        }
        if packet.len()*8>cap { return Err(no("H.261 coded picture exceeds section 5.2 limit")); }
        // Close the prediction loop on the exact transmitted syntax.
        let mut decoded = Decoder::default();
        if !intra { decoded.previous.clone_from(&self.previous); }
        let picture = decoded.decode(&packet)?;
        self.stats = picture.stats;
        self.previous = picture.pixels;
        self.age = self.age%132+1;
        self.occupancy = occupancy;
        self.last = Some(tr);
        if ideal!=0 {
            let debt = self.debt+packet.len() as i64*8*30000-ideal;
            self.debt = debt.clamp(-30000*cap as i64,30000*cap as i64);
        }
        Ok(packet)
    }
}

pub fn h261_encode(cif:bool,tr:u8,p:&[u8]) -> R<Vec<u8>> {
    Encoder::new(cif,Rate::Quantizer(1))?.encode(tr,p)
}
