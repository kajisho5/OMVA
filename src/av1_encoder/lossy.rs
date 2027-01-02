//! Quantized AV1 4:2:0. Prediction always uses reconstructed samples.
use super::palette::{self,Palette,Pair};
use super::{Encoder,Writer,levels::{Models,Context},modes,tables,transform};
use super::{stack::{self,Entry},motion::{self,Mv},header::Frame,inter::Inter,filter};
use crate::{R,corrupt,unsupported};

#[derive(Clone,Copy)]
pub(super) struct Area { pub x:usize, pub y:usize, pub n:usize }

impl Area {
    fn plane(self,k:usize) -> Self {
        if k==0 {self} else {Self {x:self.x/2,y:self.y/2,n:self.n/2}}
    }
}

pub(super) struct Picture {
    pub depth:usize, pub w:usize, pub h:usize, pub planes:[Vec<i32>;3],
}

impl Picture {
    fn blank(e:&Encoder) -> Self {
        let w=e.w.next_multiple_of(8);
        let h=e.h.next_multiple_of(8);
        Self {depth:e.depth,w,h,planes:std::array::from_fn(|k| vec![0;w*h/if k==0 {1} else {4}])}
    }

    fn read(e:&Encoder,mut raw:&[u8]) -> Self {
        let mut src=Self::blank(e);
        for (k,p) in src.planes.iter_mut().enumerate() {
            let sub=if k==0 {1} else {2};
            let (w,h)=(e.w.div_ceil(sub),e.h.div_ceil(sub));
            let bytes=e.depth.div_ceil(8);
            for (y,row) in p.chunks_exact_mut(src.w/sub).enumerate() {
                let line=&raw[y.min(h-1)*w*bytes..];
                for (x,v) in row.iter_mut().enumerate() {
                    let i=x.min(w-1)*bytes;
                    *v=if bytes==1 {i32::from(line[i])} else {i32::from(u16::from_le_bytes([line[i],line[i+1]]))};
                }
            }
            raw=&raw[w*h*bytes..];
        }
        src
    }

    fn stride(&self,k:usize)->usize { if k==0 {self.w} else {self.w/2} }

    fn patch(&self,a:Area,k:usize) -> Vec<i32> {
        let Area{x,y,n}=a.plane(k);
        let mut samples=Vec::with_capacity(n*n);
        for j in y..y+n {
            let offset=j*self.stride(k)+x;
            samples.extend_from_slice(&self.planes[k][offset..offset+n]);
        }
        samples
    }

    fn intra(&self,a:Area,k:usize,mode:usize) -> Vec<i32> {
        let Area{x,y,n}=a.plane(k);
        let stride=self.stride(k);
        let p=&self.planes[k];
        let mut left=[0;16];
        let mut top=[0;16];
        if x>0 { for i in 0..n { left[i]=p[(y+i)*stride+x-1]; } }
        if y>0 { top[..n].copy_from_slice(&p[(y-1)*stride+x..][..n]); }
        match mode {
            1=>top[..n].repeat(n),
            2=>left[..n].iter().flat_map(|&v| std::iter::repeat_n(v,n)).collect(),
            _=>{
                let count=((x>0) as i32+(y>0) as i32)*n as i32;
                let sum=top.iter().chain(&left).sum::<i32>();
                vec![if count==0 {1<<(self.depth-1)} else {(sum+count/2)/count};n*n]
            }
        }
    }
}

#[derive(Clone,Copy,Default)]
struct Cell { colors:Pair, size:usize,mode:usize,skip:bool,context:[Context;3] }

struct Plane { samples:Vec<i32>,levels:Vec<i32> }
struct Block { colors:Pair, entry:Entry,a:Area,mode:usize,planes:[Plane;3],cost:u64 }

struct Search<'a> {
    screen:Option<(usize,usize)>,
    shifts:[Mv;3],
    src:&'a Picture, refs:[Option<&'a Picture>;3], rec:Picture, q:usize, lambda:u64,
}

impl Search<'_> {
    fn trial(&self,a:Area,mode:usize,target:&[Vec<i32>;3],entry:Entry,price:u64) -> Block {
        let mut cost=self.lambda*price;
        let mut colors=None;
        let planes=std::array::from_fn(|k| {
            let n=a.plane(k).n;
            let mut samples=if entry.refs[0]==0 {
                self.rec.intra(a,k,if k==0 {mode} else {0})
            } else {
                let references=std::array::from_fn(|i| {
                    let id=match entry.refs[i] {1=>0,2=>1,5=>2,_=>return None};
                    self.refs[id].map(|r| (r,entry.mv[i]))
                });
                motion::predict(references,a,k)
            };
            // Edge blocks can have shorter colour maps. Keep those on
            // the transform path so we never send the replicated padding.
            if k==0 && mode==0 && entry.refs[0]==0 &&
                self.screen.is_some_and(|(w,h)| a.x+a.n<=w && a.y+a.n<=h) {
                if let Some(pair)=palette::pair(&target[k]) {
                    colors=Some(pair);
                    cost+=self.lambda*(24+n*n/4) as u64;
                    return Plane {samples:target[k].clone(),levels:vec![0;n*n]};
                }
            }
            if target[k]==samples {return Plane {samples,levels:vec![0;n*n]};}
            let diff:Vec<_>=target[k].iter().zip(&samples).map(|(v,p)| v-p).collect();
            let skip=diff.iter().map(|x| (x*x) as u64).sum::<u64>();
            // Even one nonzero coefficient costs at least three rate units.
            if skip<=3*self.lambda {
                cost+=skip;
                return Plane {samples,levels:vec![0;n*n]};
            }
            let mut levels=transform::encode(&diff,n,self.src.depth,self.q);
            let mut rate=0;
            for &v in &levels {
                if v!=0 {rate+=3+u64::from(v.unsigned_abs().ilog2());}
            }
            // Bound the trial by the rate of keeping the prediction alone.
            let mut best=skip;
            if rate!=0 && self.lambda*rate<skip {
                let mut decoded=transform::decode(&levels,n,self.src.depth,self.q);
                let mut score=self.lambda*rate;
                for ((x,&p),&t) in decoded.iter_mut().zip(&samples).zip(&target[k]) {
                    *x=(*x+p).clamp(0,(1<<self.src.depth)-1);
                    score+=((*x-t)*(*x-t)) as u64;
                }
                if score<skip { best=score; samples=decoded; }
            }
            if best==skip { levels.fill(0); }
            cost+=best;
            Plane { samples,levels }
        });
        Block {colors,a,mode,planes,cost,entry}
    }

    fn choose(&self,a:Area,grid:&[Entry]) -> Block {
        let target=std::array::from_fn(|k| self.src.patch(a,k));
        let intra=Entry {n:a.n,..Entry::default()};
        // The first reference at zero displacement has the lowest possible
        // inter cost. Intra on inter frames costs at least twice as much.
        if let Some(r)=self.refs[0] {
            let exact=target.iter().enumerate().all(|(k,t)| {
                let Area{x,y,n}=a.plane(k);
                t.chunks_exact(n).enumerate().all(|(j,row)| {
                    let start=(y+j)*r.stride(k)+x;
                    row==&r.planes[k][start..start+n]
                })
            });
            if exact {
                let planes=target.map(|samples| Plane {levels:vec![0;samples.len()],samples});
                return Block {colors:None,a,mode:0,planes,cost:3*self.lambda,entry:Entry {refs:[1,0],..intra}};
            }
        }
        let mut best=self.trial(a,0,&target,intra,if self.refs[0].is_none() {3} else {6});
        for (i,&pic) in self.refs.iter().enumerate() {
            let Some(pic)=pic else {continue};
            let refs=[[1,0],[2,0],[5,0]][i];
            let stack=stack::derive(grid,self.src.w/8,a.x,a.y,a.n,refs);
            let zero=Entry {refs,..intra};
            let trial=self.trial(a,0,&target,zero,3+i as u64);
            if trial.cost<best.cost {best=trial;}
            if best.cost==3*self.lambda {return best;}
            let local=motion::search(&target[0],pic,a,stack.pred,self.lambda);
            for mv in [local,self.shifts[i]] {
                if mv==Mv::default() {continue;}
                let bits=|v:i32| if v==0 {0} else {3+u64::from(v.unsigned_abs().ilog2())};
                let rate=4+bits(mv.0-stack.pred.0)+bits(mv.1-stack.pred.1);
                let entry=Entry {mv:[mv,Mv::default()],new:true,..zero};
                let trial=self.trial(a,0,&target,entry,rate);
                if trial.cost<best.cost {best=trial;}
            }
        }
        if self.refs[2].is_some() {
            let avg=Entry {refs:[1,5],..intra};
            let trial=self.trial(a,0,&target,avg,6);
            if trial.cost<best.cost {best=trial;}
        }
        for (m,available) in [(1,a.y>0),(2,a.x>0)] {
            if !available {continue;}
            let b=self.trial(a,m,&target,intra,7);
            if b.cost<best.cost { best=b; }
        }
        best
    }

    fn commit(&mut self,b:&Block) {
        for (k,p) in b.planes.iter().enumerate() {
            let Area{x,y,n}=b.a.plane(k);
            for (j,row) in p.samples.chunks_exact(n).enumerate() {
                let i=(y+j)*self.rec.stride(k)+x;
                self.rec.planes[k][i..i+n].copy_from_slice(row);
            }
        }
    }
}

struct Syntax {
    palette:Option<Palette>,
    out:Writer,models:Models,cells:Vec<Cell>,cols:usize,rows:usize,
    small:[[u16;5];4],large:[[[u16;11];4];3],skip:[[u16;3];3],
    inter:Inter,frame:Frame,y_mode:[[u16;14];2],
    key:[[[u16;14];3];3],chroma:[[u16;15];3],angle:[[u16;8];2],
}

impl Syntax {
    fn new(src:&Picture,q:usize,frame:Frame,screen:bool) -> Self {
        let (cols,rows)=(src.w/8,src.h/8);
        Self {palette:screen.then(|| Palette::new(src.depth)),out:Writer::new(),models:Models::new(q),cells:vec![Cell::default();cols*rows],cols,rows,
            small:tables::SMALL,large:tables::LARGE,skip:tables::SKIP,
            inter:Inter::new(cols,rows),frame,y_mode:modes::YMODE,
            key:modes::KEY,chroma:modes::CHROMA,angle:modes::ANGLE}
    }

    fn neighbors(&self,x:usize,y:usize) -> [Cell;2] {
        let i=y*self.cols+x;
        [if y==0 {Cell::default()} else {self.cells[i-self.cols]},
         if x==0 {Cell::default()} else {self.cells[i-1]}]
    }

    fn write(&mut self,b:Block) {
        let (x,y,n)=(b.a.x/8,b.a.y/8,b.a.n/8);
        let [above,left]=self.neighbors(x,y);
        let ctx=above.skip as usize+left.skip as usize;
        let skip=b.planes.iter().all(|p| p.levels.iter().all(|&v| v==0));
        self.out.symbol(&mut self.skip[ctx],skip as usize);
        if self.frame.key {
            self.out.symbol(&mut self.key[above.mode][left.mode],b.mode);
        } else {
            self.inter.write(&mut self.out,x,y,b.entry,self.frame.paired);
            if b.entry.refs[0]==0 {self.out.symbol(&mut self.y_mode[n-1],b.mode);}
        }
        if b.entry.refs[0]==0 {
            if b.mode!=0 { self.out.symbol(&mut self.angle[b.mode-1],3); }
            self.out.symbol(&mut self.chroma[b.mode],0);
            if let Some(p)=&mut self.palette {
                p.write(&mut self.out,b.mode==0,b.colors,[above.colors,left.colors],y%8==0,&b.planes[0].samples);
            }
        }
        let mut cell=Cell {colors:b.colors,size:n,mode:b.mode,skip,..Cell::default()};
        if !skip {
            for (k,p) in b.planes.iter().enumerate() {
                let mut near=[Context::default();2];
                for i in 0..n {
                    let adj=[self.neighbors(x+i,y)[0],self.neighbors(x,y+i)[1]];
                    for (v,a) in near.iter_mut().zip(adj) {
                        v.level|=a.context[k].level;
                        v.dc+=a.context[k].dc;
                    }
                }
                cell.context[k]=self.models.write(&mut self.out,&p.levels,b.a.plane(k).n,k,b.entry.refs[0]!=0,b.mode,near);
            }
        }
        for j in y..y+n { self.cells[j*self.cols+x..][..n].fill(cell); }
    }

    fn partition(&mut self,x:usize,y:usize,n:usize,split:bool) {
        let [above,left]=self.neighbors(x,y);
        let ctx=(x!=0 && left.size<n) as usize*2+(y!=0 && above.size<n) as usize;
        if n==1 { self.out.symbol(&mut self.small[ctx],0); return; }
        let p=&mut self.large[n.ilog2() as usize-1][ctx];
        let cols=x+n/2<self.cols;
        let rows=y+n/2<self.rows;
        if cols && rows {
            self.out.symbol(p,if split {3} else {0});
        } else if cols || rows {
            let set=if cols {[2,3,4,6,7,9]} else {[1,3,4,5,6,8]};
            let sum=set.iter().map(|&i| p[i]-p[i-1]).sum::<u16>();
            self.out.symbol(&mut [32768-sum,32768,0],1);
        }
    }

    fn tree(&mut self,s:&mut Search,x:usize,y:usize,n:usize) {
        if x>=self.cols || y>=self.rows {return;}
        let a=Area{x:x*8,y:y*8,n:n*8};
        if n==1 {
            let b=s.choose(a,&self.inter.grid);
            s.commit(&b);
            self.partition(x,y,n,false);
            self.write(b);
        } else if n==2 && x+1<self.cols && y+1<self.rows {
            let whole=s.choose(a,&self.inter.grid);
            // Four children plus the split each cost at least three units.
            if whole.cost<=15*s.lambda {
                s.commit(&whole);
                self.partition(x,y,n,false);
                self.write(whole);
                return;
            }
            let mut parts=Vec::with_capacity(4);
            let mut cost=3*s.lambda;
            for i in 0..4 {
                if cost>=whole.cost {break;}
                let b=s.choose(Area{x:a.x+(i%2)*8,y:a.y+(i/2)*8,n:8},&self.inter.grid);
                s.commit(&b);
                cost+=b.cost;
                parts.push(b);
            }
            self.partition(x,y,n,cost<whole.cost);
            if cost<whole.cost {
                for b in parts { self.partition(b.a.x/8,b.a.y/8,1,false); self.write(b); }
            } else { s.commit(&whole); self.write(whole); }
        } else {
            self.partition(x,y,n,true);
            for dy in [0,n/2] { for dx in [0,n/2] { self.tree(s,x+dx,y+dy,n/2); } }
        }
    }
}

// Account in bits times frames per second to retain fractional budgets.
struct Rate { bps:i64, fps:i64, debt:i64 }

impl Rate {
    fn adjust(&mut self,q:usize,units:&[Vec<u8>]) -> usize {
        let budget=self.bps*units.len() as i64;
        let error=units.iter().map(|v| v.len() as i64).sum::<i64>()*8*self.fps-budget;
        self.debt=(self.debt+error).clamp(-12*self.bps,12*self.bps);
        let change=(14*error/budget).clamp(-12,22)+self.debt/(2*self.bps);
        (q as i64+change).clamp(1,255) as usize
    }
}

/// Quantized 4:2:0 pictures, with a base quantizer index in 1..=255.
pub struct LossyEncoder {
    screen:bool,
    temporal:bool,
    format:Encoder,q:usize,rate:Option<Rate>,anchors:Vec<(usize,Picture)>,next:usize,
}

impl LossyEncoder {
    pub fn new(w:usize,h:usize,depth:usize,q:usize) -> R<Self> {
        let format=Encoder::new(w,h,depth,1)?;
        if depth!=8 && depth!=10 {return Err(unsupported("unsupported_bit_depth","lossy AV1 needs 8 or 10 bits"));}
        if !(1..=255).contains(&q) {return Err(corrupt("invalid_bitstream",&format!("AV1 quantizer {q} outside 1..255")));}
        Ok(Self {screen:false,temporal:false,format,q,rate:None,anchors:Vec::new(),next:0})
    }

    /// Enable two-colour luma palette trials on complete blocks.
    pub fn screen(w:usize,h:usize,depth:usize,q:usize) -> R<Self> {
        let mut encoder=Self::new(w,h,depth,q)?;
        encoder.screen=true;
        Ok(encoder)
    }

    /// Spend a finer quantizer on the key picture and prioritize anchor
    /// quality over non-reference pictures of a pair.
    pub fn temporal(w:usize,h:usize,depth:usize,q:usize) -> R<Self> {
        let mut e=Self::new(w,h,depth,q)?;
        e.temporal=true;
        Ok(e)
    }

    fn picture_q(&self,key:bool,paired:bool) -> usize {
        if !self.temporal || key {return self.q;}
        (self.q+if paired {20} else {8}).min(255)
    }

    /// Target an average number of elementary stream bits per second.
    /// The first frame and each subsequent pair share one quantizer each.
    pub fn with_bitrate(w:usize,h:usize,depth:usize,bps:u32,fps:u32) -> R<Self> {
        if bps==0 || !(1..=1000).contains(&fps) {
            return Err(corrupt("invalid_bitstream",&format!("invalid AV1 rate {bps} bits/s at {fps} fps")));
        }
        let mut enc=Self::new(w,h,depth,130)?;
        enc.rate=Some(Rate {bps:i64::from(bps),fps:i64::from(fps),debt:0});
        Ok(enc)
    }

    pub fn encode(&mut self,raw:&[u8]) -> R<Vec<u8>> {
        if raw.len()!=self.format.frame_bytes() {return Err(corrupt("invalid_bitstream","invalid AV1 picture size"));}
        self.encode_batch(raw).map(|mut v| v.remove(0))
    }

    /// Return one temporal unit per displayed frame. For pairs, store a
    /// hidden anchor first and show it after the bidirectional picture.
    pub fn encode_batch(&mut self,raw:&[u8]) -> R<Vec<Vec<u8>>> {
        let bytes=self.format.frame_bytes();
        if raw.is_empty() || !raw.len().is_multiple_of(bytes) ||
            (self.format.depth==10 && raw.chunks_exact(2).any(|s| s[1]>=4)) {
            return Err(corrupt("invalid_bitstream","invalid AV1 picture size or depth"));
        }
        let mut out=Vec::new();
        let count=raw.len()/bytes;
        while out.len()<count {
            let key=self.next==0;
            if key { self.anchors.clear(); }
            let pair=!key && self.next<255 && out.len()+1<count;
            let slot=self.anchors.first().map_or(0,|v| (v.0+1)%3);
            let mut f=Frame {key,hidden:pair,paired:false,update:1<<slot,
                slots:[self.anchors.first().map_or(0,|v| v.0),self.anchors.get(1).map_or(0,|v| v.0),slot]};
            let refs=[self.anchors.first().map(|v| &v.1),self.anchors.get(1).map(|v| &v.1),None];
            let frame=|j| &raw[bytes*j..bytes*(j+1)];
            let i=out.len();
            let (mut data,anchor)=self.picture(frame(i+usize::from(pair)),f,refs);
            if pair {
                f.hidden=false;
                f.paired=true;
                f.update=0;
                let (b,_rec)=self.picture(frame(i),f,[refs[0],refs[1],Some(&anchor)]);
                data.extend(b);
                out.push(data);
                out.push(Encoder::repeat(slot));
            } else {out.push(data);}
            if let Some(rate)=&mut self.rate { self.q=rate.adjust(self.q,&out[i..]); }
            self.anchors.truncate(1);
            self.anchors.insert(0,(slot,anchor));
            self.next=(self.next+1+usize::from(pair))%256;
        }
        Ok(out)
    }

    fn picture(&self,raw:&[u8],frame:Frame,refs:[Option<&Picture>;3]) -> (Vec<u8>,Picture) {
        let e=&self.format;
        let q=self.picture_q(frame.key,frame.paired);
        let src=Picture::read(e,raw);
        let mut syntax=Syntax::new(&src,q,frame,self.screen);
        let lambda=(transform::step(e.depth,q) as u64).pow(2)/128;
        let shifts=refs.map(|p| p.map_or(Mv::default(),|r| motion::translation(&src,r)));
        let mut s=Search {screen:self.screen.then_some((e.w,e.h)),shifts,src:&src,refs,rec:Picture::blank(e),q,lambda:lambda.max(1)};
        for y in (0..src.h/8).step_by(8) {
            for x in (0..src.w/8).step_by(8) { syntax.tree(&mut s,x,y,8); }
        }
        let strength=q/8;
        let sizes:Vec<_>=syntax.cells.iter().map(|v| v.size*8).collect();
        filter::apply(&mut s.rec,strength,&sizes);
        // Interpolation extends the visible edge, not the transform padding.
        for k in 0..3 {
            let sub=if k==0 {1} else {2};
            let stride=s.rec.stride(k);
            let (w,h)=(e.w.div_ceil(sub),e.h.div_ceil(sub));
            let p=&mut s.rec.planes[k];
            for row in p.chunks_exact_mut(stride).take(h) {
                let v=row[w-1];
                row[w..].fill(v);
            }
            for j in h..p.len()/stride {p.copy_within((h-1)*stride..h*stride,j*stride);}
        }
        (e.lossy_unit(syntax.out.finish(),q,strength,frame,self.screen),s.rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_before_advancing_the_reference_slots() {
        assert!(LossyEncoder::new(8,8,12,1).is_err());
        for q in [0,256] {assert!(LossyEncoder::new(8,8,8,q).is_err());}
        let mut enc=LossyEncoder::new(8,8,10,120).unwrap();
        let mut raw=vec![0;192*3];
        assert!(enc.encode(&raw).is_err());
        assert!(enc.encode_batch(&raw[1..]).is_err());
        raw[575]=4;
        assert!(enc.encode_batch(&raw).is_err());
        assert_eq!(enc.next,0);
        raw[575]=3;
        let data=enc.encode_batch(&raw).unwrap();
        assert_eq!(data.len(),3);
        assert_eq!(data[2],Encoder::repeat(1));
        assert_eq!(enc.anchors.len(),2);
        assert_eq!(enc.next,3);
    }

    #[test]
    fn target_tracks_displayed_frames() {
        for (bps,fps) in [(0,1),(1,0),(1,1001)] {
            assert!(LossyEncoder::with_bitrate(8,8,8,bps,fps).is_err());
        }
        let mut r=Rate {bps:800,fps:25,debt:0};
        assert_eq!(r.adjust(100,&[vec![0;7],vec![0;1]]),100);
        assert_eq!(r.adjust(254,&[vec![0;80]]),255);
        assert_eq!(r.adjust(1,&[vec![0;1]]),1);
        for bps in [1,u32::MAX] {
            let mut enc=LossyEncoder::with_bitrate(8,8,8,bps,1000).unwrap();
            enc.encode(&[128;96]).unwrap();
            assert_eq!(enc.q>130,bps==1);
        }
    }
}

#[test]
fn temporal_quantizers_and_invalid_batches() {
    let mut e=LossyEncoder::temporal(16,16,10,241).unwrap();
    assert_eq!(e.picture_q(true,false),241);
    assert_eq!(e.picture_q(false,false),249);
    assert_eq!(e.picture_q(false,true),255);
    let fixed=LossyEncoder::new(16,16,10,241).unwrap();
    assert_eq!(fixed.picture_q(false,true),241);
    let n=e.format.frame_bytes();
    let good=vec![0;n];
    let mut seed=12u32;
    for i in 0..2048 {
        seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut raw=vec![0;2*n];
        let at=n+2*(seed as usize%(n/2))+1;
        if i%2==0 { raw.truncate(at); } else { raw[at]=4+(seed%251) as u8; }
        assert!(e.encode_batch(&raw).is_err());
        assert_eq!(e.next,0);
    }
    let mut clean=LossyEncoder::temporal(16,16,10,241).unwrap();
    assert_eq!(e.encode(&good).unwrap(),clean.encode(&good).unwrap());
}

#[test]
fn screen_reduces_binary_edge_cost() {
    let mut plain=LossyEncoder::new(64,64,8,10).unwrap();
    let mut screen=LossyEncoder::screen(64,64,8,10).unwrap();
    let mut raw=vec![128;64*64*3/2];
    for (i,v) in raw[..4096].iter_mut().enumerate() {
        *v=if (i%64+2*(i/64))%13<5 {220} else {23};
    }
    let short=screen.encode(&raw).unwrap();
    assert!(short.len()*2<plain.encode(&raw).unwrap().len());
}
