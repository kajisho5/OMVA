//! Lossy 4:2:0 picture coding. Reconstructed, not source, samples form
//! the reference neighbourhood for each subsequent coding unit.
use super::{bad,headers,quant,residual::Contexts,stuff,Cabac,Format,State,R,unsupported};

mod motion;
mod filter;
use motion::{Motion,Vector,References};

#[derive(Clone,Copy,Debug)]
struct Area { x:usize, y:usize, n:usize }

impl Area {
    fn plane(self, k:usize) -> Self {
        if k==0 { self } else { Self { x:self.x/2,y:self.y/2,n:self.n/2 } }
    }
}

struct Picture {
    width:usize, height:usize, depth:u32, planes:[Vec<i32>;3],
}

impl Picture {
    fn new(f:Format) -> Self {
        let (w,h)=f.coded();
        let (width,height)=(w as usize,h as usize);
        Self { width,height,depth:f.depth,planes:std::array::from_fn(|k|
            vec![0;width*height/if k==0 {1} else {4}]) }
    }

    fn read(f:Format, src:&[&[u16]]) -> Self {
        let mut p=Self::new(f);
        for (k,plane) in src.iter().enumerate() {
            let sub=if k==0 {1} else {2};
            let w=f.width as usize/sub;
            let h=f.height as usize/sub;
            for (y,row) in p.planes[k].chunks_exact_mut(p.width/sub).enumerate() {
                let start=y.min(h-1)*w;
                for (x,v) in row.iter_mut().enumerate() { *v=i32::from(plane[start+x.min(w-1)]); }
            }
        }
        p
    }

    fn stride(&self,k:usize) -> usize { if k==0 {self.width} else {self.width/2} }

    fn patch(&self, area:Area, k:usize) -> Vec<i32> {
        let Area {x,y,n}=area.plane(k);
        let mut values=Vec::with_capacity(n*n);
        for j in y..y+n {
            let i=j*self.stride(k)+x;
            values.extend_from_slice(&self.planes[k][i..i+n]);
        }
        values
    }
}

#[derive(Clone,Copy)]
struct Cell { mode:u8, split:bool, motion:Option<Motion>, skipped:bool }

struct Canvas {
    rec:Picture,
    cells:Vec<Option<Cell>>,
}

impl Canvas {
    fn new(f:Format) -> Self {
        let rec=Picture::new(f);
        Self { cells:vec![None;rec.width*rec.height/256],rec }
    }

    fn neighbour(&self,x:isize,y:isize) -> Option<Cell> {
        let (x,y)=(x as usize,y as usize);
        if x>=self.rec.width || y>=self.rec.height { return None; }
        self.cells[(y/16)*(self.rec.width/16)+x/16]
    }

    fn set(&mut self, a:Area, cell:Option<Cell>) {
        for y in (a.y..a.y+a.n).step_by(16) {
            for x in (a.x..a.x+a.n).step_by(16) {
                self.cells[y/16*(self.rec.width/16)+x/16]=cell;
            }
        }
    }

    fn commit(&mut self, b:&Block) {
        self.set(b.area,Some(Cell { mode:b.mode,split:b.area.n==16,motion:b.motion,skipped:b.skip }));
        for (k,plane) in b.planes.iter().enumerate() {
            let Area {x,y,n}=b.area.plane(k);
            for (j,row) in plane.samples.chunks_exact(n).enumerate() {
                let i=(y+j)*self.rec.stride(k)+x;
                self.rec.planes[k][i..i+n].copy_from_slice(row);
            }
        }
    }

    fn intra(&self,a:Area,k:usize,mode:u8) -> Vec<i32> {
        let Area {x,y,n}=a.plane(k);
        if self.neighbour(a.x as isize-1,a.y as isize).is_none() &&
           self.neighbour(a.x as isize,a.y as isize-1).is_none() {
            return vec![1<<(self.rec.depth-1);n*n];
        }
        let w=self.rec.stride(k);
        let pixels=&self.rec.planes[k];
        let mut left=[0;34];
        let mut top=[0;34];
        let mut p=if x>0 {pixels[y*w+x-1]} else if y>0 {pixels[(y-1)*w+x]} else {1<<(self.rec.depth-1)};
        if x>0 && y>0 { p=pixels[(y-1)*w+x-1]; }
        let corner=p;
        let step=if k==0 {1} else {2};
        for vertical in [false,true] {
            let edge=if vertical { &mut top } else { &mut left };
            for (i,v) in edge[..n+2].iter_mut().enumerate() {
                let (u,t)=if vertical { ((x+i) as isize,y as isize-1) } else { (x as isize-1,(y+i) as isize) };
                if self.neighbour(u*step,t*step).is_some() { *v=pixels[t as usize*w+u as usize]; }
                else { *v=if i==0 {corner} else {p}; }
                p=*v;
            }
            if mode==0 && k==0 {
                let mut prev=corner;
                for i in 0..=n {
                    let cur=edge[i];
                    edge[i]=(prev+2*cur+edge[i+1]+2)>>2;
                    prev=cur;
                }
            }
        }
        let dc=(top[..n].iter().chain(&left[..n]).sum::<i32>()+n as i32)>>(1+n.ilog2());
        let border=k==0 && n<32;
        let clip=|v:i32| v.clamp(0,(1<<self.rec.depth)-1);
        let mut pred=Vec::with_capacity(n*n);
        for y in 0..n {
            for x in 0..n {
                pred.push(match mode {
                    0 => ((n-1-x) as i32*left[y]+(x+1) as i32*top[n]+
                          (n-1-y) as i32*top[x]+(y+1) as i32*left[n]+n as i32)>>(n.ilog2()+1),
                    10 if border && y==0 => clip(left[y]+((top[x]-corner)>>1)),
                    10 => left[y],
                    26 if border && x==0 => clip(top[x]+((left[y]-corner)>>1)),
                    26 => top[x],
                    _ if border && x+y==0 => (left[0]+2*dc+top[0]+2)>>2,
                    _ if border && x==0 => (left[y]+3*dc+2)>>2,
                    _ if border && y==0 => (top[x]+3*dc+2)>>2,
                    _ => dc,
                });
            }
        }
        pred
    }
}

struct Plane {
    levels: Vec<i32>, samples:Vec<i32>, distortion:u64,
}

struct Block {
    area:Area, mode:u8, planes:[Plane;3], mpm:[u8;3],
    motion:Option<Motion>, predictors:[Vector;2], skip:bool, neighbours:usize,
}

fn candidates(a:u8,b:u8) -> [u8;3] {
    if a==b {
        if a<2 { [0,1,26] } else { [a,2+(a+29)%32,2+(a-1)%32] }
    } else {
        [a,b,if a!=0 && b!=0 {0} else if a!=1 && b!=1 {1} else {26}]
    }
}

#[derive(Clone)]
struct Model { ctx:Contexts, split:[State;3], inter:motion::Syntax, kind:usize, two:bool }

impl Block {
    fn write_mode(&self,c:&mut Cabac,ctx:&mut Contexts) {
        if self.area.n==16 { c.decision(&mut ctx.part,true); }
        let index=self.mpm.iter().position(|&v| v==self.mode);
        c.decision(&mut ctx.mode,index.is_some());
        if let Some(i)=index {
            c.bypass(i!=0);
            if i!=0 { c.bypass(i==2); }
        } else {
            c.fixed(5,u32::from(self.mode)-self.mpm.iter().filter(|&&v| v<self.mode).count() as u32);
        }
        c.decision(&mut ctx.chroma,false);
    }

    fn write(&self,c:&mut Cabac,m:&mut Model) {
        let ctx=&mut m.ctx;
        if m.kind!=0 {
            c.decision(&mut ctx.skip[self.neighbours],self.skip);
            if self.skip { return; }
            c.decision(&mut ctx.pred,self.motion.is_none());
        }
        if let Some(pair)=self.motion {
            c.decision(&mut ctx.part,true);
            let mv=&mut m.inter;
            c.decision(&mut mv.merge,false);
            if m.kind==2 {
                let both=pair.iter().all(Option::is_some);
                c.decision(&mut mv.direction[usize::from(self.area.n==16)],both);
                if !both { c.decision(&mut mv.direction[4],pair[1].is_some()); }
            } else if m.two {
                c.decision(&mut mv.reference,pair[1].is_some());
            }
            for (i,&v) in pair.iter().enumerate() {
                if let Some(v)=v { mv.difference(c,v,self.predictors[i]); }
            }
        } else { self.write_mode(c,ctx); }
        let flags=self.planes.each_ref().map(|p| !p.levels.is_empty());
        if self.motion.is_some() {
            c.decision(&mut m.inter.root,flags.contains(&true));
            if !flags.contains(&true) { return; }
        }
        for flag in &flags[1..] { c.decision(&mut ctx.cbf[1],*flag); }
        if self.motion.is_none() || flags[1] || flags[2] { c.decision(&mut ctx.cbf[0],flags[0]); }
        for (k,p) in self.planes.iter().enumerate() {
            if flags[k] { ctx.block(c,&p.levels,self.area.plane(k).n,k!=0); }
        }
    }

    fn distortion(&self) -> u64 { self.planes.iter().map(|p| p.distortion).sum() }
}

struct Search<'a> {
    translations:[Vector;2],
    source:&'a Picture, refs:References<'a>, canvas:Canvas, qp:u32, lambda:u64,
}

impl Search<'_> {
    fn trial(&self,a:Area,mode:u8,motion:Option<Motion>,predictors:[Vector;2],skip:bool) -> Block {
        let (x,y)=(a.x as isize,a.y as isize);
        let left=self.canvas.neighbour(x-1,y).map_or(1,|v| v.mode);
        let above=if a.y%32==0 {1} else {self.canvas.neighbour(x,y-1).map_or(1,|v| v.mode)};
        let depth=self.source.depth;
        let planes=std::array::from_fn(|k| {
            let n=a.plane(k).n;
            let target=self.source.patch(a,k);
            let mut samples=match motion {
                Some(pair)=>self.refs.predict(a,k,pair),
                None=>self.canvas.intra(a,k,mode),
            };
            let mut levels=if skip || target==samples { Vec::new() } else {
                let diff:Vec<_>=target.iter().zip(&samples).map(|(v,p)| v-p).collect();
                quant::encode(&diff,n,depth,self.qp,k!=0)
            };
            if levels.iter().all(|&v| v==0) { levels.clear(); }
            else {
                let inv=quant::decode(&levels,n,depth,self.qp,k!=0);
                for (v,r) in samples.iter_mut().zip(inv) { *v=(*v+r).clamp(0,(1<<depth)-1); }
            }
            let distortion=target.iter().zip(&samples).map(|(v,p)| (v-p).pow(2) as u64).sum();
            Plane { levels,samples,distortion }
        });
        let neighbours=[(x-1,y),(x,y-1)].iter().filter(|&&(i,j)| self.canvas.neighbour(i,j).is_some_and(|v| v.skipped)).count();
        Block { area:a,mode,planes,mpm:candidates(left,above),motion,predictors,skip,neighbours }
    }

    fn choose(&self, a:Area, c:&mut Cabac, m:&Model) -> Block {
        let mut predictors=[Vector(0,0);2];
        let mut modes=vec![];
        let mut skipped=None;
        if self.refs.kind()!=0 {
            let merge=self.refs.merge(&self.canvas,a);
            // Skip carries no vector differences. If it fits exactly and
            // does not advance CABAC, no later mode can beat it.
            let skip=self.trial(a,1,Some(merge),predictors,true);
            let mut state=m.ctx.skip[skip.neighbours];
            let before=c.position();
            let mark=c.mark();
            c.decision(&mut state,true);
            let cost=skip.distortion()+self.lambda*c.position() as u64;
            c.rewind(mark);
            if cost==self.lambda*before as u64 { return skip; }
            skipped=Some((cost,skip));
            let target=self.source.patch(a,0);
            let mut pair=[None;2];
            for (i,&pic) in self.refs.pictures.iter().enumerate() {
                let Some(pic)=pic else { continue };
                predictors[i]=self.refs.predictor(&self.canvas,a,i);
                let v=motion::search(&target,pic,a,predictors[i],self.lambda.isqrt());
                let mut one=[None;2];
                one[i]=Some(v);
                modes.push((1,Some(one)));
                if self.translations[i]!=v {
                    one[i]=Some(self.translations[i]);
                    modes.push((1,Some(one)));
                }
                pair[i]=Some(v);
            }
            if self.refs.kind()==2 { modes.push((1,Some(pair))); }
        }
        modes.extend([1,0,10,26].map(|mode| (mode,None)));
        let floor=self.lambda*c.position() as u64;
        let mut trials=modes.into_iter().map(|(mode,motion)| {
            let b=self.trial(a,mode,motion,predictors,false);
            let mark=c.mark();
            b.write(c,&mut m.clone());
            let cost=b.distortion()+self.lambda*c.position() as u64;
            c.rewind(mark);
            if motion.is_some() && b.planes.iter().any(|p| !p.levels.is_empty()) {
                // root_cbf=0 also applies to a coded vector difference.
                // Evaluate without the residual, keeping the vector syntax.
                let mut plain=self.trial(a,mode,motion,predictors,true);
                plain.skip=false;
                let state=c.mark();
                plain.write(c,&mut m.clone());
                let alternative=plain.distortion()+self.lambda*c.position() as u64;
                c.rewind(state);
                if alternative<cost { return (alternative,plain); }
            }
            (cost,b)
        });
        let mut best=skipped.unwrap_or_else(|| trials.next().unwrap());
        while best.0>floor {
            let Some(test)=trials.next() else { break };
            if test.0<best.0 { best=test; }
        }
        best.1
    }

    fn tree(&mut self,a:Area,c:&mut Cabac,m:&mut Model) -> (usize,Vec<Block>) {
        let (x,y)=(a.x as isize,a.y as isize);
        let idx=[(x-1,y),(x,y-1)].iter().filter(|&&(x,y)| self.canvas.neighbour(x,y).is_some_and(|v| v.split)).count();
        let old=m.clone();
        let mark=c.mark();
        c.decision(&mut m.split[idx],false);
        let whole=self.choose(a,c,m);
        whole.write(c,m);
        let cost=whole.distortion()+self.lambda*c.position() as u64;
        c.rewind(mark);
        *m=old.clone();
        let mark=c.mark();
        c.decision(&mut m.split[idx],true);
        let mut parts=Vec::with_capacity(4);
        let mut split=0;
        for i in 0..4 {
            // Both accumulated distortion and bit position are monotone.
            if cost<=split+self.lambda*c.position() as u64 { break; }
            let part=Area { x:a.x+16*(i%2),y:a.y+16*(i/2),n:16 };
            let b=self.choose(part,c,m);
            b.write(c,m);
            split+=b.distortion();
            self.canvas.commit(&b);
            parts.push(b);
        }
        if cost<=split+self.lambda*c.position() as u64 {
            c.rewind(mark);
            *m=old;
            c.decision(&mut m.split[idx],false);
            whole.write(c,m);
            self.canvas.commit(&whole);
            return (idx,vec![whole]);
        }
        (idx,parts)
    }
}

struct Rate {
    bits:i64, fps:i64, balance:i64,
}

impl Rate {
    // Track the budget in bits times frames/second to keep fractional
    // frame budgets exact. Bound the effect of a cut or a long still.
    fn feedback(&mut self, bytes:usize, count:usize, qp:u32) -> u32 {
        let budget=count as i64*self.bits;
        let error=bytes as i64*8*self.fps-budget;
        self.balance=(self.balance+error).clamp(-12*self.bits,12*self.bits);
        let change=(4*error/budget).clamp(-3,5)+self.balance/(4*self.bits);
        (i64::from(qp)+change).clamp(0,51) as u32
    }
}

/// 4:2:0 encoder with an explicit luma QP or average bitrate target.
pub struct LossyEncoder {
    temporal:bool,
    format:Format, qp:u32, next:u8, rate:Option<Rate>, anchors:Vec<(u8,Picture)>,
}

impl LossyEncoder {
    pub fn new(format:Format,qp:u32) -> R<Self> {
        format.sizes()?;
        if !matches!(format.depth,8|10) || format.chroma_format!=1 {
            return Err(unsupported("unsupported_codec","lossy HEVC requires 4:2:0 at 8 or 10 bits"));
        }
        if qp>51 { return Err(bad("HEVC QP outside 0..51")); }
        Ok(Self { temporal:false,format,qp,next:0,rate:None,anchors:Vec::new() })
    }

    /// Spend more bits on pictures that will be referenced, leaving the
    /// constant QP and bitrate constructors unchanged.
    pub fn temporal(format:Format,base_qp:u32) -> R<Self> {
        let mut encoder=Self::new(format,base_qp)?;
        encoder.temporal=true;
        Ok(encoder)
    }

    fn picture_qp(&self,kind:usize) -> u32 {
        if !self.temporal { return self.qp; }
        (self.qp+match kind {0=>0,1=>2,_=>5}).min(51)
    }

    /// Target elementary stream bits per second at a constant integer
    /// frame rate. No filler or guaranteed peak rate.
    pub fn with_bitrate(format:Format,bps:u32,fps:u32) -> R<Self> {
        if fps==0 || fps>1000 || bps<fps {
            return Err(bad("HEVC rate control requires 1..1000 fps and at least one bit per picture"));
        }
        let mut encoder=Self::new(format,26)?;
        let samples=u64::from(format.width)*u64::from(format.height)*u64::from(fps);
        let ratio=(samples*16/u64::from(bps)).max(1);
        encoder.qp=(8+3*ratio.ilog2()).min(48);
        encoder.rate=Some(Rate {bits:i64::from(bps),fps:i64::from(fps),balance:0});
        Ok(encoder)
    }

    pub fn encode(&mut self,planes:&[&[u16]]) -> R<Vec<u8>> {
        self.encode_batch(&[planes]).map(|mut v| v.remove(0))
    }

    /// Input pictures are in display order. Write the returned access
    /// units in order. Pairs following an anchor are coded as P then B.
    pub fn encode_batch(&mut self,frames:&[&[&[u16]]]) -> R<Vec<Vec<u8>>> {
        for &planes in frames { self.format.validate(planes)?; }
        let mut out=Vec::with_capacity(frames.len());
        let mut i=0;
        while i<frames.len() {
            let pair=self.next!=0 && self.next<255 && i+1<frames.len();
            let poc=self.next+u8::from(pair);
            if poc==0 { self.anchors.clear(); }
            let pictures=std::array::from_fn(|j| self.anchors.get(j).map(|v| &v.1));
            let distance=std::array::from_fn(|j| self.anchors.get(j).map_or(0,|v| i32::from(poc-v.0)));
            let src=Picture::read(self.format,frames[i+usize::from(pair)]);
            let (au,anchor)=self.picture(&src,poc,References { pictures,distance });
            out.push(au);
            if pair {
                let refs=References { pictures:[pictures[0],Some(&anchor)],distance:[1,-1] };
                let b=Picture::read(self.format,frames[i]);
                out.push(self.picture(&b,poc-1,refs).0);
            }
            if let Some(rate)=&mut self.rate {
                let bytes=out[i..].iter().map(Vec::len).sum();
                self.qp=rate.feedback(bytes,1+usize::from(pair),self.qp);
            }
            self.anchors.truncate(1);
            self.anchors.insert(0,(poc,anchor));
            self.next=poc.wrapping_add(1);
            i+=1+usize::from(pair);
        }
        Ok(out)
    }

    fn picture(&self,src:&Picture,poc:u8,refs:References) -> (Vec<u8>,Picture) {
        let quality=self.picture_qp(refs.kind());
        let mut out=Vec::new();
        let mut c=Cabac::new(headers::lossy(&mut out,self.format,quality,poc,refs.distance));
        let qp=quality as i32;
        let kind=refs.kind();
        let split=if kind==0 {[139,141,157]} else {[107,139,126]};
        let mut m=Model { ctx:Contexts::init(kind,qp,true),split:split.map(|v| State::new(v,qp)),
            kind,two:refs.distance[1]>0,inter:motion::Syntax::new(kind,qp) };
        let lambda=(([16u64,20,25][quality as usize%3]<<(quality/3+2*(src.depth-8)))>>9).max(1);
        let translations=refs.pictures.map(|p| p.map_or(Vector::default(),|r| motion::translation(src,r)));
        let mut search=Search { translations,source:src,refs,canvas:Canvas::new(self.format),qp:quality,lambda };
        let mut sao=[153,[200,185,160][kind]].map(|v| State::new(v,qp));
        let mut filters=Vec::new();
        for y in (0..src.height).step_by(32) {
            for x in (0..src.width).step_by(32) {
                let a=Area { x,y,n:32 };
                // SAO syntax precedes the tree, but depends on the winning reconstruction.
                let mark=c.mark();
                let (idx,parts)=search.tree(a,&mut c,&mut m.clone());
                c.rewind(mark);
                let bands=filter::Bands::fit(src,&search.canvas.rec,a,lambda);
                bands.write(&mut c,&mut sao,a,src.depth);
                filters.push((a,bands));
                c.decision(&mut m.split[idx],parts.len()>1);
                for b in parts { b.write(&mut c,&mut m); }
                c.terminate(x+32==src.width && y+32==src.height);
            }
        }
        let start=out.len()+4;
        c.stream.nal(&mut out,if poc==0 {20} else {1});
        stuff(&mut out,start,c.bins,(src.width*src.height*3/2) as u64*u64::from(src.depth));
        // Same-picture predictors see samples before loop filtering.
        for (a,bands) in filters { bands.apply(&mut search.canvas.rec,a); }
        (out,search.canvas.rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format() -> Format { Format {width:32,height:32,depth:8,chroma_format:1} }

    #[test]
    fn quality_bounds() {
        assert!(LossyEncoder::new(format(),52).is_err());
        assert!(LossyEncoder::new(Format {depth:9,..format()},20).is_err());
        assert!(LossyEncoder::new(Format {chroma_format:2,..format()},20).is_err());
        assert!(LossyEncoder::new(format(),12).unwrap().encode(&[]).is_err());
    }

    #[test]
    fn mode_prediction() {
        assert_eq!(candidates(10,10),[10,9,11]);
        assert_eq!(candidates(26,10),[26,10,0]);
        assert_eq!(candidates(0,26),[0,26,1]);
        let mut s=Canvas::new(format());
        let a=Area {x:16,y:16,n:16};
        assert_eq!(s.intra(a,0,0),[128;256]);
        s.set(Area {x:0,y:0,n:32},Some(Cell {mode:1,split:true,motion:None,skipped:false}));
        s.rec.planes[0].fill(100);
        for y in 16..32 { s.rec.planes[0][32*y+15]=140; }
        let dc=s.intra(a,0,1);
        assert_eq!([dc[0],dc[1],dc[16],dc[17]],[120,115,125,120]);
        assert_eq!(&s.intra(a,0,26)[..2],&[120,100]);
    }

    #[test]
    fn quality_changes_rate_and_error() {
        let y:Vec<_>=(0..1024).map(|i| (i*113%256) as u16).collect();
        let src=Picture::read(format(),&[&y,&[128;256],&[128;256]]);
        let result=|q| {
            let (b,r)=LossyEncoder::new(format(),q).unwrap().picture(&src,0,References::default());
            (b.len(),r.planes[0].iter().zip(&y).map(|(v,t)| (*v-i32::from(*t)).pow(2)).sum::<i32>())
        };
        let (b1,d1)=result(10);
        let (b2,d2)=result(42);
        assert!(b1>b2 && d1<d2);
    }
}

#[test]
fn reordered_access_units() {
    let f=Format {width:32,height:32,depth:8,chroma_format:1};
    let mut e=LossyEncoder::new(f,25).unwrap();
    let frame=[&[127;1024][..],&[130;256],&[128;256]];
    assert!(e.encode_batch(&[&frame,&[]]).is_err());
    assert_eq!(e.next,0);
    let units=e.encode_batch(&[&frame[..];5]).unwrap();
    assert_eq!(units.len(),5);
    assert_eq!(e.anchors.iter().map(|p| p.0).collect::<Vec<_>>(),[4,2]);
    assert_eq!(e.next,5);
}

#[test]
fn feedback() {
    let f=Format {width:32,height:32,depth:10,chroma_format:1};
    assert!(LossyEncoder::with_bitrate(f,100,0).is_err());
    assert!(LossyEncoder::with_bitrate(f,0,30).is_err());
    let mut r=Rate { bits:20000,fps:25,balance:0 };
    assert_eq!(r.feedback(200,2,30),30);
    assert!(r.feedback(400,2,30)>30);
    assert!(r.feedback(30,2,30)<30);
    assert_eq!(r.feedback(2000,1,51),51);
    assert_eq!(r.balance,240000);
}

#[test]
fn damaged_batch_does_not_commit() {
    let f=Format {width:32,height:32,depth:10,chroma_format:1};
    let mut e=LossyEncoder::new(f,26).unwrap();
    let base=[&[512;1024][..],&[512;256],&[512;256]];
    e.encode(&base).unwrap();
    let mut seed=8192u32;
    for i in 0..2048 {
        seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut y=[512;1024];
        let at=(seed>>22) as usize;
        y[at]=1024+(seed as u16%30000);
        let mut planes=base;
        if i%2==0 { planes[0]=&y; } else { planes[0]=&y[..at]; }
        assert!(e.encode_batch(&[&base,&planes]).is_err());
        assert_eq!(e.next,1);
    }
    let mut clean=LossyEncoder::new(f,26).unwrap();
    clean.encode(&base).unwrap();
    assert_eq!(e.encode(&base).unwrap(),clean.encode(&base).unwrap());
}

#[test]
fn picture_offsets() {
    let f=Format {width:32,height:32,depth:8,chroma_format:1};
    for (base,expected) in [(24,[24,26,29]),(49,[49,51,51])] {
        let e=LossyEncoder::temporal(f,base).unwrap();
        let fixed=LossyEncoder::new(f,base).unwrap();
        for (kind,value) in expected.into_iter().enumerate() {
            assert_eq!(e.picture_qp(kind),value);
            assert_eq!(fixed.picture_qp(kind),base);
        }
    }
}
