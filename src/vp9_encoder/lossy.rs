//! Quantized VP9 4:2:0 with closed-loop prediction.
use super::{coeff,Encoder,filter,header::{self,Frame},inter::{self,Entry},
    lossy_tables as lt,motion::{self,Mv},tables,transform,Writer};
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

}

struct Plane {
    samples:Vec<i32>,
    // Transform blocks in raster order, coefficients in natural order.
    levels:Vec<i32>,
}

struct Block { entry:Entry,a:Area,mode:usize,planes:[Plane;3],cost:u64 }

struct Search<'a> {
    src:&'a Picture, refs:[Option<&'a Picture>;3], rec:Picture, q:usize, lambda:u64,
}

impl Search<'_> {
    fn trial(&self,a:Area,mode:usize,target:&[Vec<i32>;3],entry:Entry,price:u64)->Block {
        let mut cost=self.lambda*price;
        let planes=std::array::from_fn(|k| {
            let Area{x,y,n}=a.plane(k);
            let m=if k==0 {mode} else {0};
            let tx=n.min(8);
            let intra=entry.refs[0]==0;
            let mut samples=if intra {vec![0;n*n]} else {
                let refs=std::array::from_fn(|i| {
                    let r=entry.refs[i].checked_sub(1)?;
                    self.refs[r].map(|p| (p,entry.mv[i]))
                });
                motion::predict(refs,a,k)
            };
            let mut levels=Vec::with_capacity(n*n);
            for j in (0..n).step_by(tx) {
                for i in (0..n).step_by(tx) {
                    let start=j*n+i;
                    if intra {
                        let mut left=[0;8];
                        let mut top=[0;8];
                        let stride=self.rec.stride(k);
                        let p=&self.rec.planes[k];
                        for t in 0..tx {
                            if x+i>0 {
                                left[t]=if i==0 {p[(y+j+t)*stride+x-1]} else {samples[start+t*n-1]};
                            }
                            if y+j>0 {
                                top[t]=if j==0 {p[(y-1)*stride+x+i+t]} else {samples[start-n+t]};
                            }
                        }
                        let count=((x+i>0) as i32+(y+j>0) as i32)*tx as i32;
                        let dc=if count==0 {1<<(self.src.depth-1)} else {
                            (left.iter().chain(&top).sum::<i32>()+count/2)/count
                        };
                        for (r,&l) in left.iter().enumerate().take(tx) {
                            let row=&mut samples[start+n*r..][..tx];
                            if m==1 {row.copy_from_slice(&top[..tx]);}
                            else {row.fill(if m==2 {l} else {dc});}
                        }
                    }
                    let mut diff=[0;64];
                    for r in 0..tx {
                        for c in 0..tx {
                            let pos=start+r*n+c;
                            diff[r*tx+c]=target[k][pos]-samples[pos];
                        }
                    }
                    let diff=&diff[..tx*tx];
                    let skip=diff.iter().map(|x| (x*x) as u64).sum::<u64>();
                    // A nonzero token costs at least three units.
                    if skip<=3*self.lambda {
                        cost+=skip;
                        levels.resize(levels.len()+tx*tx,0);
                        continue;
                    }
                    let q=transform::encode(diff,tx,self.src.depth,self.q,m);
                    let rate=q.iter().filter(|&&v|v!=0).map(|v| 3+u64::from(v.unsigned_abs().ilog2())).sum::<u64>();
                    if rate!=0 && self.lambda*rate<skip {
                        let mut decoded=transform::decode(&q,tx,self.src.depth,self.q,m);
                        let mut score=rate*self.lambda;
                        for (t,v) in decoded.iter_mut().enumerate() {
                            let pos=start+t/tx*n+t%tx;
                            *v=(*v+samples[pos]).clamp(0,(1<<self.src.depth)-1);
                            let delta=*v-target[k][pos];
                            score+=(delta*delta) as u64;
                        }
                        if score<skip {
                            for (r,row) in decoded.chunks_exact(tx).enumerate() {
                                samples[start+r*n..][..tx].copy_from_slice(row);
                            }
                            cost+=score;
                            levels.extend(q);
                            continue;
                        }
                    }
                    cost+=skip;
                    levels.resize(levels.len()+tx*tx,0);
                }
            }
            Plane {samples,levels}
        });
        Block {entry,a,mode,planes,cost}
    }

    fn choose(&self,a:Area,grid:&[Entry])->Block {
        let target=std::array::from_fn(|k| self.src.patch(a,k));
        let intra=Entry {n:a.n,..Entry::default()};
        let paired=self.refs[2].is_some();
        // The zero vector on LAST costs three units. No other trial
        // has a lower rate and none can improve on zero distortion.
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
                return Block {a,mode:0,planes,cost:3*self.lambda,entry:Entry {refs:[1,0],..intra}};
            }
        }
        let mut best=self.trial(a,0,&target,intra,if self.refs[0].is_none() {3} else {6});
        let mut vectors=[Mv::default();3];
        for (i,&pic) in self.refs.iter().enumerate() {
            let Some(pic)=pic else {continue};
            let zero=Entry {refs:[i+1,0],..intra};
            let v=self.trial(a,0,&target,zero,3+i as u64);
            if v.cost<best.cost {best=v;}
            if best.cost==3*self.lambda {return best;}
            let pred=inter::predictor(grid,self.src.w/8,a.x/8,a.y/8,a.n,i+1,paired);
            let mv=motion::search(&target[0],pic,a,pred,self.lambda);
            vectors[i]=mv;
            if mv!=Mv::default() {
                let bits=|v:i32| if v==0 {0} else {3+u64::from(v.unsigned_abs().ilog2())};
                let rate=4+bits(mv.0-pred.0)+bits(mv.1-pred.1);
                let entry=Entry {mv:[mv,Mv::default()],new:true,..zero};
                let trial=self.trial(a,0,&target,entry,rate);
                if trial.cost<best.cost {best=trial;}
            }
        }
        if paired {
            let avg=Entry {refs:[1,3],..intra};
            let v=self.trial(a,0,&target,avg,6);
            if v.cost<best.cost {best=v;}
            let mv=[vectors[0],vectors[2]];
            if mv!=avg.mv {
                let b=self.trial(a,0,&target,Entry {mv,new:true,..avg},20);
                if b.cost<best.cost {best=b;}
            }
        }
        for (m,available) in [(1,a.y>0),(2,a.x>0)] {
            if !available {continue;}
            let b=self.trial(a,m,&target,intra,7);
            if b.cost<best.cost {best=b;}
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

#[derive(Clone,Copy,Default)]
struct Cell {skip:bool,mode:usize,nz:[u8;3]}

struct Syntax {
    out:Writer,grid:Vec<Entry>,cells:Vec<Cell>,frame:Frame,cols:usize,rows:usize,depth:usize,
}

impl Syntax {
    fn new(src:&Picture,frame:Frame)->Self {
        let (cols,rows)=(src.w/8,src.h/8);
        Self {out:Writer::new(),grid:vec![Entry::default();cols*rows],
            cells:vec![Cell::default();cols*rows],frame,cols,rows,depth:src.depth}
    }

    fn write(&mut self,b:Block) {
        let (x,y,n)=(b.a.x/8,b.a.y/8,b.a.n/8);
        let idx=y*self.cols+x;
        let above=if y==0 {Cell::default()} else {self.cells[idx-self.cols]};
        let left=if x==0 {Cell::default()} else {self.cells[idx-1]};
        let skip=b.planes.iter().all(|p| p.levels.iter().all(|&v| v==0));
        self.out.bit(tables::SKIP[above.skip as usize+left.skip as usize],skip);
        let inter=b.entry.refs[0]!=0;
        if !self.frame.key {
            let a=y!=0 && self.grid[idx-self.cols].refs[0]==0;
            let l=x!=0 && self.grid[idx-1].refs[0]==0;
            let ctx=if x==0 || y==0 {2*(a||l) as usize} else if a && l {3} else {(a||l) as usize};
            self.out.bit(lt::IS_INTER[ctx],inter);
        }
        if inter {
            inter::write(&mut self.out,&self.grid,self.cols,x,y,b.entry,self.frame.paired);
        } else {
            let (p,uv):(&[u8],_)=if self.frame.key {
                (&lt::KEY_Y[above.mode][left.mode],lt::KEY_UV[b.mode])
            } else {(&lt::Y[n],lt::UV[b.mode])};
            self.out.bit(p[0],b.mode!=0);
            if b.mode!=0 {
                self.out.bit(p[1],true);
                self.out.bit(p[2],b.mode!=1);
                if b.mode==2 {
                    self.out.bit(p[3],false);
                    self.out.bit(p[4],false);
                }
            }
            self.out.bit(uv,false);
        }

        for j in 0..n {
            let start=idx+j*self.cols;
            self.grid[start..start+n].fill(b.entry);
            self.cells[start..start+n].fill(Cell {skip,mode:b.mode,nz:[0;3]});
        }
        if skip {return;}
        for (k,p) in b.planes.iter().enumerate() {
            let step=if k==0 {1} else {n};
            let tx=b.a.plane(k).n.min(8);
            let mut blocks=p.levels.chunks_exact(tx*tx);
            for j in (0..n).step_by(step) {
                for i in (0..n).step_by(step) {
                    let cur=idx+j*self.cols+i;
                    let mut a=0;
                    let mut l=0;
                    for t in 0..step {
                        if y+j>0 {a|=self.cells[cur+t-self.cols].nz[k];}
                        if x+i>0 {l|=self.cells[cur+t*self.cols-1].nz[k];}
                    }
                    let mode=if k==0 {b.mode} else {0};
                    let nz=coeff::quantized(&mut self.out,blocks.next().unwrap(),k,self.depth,(a+l) as usize,mode,inter);
                    for v in 0..step {
                        for u in 0..step {self.cells[cur+v*self.cols+u].nz[k]=nz;}
                    }
                }
            }
        }
    }

    fn partition(&mut self,x:usize,y:usize,n:usize,split:bool) {
        let i=y*self.cols+x;
        let a=y!=0 && self.grid[i-self.cols].n<n*8;
        let l=x!=0 && self.grid[i-1].n<n*8;
        let ctx=4*n.ilog2() as usize+2*l as usize+a as usize;
        let p=if self.frame.key {tables::PARTITION[ctx]} else {lt::PARTITION[ctx]};
        let cols=x+n/2<self.cols;
        let rows=y+n/2<self.rows;
        if cols && rows {
            self.out.bit(p[0],split);
            if !split {return;}
        }
        if cols {self.out.bit(p[1],true);}
        if rows {self.out.bit(p[2],true);}
    }
    fn tree(&mut self,s:&mut Search,x:usize,y:usize,n:usize) {
        if x>=self.cols || y>=self.rows {return;}
        let a=Area{x:x*8,y:y*8,n:n*8};
        if n==1 {
            let b=s.choose(a,&self.grid);
            s.commit(&b);
            self.partition(x,y,n,false);
            self.write(b);
        } else if n==2 && x+1<self.cols && y+1<self.rows {
            let whole=s.choose(a,&self.grid);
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
                let b=s.choose(Area{x:a.x+(i%2)*8,y:a.y+(i/2)*8,n:8},&self.grid);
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
    format:Encoder,q:usize,rate:Option<Rate>,anchors:Vec<(usize,Picture)>,next:usize,
}

impl LossyEncoder {
    pub fn new(w:usize,h:usize,depth:usize,q:usize) -> R<Self> {
        let format=Encoder::new(w,h,depth,1)?;
        if depth!=8 && depth!=10 {return Err(unsupported("unsupported_bit_depth","lossy VP9 needs 8 or 10 bits"));}
        if !(1..=255).contains(&q) {return Err(corrupt("invalid_bitstream",&format!("VP9 quantizer {q} outside 1..255")));}
        Ok(Self {format,q,rate:None,anchors:Vec::new(),next:0})
    }

    /// Target an average number of elementary stream bits per second.
    /// The first frame and each subsequent pair share one quantizer each.
    pub fn with_bitrate(w:usize,h:usize,depth:usize,bps:u32,fps:u32) -> R<Self> {
        if bps==0 || !(1..=1000).contains(&fps) {
            return Err(corrupt("invalid_bitstream",&format!("invalid VP9 rate {bps} bits/s at {fps} fps")));
        }
        let mut enc=Self::new(w,h,depth,130)?;
        enc.rate=Some(Rate {bps:i64::from(bps),fps:i64::from(fps),debt:0});
        Ok(enc)
    }

    pub fn encode(&mut self,raw:&[u8]) -> R<Vec<u8>> {
        if raw.len()!=self.format.frame_bytes() {return Err(corrupt("invalid_bitstream","invalid VP9 picture size"));}
        self.encode_batch(raw).map(|mut v| v.remove(0))
    }

    /// Return one IVF packet per displayed frame. For pairs, store a
    /// hidden anchor first and show it after the bidirectional picture.
    pub fn encode_batch(&mut self,raw:&[u8]) -> R<Vec<Vec<u8>>> {
        let bytes=self.format.frame_bytes();
        if raw.is_empty() || !raw.len().is_multiple_of(bytes) ||
            (self.format.depth==10 && raw.as_chunks::<2>().0.iter().any(|s| s[1]>=4)) {
            return Err(corrupt("invalid_bitstream","invalid VP9 picture size or depth"));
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
            let (data,anchor)=self.picture(frame(i+usize::from(pair)),f,refs);
            if pair {
                f.hidden=false;
                f.paired=true;
                f.update=0;
                let (b,_rec)=self.picture(frame(i),f,[refs[0],refs[1],Some(&anchor)]);
                out.push(header::pair(data,b));
                out.push(self.format.redisplay(slot));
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
        let src=Picture::read(e,raw);
        let mut syntax=Syntax::new(&src,frame);
        let lambda=(transform::step(e.depth,self.q) as u64).pow(2)/128;
        let mut s=Search {src:&src,refs,rec:Picture::blank(e),q:self.q,lambda:lambda.max(1)};
        for y in (0..src.h/8).step_by(8) {
            for x in (0..src.w/8).step_by(8) { syntax.tree(&mut s,x,y,8); }
        }
        let strength=self.q/8;
        let sizes:Vec<_>=syntax.grid.iter().map(|v| v.n).collect();
        let skip:Vec<_>=syntax.cells.iter().zip(&syntax.grid).map(|(c,b)| c.skip && b.refs[0]!=0).collect();
        filter::apply(&mut s.rec,strength,&sizes,&skip);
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
        (e.quantized(syntax.out.finish(),self.q,strength,frame),s.rec)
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
        assert_eq!(data[2],enc.format.redisplay(1));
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
