use super::*;

// Tables 16 to 22. Each stage updates a single parity from the
// other one. The origin is relative to the first opposite-parity
// sample of the pair. Synthesis runs these stages in table order.
type Lift = (usize,i64,u32,i32,&'static [i64]);
const UPDATE:Lift = (0,-1,2,-1,&[1,1]);
const DD:Lift = (1,1,4,-1,&[-1,9,9,-1]);
const FILTERS:[&[Lift];7] = [
    &[UPDATE,DD],
    &[UPDATE,(1,1,1,0,&[1,1])],
    &[(0,-1,5,-2,&[-1,9,9,-1]),DD],
    &[(0,-1,1,0,&[1]),(1,1,0,0,&[1])],
    &[(0,-1,1,0,&[1]),(1,1,0,0,&[1])],
    &[(1,1,8,-3,&[-2,10,-25,81,81,-25,10,-2]),(0,-1,8,-4,&[-8,21,-46,161,161,-46,21,-8])],
    &[(0,-1,12,-1,&[1817,1817]),(1,-1,12,0,&[3616,3616]),
      (0,1,12,-1,&[217,217]),(1,1,12,0,&[6497,6497])],
];

fn fit(n:i64) -> R<i32> { i32::try_from(n).map_err(|_| bad("VC-2 wavelet overflow")) }
pub(super) fn lift(line:&mut [i32],stride:usize,count:usize,filter:usize,inverse:bool) -> R<()> {
    let steps = FILTERS[filter];
    for i in 0..steps.len() {
        let (parity,sign,shift,start,taps) = steps[if inverse {i} else {steps.len()-1-i}];
        let direction = if inverse { sign } else { -sign };
        let pairs = count/2;
        for j in 0..pairs {
            let mut sum = (1i64<<shift)>>1;
            for (k,&tap) in taps.iter().enumerate() {
                let pair = (j as i32+start+k as i32).clamp(0,pairs as i32-1) as usize;
                sum+=tap*i64::from(line[(2*pair+1-parity)*stride]);
            }
            let target = &mut line[(2*j+parity)*stride];
            *target = fit(i64::from(*target)+direction*(sum>>shift))?;
        }
    }
    Ok(())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Transform {
    pub vertical:usize,pub horizontal:usize,pub depth:usize,pub horizontal_only:usize,
}
impl Transform {
    pub fn symmetric(filter:usize,depth:usize) -> Self {
        Self { vertical:filter,horizontal:filter,depth,horizontal_only:0 }
    }
    pub(super) fn asymmetric(self) -> bool { self.horizontal_only!=0 || self.horizontal!=self.vertical }
    pub(super) fn check(self) -> R<()> {
        if self.vertical>=7 || self.horizontal>=7 { return Err(bad("VC-2 wavelet index")); }
        if self.depth>15 || self.horizontal_only>15 || self.depth+self.horizontal_only>15 {
            return Err(no("VC-2 transform depth exceeds 15"));
        }
        Ok(())
    }
    pub fn default_matrix(self) -> R<&'static [u8]> {
        self.check()?;
        let index = match (self.vertical,self.horizontal) {
            (3,1)=>7,(v,h) if v==h=>v,_=>return Err(bad("VC-2 needs a custom matrix for these filters")),
        };
        if self.depth>4 || self.horizontal_only>4 || self.depth+self.horizontal_only>5 {
            return Err(bad("VC-2 needs a custom matrix at this depth"));
        }
        Ok(matrices::DEFAULT[index][self.horizontal_only][self.depth])
    }
}

#[derive(Clone,Copy)]
pub(super) struct Band {
    pub w:usize,pub h:usize,pub level:usize,pub kind:usize,
    start:usize,dx:usize,dy:usize,
}
impl Band {
    pub fn at(self,x:usize,y:usize) -> usize { self.start+x*self.dx+y*self.dy }
    pub fn rect(self,grid:(usize,usize),sx:usize,sy:usize) -> [usize;4] {
        [sx*self.w/grid.0,sy*self.h/grid.1,(sx+1)*self.w/grid.0,(sy+1)*self.h/grid.1]
    }
}
pub(super) struct Plane {
    pub data:Vec<i32>,pub bands:Vec<Band>,w:usize,h:usize,source:(usize,usize),depth:usize,
}
impl Plane {
    fn layout(f:Format,t:Transform,c:usize) -> Self {
        let (x,y) = f.dimensions(c);
        let n = t.depth+t.horizontal_only;
        let w = x.next_multiple_of(1<<n);
        let h = y.next_multiple_of(1<<t.depth);
        let mut bands = Vec::new();
        for level in 0..=n {
            let sx = 1<<(n-level.saturating_sub(1));
            let sy = 1<<t.depth.min(n-level.saturating_sub(1));
            let kinds = if level==0 { 0..1 } else if level<=t.horizontal_only { 1..2 } else { 1..4 };
            for kind in kinds {
                let start = (kind&1)*(sx/2)+(kind>>1)*(sy/2)*w;
                bands.push(Band { w:w/sx,h:h/sy,level,kind,start,dx:sx,dy:sy*w });
            }
        }
        Self { data:Vec::new(),bands,w,h,source:(x,y),depth:f.depth(c) }
    }
    pub fn allocate(f:Format,t:Transform,limit:usize) -> R<[Self;3]> {
        t.check()?;
        f.validate()?;
        let mut planes = std::array::from_fn(|c| Self::layout(f,t,c));
        let size = planes.iter().map(|p| p.w*p.h).sum::<usize>();
        if size>limit.min(1<<27) { return Err(no("VC-2 padded picture exceeds sample budget")); }
        for p in &mut planes { p.data.resize(p.w*p.h,0); }
        Ok(planes)
    }
    pub fn load(&mut self,src:&[u16]) -> R<()> {
        let (w,h) = self.source;
        if src.len()!=w*h { return Err(bad("wrong VC-2 component length")); }
        let bias = 1<<(self.depth-1);
        for (y,row) in self.data.chunks_exact_mut(self.w).enumerate() {
            let input = &src[y.min(h-1)*w..];
            for (x,v) in row.iter_mut().enumerate() {
                let sample = i32::from(input[x.min(w-1)]);
                if sample>=bias*2 { return Err(bad("VC-2 sample exceeds signaled depth")); }
                *v = sample-bias;
            }
        }
        Ok(())
    }
    pub fn samples(&self,dst:&mut Vec<u16>) {
        let bias = 1<<(self.depth-1);
        for row in self.data.chunks_exact(self.w).take(self.source.1) {
            for &x in &row[..self.source.0] { dst.push((x.clamp(-bias,bias-1)+bias) as u16); }
        }
    }
    pub fn transform(&mut self,t:Transform,inverse:bool) -> R<()> {
        let stages = t.depth+t.horizontal_only;
        let scaled = !matches!(t.horizontal,3|5);
        for k in 0..stages {
            let level = if inverse { stages-1-k } else { k };
            let sx = 1<<level;
            let sy = 1<<level.min(t.depth);
            let pitch = self.w*sy;
            if inverse && level<t.depth {
                for x in (0..self.w).step_by(sx) {
                    lift(&mut self.data[x..],pitch,self.h/sy,t.vertical,true)?;
                }
            }
            for y in (0..self.h).step_by(sy) {
                let line = &mut self.data[y*self.w..(y+1)*self.w];
                if scaled && !inverse {
                    for v in line.iter_mut().step_by(sx) { *v = fit(i64::from(*v)*2)?; }
                }
                lift(line,sx,self.w/sx,t.horizontal,inverse)?;
                if scaled && inverse {
                    for v in line.iter_mut().step_by(sx) { *v = ((i64::from(*v)+1)>>1) as i32; }
                }
            }
            if !inverse && level<t.depth {
                for x in (0..self.w).step_by(sx) {
                    lift(&mut self.data[x..],pitch,self.h/sy,t.vertical,false)?;
                }
            }
        }
        Ok(())
    }
    // Predict against the values the decoder will actually see.
    // Retain just one reconstructed row and the top-left coefficient.
    pub fn residuals(&mut self,cfg:&Config) -> R<()> {
        if cfg.low_delay_bytes.is_some() {
            // A fixed byte allocation can change the final quantizer
            // independently in each slice after transform analysis.
            return self.dc(false);
        }
        let b = self.bands[0];
        let bias = if cfg.profile.core() { 0 } else {
            let m = match &cfg.matrix { Some(m)=>m.as_slice(),None=>cfg.transform.default_matrix()? };
            *m.first().ok_or_else(|| bad("missing VC-2 DC matrix entry"))?
        };
        let (cols,rows) = cfg.slices;
        let mut above = vec![0i64;b.w];
        for y in 0..b.h {
            let mut diagonal = 0;
            for x in 0..b.w {
                let pred = match (x,y) {
                    (0,0)=>0,(0,_)=>above[x],(_,0)=>above[x-1],
                    _=>(above[x-1]+diagonal+above[x]+1).div_euclid(3),
                };
                let sx = ((x+1)*cols-1)/b.w;
                let sy = ((y+1)*rows-1)/b.h;
                let index = cfg.slice_quantizers.get(sy*cols+sx).copied().unwrap_or(cfg.quantizer);
                let quant = Quant::new(index.saturating_sub(bias));
                let value = &mut self.data[b.at(x,y)];
                *value = fit(i64::from(*value)-pred)?;
                diagonal = above[x];
                above[x] = pred+i64::from(quant.decode(quant.encode(*value)?)?);
            }
        }
        Ok(())
    }

    pub fn dc(&mut self,inverse:bool) -> R<()> {
        let b = self.bands[0];
        // On analysis walk backwards so all three neighbours still
        // contain absolute values. Synthesis follows raster order.
        for i in 0..b.w*b.h {
            let j = if inverse {i} else {b.w*b.h-1-i};
            let (x,y) = (j%b.w,j/b.w);
            let get = |a,c| i64::from(self.data[b.at(a,c)]);
            let prediction = match (x,y) {
                (0,0)=>0,(0,_)=>get(0,y-1),(_,0)=>get(x-1,0),
                _=>(get(x-1,y)+get(x-1,y-1)+get(x,y-1)+1).div_euclid(3),
            };
            let p = &mut self.data[b.at(x,y)];
            *p = fit(i64::from(*p)+if inverse {prediction} else {-prediction})?;
        }
        Ok(())
    }
}

#[derive(Clone,Copy)]
pub(super) struct Quant { step:i128,offset:i128 }
impl Quant {
    pub fn new(q:u8) -> Self {
        let base = 1i128<<(q/4);
        let step = match q%4 {
            0=>4*base,1=>(503829*base+52958)/105917,
            2=>(665857*base+58854)/117708,_=>(440253*base+32722)/65444,
        };
        Self {step,offset:match q { 0=>1,1=>2,_=>(step+1)/2 }}
    }
    pub fn encode(self,x:i32) -> R<i32> {
        let v = i128::from(x)*4/self.step;
        if v<=i128::from(i32::MIN) { return Err(bad("VC-2 magnitude overflow")); }
        Ok(v as i32)
    }
    pub fn decode(self,x:i32) -> R<i32> {
        let v = i128::from(x);
        let value = v.signum()*((v.abs()*self.step+self.offset+2)/4);
        i32::try_from(value).map_err(|_| bad("VC-2 inverse quantization overflow"))
    }
}
