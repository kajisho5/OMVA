//! Lossy 4:2:0 picture coding. Reconstructed, not source, samples form
//! the reference neighbourhood for each subsequent coding unit.
use super::{bad,headers,quant,residual::Contexts,stuff,Cabac,Format,State,R,unsupported};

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
struct Cell { mode:u8, split:bool }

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
        self.set(b.area,Some(Cell { mode:b.mode,split:b.area.n==16 }));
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
}

fn candidates(a:u8,b:u8) -> [u8;3] {
    if a==b {
        if a<2 { [0,1,26] } else { [a,2+(a+29)%32,2+(a-1)%32] }
    } else {
        [a,b,if a!=0 && b!=0 {0} else if a!=1 && b!=1 {1} else {26}]
    }
}

#[derive(Clone)]
struct Model { ctx:Contexts, split:[State;3] }

impl Block {
    fn write(&self, c:&mut Cabac, m:&mut Model) {
        let ctx=&mut m.ctx;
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
        let flags=self.planes.each_ref().map(|p| !p.levels.is_empty());
        for flag in &flags[1..] { c.decision(&mut ctx.cbf[1],*flag); }
        c.decision(&mut ctx.cbf[0],flags[0]);
        for (k,p) in self.planes.iter().enumerate() {
            if flags[k] { ctx.block(c,&p.levels,self.area.plane(k).n,k!=0); }
        }
    }

    fn distortion(&self) -> u64 { self.planes.iter().map(|p| p.distortion).sum() }
}

struct Search<'a> {
    source:&'a Picture, canvas:Canvas, qp:u32, lambda:u64,
}

impl Search<'_> {
    fn trial(&self,a:Area,mode:u8) -> Block {
        let (x,y)=(a.x as isize,a.y as isize);
        let left=self.canvas.neighbour(x-1,y).map_or(1,|v| v.mode);
        let above=if a.y%32==0 {1} else {self.canvas.neighbour(x,y-1).map_or(1,|v| v.mode)};
        let depth=self.source.depth;
        let planes=std::array::from_fn(|k| {
            let n=a.plane(k).n;
            let target=self.source.patch(a,k);
            let mut samples=self.canvas.intra(a,k,mode);
            let diff:Vec<_>=target.iter().zip(&samples).map(|(v,p)| v-p).collect();
            let mut levels=quant::encode(&diff,n,depth,self.qp,k!=0);
            if levels.iter().all(|&v| v==0) { levels.clear(); }
            else {
                let inv=quant::decode(&levels,n,depth,self.qp,k!=0);
                for (v,r) in samples.iter_mut().zip(inv) { *v=(*v+r).clamp(0,(1<<depth)-1); }
            }
            let distortion=target.iter().zip(&samples).map(|(v,p)| (v-p).pow(2) as u64).sum();
            Plane { levels,samples,distortion }
        });
        Block { area:a,mode,planes,mpm:candidates(left,above) }
    }

    fn choose(&self, a:Area, c:&mut Cabac, m:&Model) -> Block {
        let mut trials=[1,0,10,26].into_iter().map(|mode| {
            let b=self.trial(a,mode);
            let mark=c.mark();
            b.write(c,&mut m.clone());
            let cost=b.distortion()+self.lambda*c.position() as u64;
            c.rewind(mark);
            (cost,b)
        });
        let mut best=trials.next().unwrap();
        for test in trials { if test.0<best.0 { best=test; } }
        best.1
    }

    fn tree(&mut self,a:Area,c:&mut Cabac,m:&mut Model) {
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
        let mut split=0;
        for i in 0..4 {
            let part=Area { x:a.x+16*(i%2),y:a.y+16*(i/2),n:16 };
            let b=self.choose(part,c,m);
            b.write(c,m);
            split+=b.distortion();
            self.canvas.commit(&b);
        }
        if cost<=split+self.lambda*c.position() as u64 {
            c.rewind(mark);
            *m=old;
            c.decision(&mut m.split[idx],false);
            whole.write(c,m);
            self.canvas.commit(&whole);
        }
    }
}

/// 4:2:0 encoder with an explicit luma quantization parameter.
pub struct LossyEncoder { format:Format, qp:u32 }

impl LossyEncoder {
    pub fn new(format:Format,qp:u32) -> R<Self> {
        format.sizes()?;
        if !matches!(format.depth,8|10) || format.chroma_format!=1 {
            return Err(unsupported("unsupported_codec","lossy HEVC requires 4:2:0 at 8 or 10 bits"));
        }
        if qp>51 { return Err(bad("HEVC QP outside 0..51")); }
        Ok(Self { format,qp })
    }

    pub fn encode(&mut self,planes:&[&[u16]]) -> R<Vec<u8>> {
        let f=self.format;
        f.validate(planes)?;
        let src=Picture::read(f,planes);
        let (out,_)=self.picture(&src);
        Ok(out)
    }

    fn picture(&self,src:&Picture) -> (Vec<u8>,Picture) {
        let mut out=Vec::new();
        let mut c=Cabac::new(headers::lossy(&mut out,self.format,self.qp));
        let qp=self.qp as i32;
        let mut m=Model { ctx:Contexts::init(0,qp,true),split:[139,141,157].map(|v| State::new(v,qp)) };
        let lambda=(([16u64,20,25][self.qp as usize%3]<<(self.qp/3+2*(src.depth-8)))>>9).max(1);
        let mut search=Search { source:src,canvas:Canvas::new(self.format),qp:self.qp,lambda };
        for y in (0..src.height).step_by(32) {
            for x in (0..src.width).step_by(32) {
                search.tree(Area { x,y,n:32 },&mut c,&mut m);
                c.terminate(x+32==src.width && y+32==src.height);
            }
        }
        let start=out.len()+4;
        c.stream.nal(&mut out,20);
        stuff(&mut out,start,c.bins,(src.width*src.height*3/2) as u64*u64::from(src.depth));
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
        s.set(Area {x:0,y:0,n:32},Some(Cell {mode:1,split:true}));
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
            let (b,r)=LossyEncoder::new(format(),q).unwrap().picture(&src);
            (b.len(),r.planes[0].iter().zip(&y).map(|(v,t)| (*v-i32::from(*t)).pow(2)).sum::<i32>())
        };
        let (b1,d1)=result(10);
        let (b2,d2)=result(42);
        assert!(b1>b2 && d1<d2);
    }
}
