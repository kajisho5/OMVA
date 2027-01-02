//! Picture reconstruction in coded order. Only shown pictures are returned.
use std::sync::{Arc,Mutex};
use super::{invalid,motion::Motion,Plane,feature,header::{Config,Header},residual::Context,Bits,R};

// The two passes in §15 visit macroblocks in raster order on each
// plane. There are no cross-plane edges. For the simple filter only
// luma is visited.
fn deblock(image: &mut [Plane;3], filters: &[super::filter::Filter], cols: usize, simple: bool) -> R<()> {
    let run=|plane:&mut Plane,c| {
        for (y,row) in filters.chunks_exact(cols).enumerate() {
            for (x,f) in row.iter().enumerate() { f.plane(plane,c,x,y); }
        }
    };
    let [y,u,v]=image;
    if simple || filters.len()<2048 || !std::thread::available_parallelism().is_ok_and(|n| n.get()>=2) {
        run(y,0);
        if !simple { run(u,1); run(v,2); }
        return Ok(());
    }
    let fallback=std::thread::scope(|scope| {
        let chroma=std::thread::Builder::new().spawn_scoped(scope,|| { run(u,1); run(v,2); });
        run(y,0);
        match chroma {
            Ok(job) => job.join().map(|_| false).map_err(|_| invalid("chroma worker failed")),
            Err(_) => Ok(true),
        }
    })?;
    if fallback { run(u,1); run(v,2); }
    Ok(())
}

enum Prediction {
    Inter(Motion),
    Intra(super::intra::Intra),
}

struct Mode {
    prediction: Prediction,
    segment: usize,
    skip: bool,
    split: bool,
}

fn read_modes(h:&mut Header, cols:usize, rows:usize, segments:&mut [u8], blocks:&mut Vec<Mode>) -> R<()> {
    let mut motion=vec![Motion::default();cols];
    let mut modes=vec![[0;4];cols];
    for y in 0..rows {
        let mut side=Motion::default();
        let mut corner=Motion::default();
        let mut left=[0;4];
        for x in 0..cols {
            let slot=&mut segments[y*cols+x];
            if let Some(map)=h.map {
                let i=usize::from(h.modes.read(map[0])?);
                *slot=2*i as u8+u8::from(h.modes.read(map[1+i])?);
            }
            let segment=usize::from(*slot);
            let skip=if let Some(p)=h.skip {h.modes.read(p)?} else {false};
            let current=if !h.key && h.modes.read(h.reference[0])? {
                let m=h.inter([&motion[x],&side,&corner],[y,x],[rows,cols])?;
                blocks.push(Mode { prediction:Prediction::Inter(m),segment,skip,split:m.mode==4 });
                m
            } else {
                let m=h.intra(&mut left,&mut modes[x])?;
                blocks.push(Mode { split:m.y==4,prediction:Prediction::Intra(m),segment,skip });
                Motion::default()
            };
            corner=motion[x];
            side=current;
            motion[x]=current;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Coefficients {
    active: Vec<bool>,
    values: Vec<super::residual::Residual>,
}

impl Coefficients {
    fn clear(&mut self) {
        self.active.clear();
        self.values.clear();
    }

    fn read(&mut self, h:&Header, cfg:&Config, b:&mut Bits, modes:&[Mode],
            left:&mut Context, above:&mut [Context]) -> R<()> {
        for (m,top) in modes.iter().zip(above) {
            if m.skip {
                h.skip_residual(m.split,(left,top));
                self.active.push(false);
            } else {
                let (values,nz)=h.residual(cfg,m.segment,b,m.split,(left,top))?;
                self.active.push(nz);
                if nz { self.values.push(values); }
            }
        }
        Ok(())
    }
}

// Each token partition holds every nth row (§9.5). The only state
// passed down a column is the nine nonzero flags, including the most
// recent Y2 even across rows without Y2 (§13). Move groups of columns
// to the next reader as soon as they become available.
fn partitions(h:&Header, cfg:&Config, mut tokens:Vec<Bits>, modes:&[Mode], workers:usize, cache:&Mutex<Vec<Coefficients>>,
              mut reconstruct:impl FnMut(usize,&Coefficients)->R<()>) -> R<()> {
    let cols=cfg.width.div_ceil(16);
    let rows=cfg.height.div_ceil(16);
    let count=tokens.len();
    if workers==0 {
        let mut above=vec![[0;9];cols];
        let mut row=Coefficients::default();
        for (y,blocks) in modes.chunks_exact(cols).enumerate() {
            row.clear();
            row.read(h,cfg,&mut tokens[y%count],blocks,&mut [0;9],&mut above)?;
            reconstruct(y,&row)?;
        }
        return Ok(());
    }
    use std::sync::mpsc::{channel,sync_channel};
    let stopped=|| invalid("VP8 coefficient worker stopped");
    std::thread::scope(|scope| {
        let mut lanes:Vec<Vec<_>>=(0..workers).map(|_| Vec::new()).collect();
        for (i,token) in tokens.into_iter().enumerate() { lanes[i%workers].push(token); }
        let (mut down,above):(Vec<_>,Vec<_>)=(0..workers).map(|_| channel::<Vec<Context>>()).unzip();
        down.rotate_left(1);
        let mut handles=Vec::new();
        let mut queues=Vec::new();
        for (i,((mut lane,send),receive)) in lanes.into_iter().zip(down).zip(above).enumerate() {
            let (ready,output)=sync_channel(3);
            queues.push(output);
            let run=move || -> R<()> {
                let mut serial=if workers==1 {vec![[0;9];cols]} else {Vec::new()};
                for (k,y) in (i..rows).step_by(workers).enumerate() {
                    let token=&mut lane[k%(count/workers)];
                    let mut row=cache.lock().map_err(|_| stopped())?.pop().unwrap_or_default();
                    row.clear();
                    let mut left=[0;9];
                    let blocks=&modes[y*cols..][..cols];
                    if workers==1 {
                        row.read(h,cfg,token,blocks,&mut left,&mut serial)?;
                    } else {
                        for group in blocks.chunks(12) {
                            let mut top=if y==0 { vec![[0;9];group.len()] }
                                else { receive.recv().map_err(|_| stopped())? };
                            row.read(h,cfg,token,group,&mut left,&mut top)?;
                            if y+1<rows { send.send(top).map_err(|_| stopped())?; }
                        }
                    }
                    ready.send(row).map_err(|_| stopped())?;
                }
                Ok(())
            };
            handles.push(std::thread::Builder::new().spawn_scoped(scope,run));
        }
        // Raster order keeps intra prediction independent of scheduling.
        // Dropping all queues also wakes blocked workers on any failure.
        let result=(0..rows).try_for_each(|y| {
            let output=&queues[y%workers];
            let row=output.recv().map_err(|_| stopped())?;
            reconstruct(y,&row)?;
            cache.lock().map_err(|_| stopped())?.push(row);
            Ok(())
        });
        drop(queues);
        let mut outcome=result;
        for handle in handles {
            let joined=handle.ok().and_then(|job| job.join().ok()).unwrap_or_else(|| Err(stopped()));
            outcome=outcome.and(joined);
        }
        outcome
    })
}

pub struct Frame {
    pub source_index: u32,
    pub random_access: bool,
    pub width: usize,
    pub height: usize,
    /// Horizontal and vertical display scaling codes (§9.1).
    pub scale: [u8;2],
    /// Tightly packed Y, U, V in 4:2:0 order.
    pub planes: [Vec<u8>;3],
}

#[derive(Default)]
pub struct Decoder {
    cfg: Config,
    index: u32,
    refs: [Option<Arc<[Plane;3]>>;3],
    segments: Vec<u8>,
    // Scratch only. Reuse the mode grid and the bounded number of
    // coefficient rows exchanged between readers and reconstruction.
    blocks: Vec<Mode>,
    cache: Mutex<Vec<Coefficients>>,
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    pub fn decode(&mut self, data: &[u8]) -> R<Option<Frame>> {
        self.picture(data,true)
    }

    fn picture(&mut self, data:&[u8], parallel:bool) -> R<Option<Frame>> {
        let mut cfg=self.cfg.clone();
        let mut h=cfg.parse(data)?;
        let (width,height)=(cfg.width,cfg.height);
        let cols=width.div_ceil(16);
        let rows=height.div_ceil(16);
        if cols*rows>65536 { return Err(feature(&format!("{width}x{height} exceeds decoder picture budget"))); }
        let mut segments=if h.key {vec![0;cols*rows]} else {self.segments.clone()};
        let mut blocks=std::mem::take(&mut self.blocks);
        blocks.clear();
        if self.cfg.width!=width || self.cfg.height!=height {
            self.cache=Mutex::default();
        }
        // Do not reserve a full mode grid from an unproven frame size.
        if !h.key { blocks.reserve(cols*rows); }
        let mut filters=Vec::with_capacity(cols*rows);
        if let Err(error)=read_modes(&mut h,cols,rows,&mut segments,&mut blocks) {
            // A later mode can be corrupt as well as an earlier token.
            // Preserve the first failing macroblock in raster order.
            let mut tokens=std::mem::take(&mut h.tokens);
            let count=tokens.len();
            let mut above=vec![[0;9];cols];
            let mut row=Coefficients::default();
            for (y,part) in blocks.chunks(cols).enumerate() {
                row.clear();
                row.read(&h,&cfg,&mut tokens[y%count],part,&mut [0;9],&mut above)?;
            }
            return Err(error);
        }
        let mut image=std::array::from_fn(|c| {
            let n=if c==0 {16} else {8};
            Plane::new(cols*n,rows*n)
        });
        let tokens=std::mem::take(&mut h.tokens);
        let workers=if parallel && cols*rows>=2048 &&
            std::thread::available_parallelism().is_ok_and(|n| n.get()>=2) {
            tokens.len().min(4)
        } else {0};
        let result=partitions(&h,&cfg,tokens,&blocks,workers,&self.cache,|y,row| {
            let mut values=row.values.iter();
            for (x,(m,&nz)) in blocks[y*cols..][..cols].iter().zip(&row.active).enumerate() {
                let r=if nz { Some(values.next().ok_or_else(|| invalid("missing coefficient block"))?) } else { None };
                let (reference,adjust)=match &m.prediction {
                    Prediction::Inter(info) => {
                        let src=self.refs[info.reference-1].as_ref().ok_or_else(|| invalid("missing VP8 reference"))?;
                        info.reconstruct(&mut image,src,x,y,h.version,r);
                        (info.reference,Some(match info.mode {0=>1,4=>3,_=>2}))
                    }
                    Prediction::Intra(info) => {
                        info.reconstruct(&mut image,x,y,r);
                        (0,m.split.then_some(0))
                    }
                };
                if h.level!=0 { filters.push(h.filter(&cfg,m.segment,reference,adjust,m.split || nz)); }
            }
            Ok(())
        });
        // A partition reader can encounter a later error first. Replay
        // without workers to report the first one deterministically.
        if workers!=0 && result.is_err() {
            drop((image,filters,blocks));
            return self.picture(data,false);
        }
        result?;
        if h.level!=0 { deblock(&mut image,&filters,cols,h.simple)?; }
        let source_index=self.index;
        self.index=self.index.checked_add(1).ok_or_else(|| feature("too many pictures"))?;
        let image=Arc::new(image);
        self.blocks=blocks;
        self.segments=segments;
        self.cfg=cfg;
        for i in [1,0] {
            if h.copy[i]!=0 {
                let src=if h.copy[i]==1 {0} else {2-i};
                self.refs[i+1]=self.refs[src].clone();
            }
        }
        for (slot,refresh) in self.refs.iter_mut().zip(h.refresh) {
            if refresh { *slot=Some(image.clone()); }
        }
        if !h.show { return Ok(None); }
        let mut owned=Arc::try_unwrap(image);
        let planes=std::array::from_fn(|c| {
            let scale=if c==0 {1} else {2};
            let (w,h)=(width.div_ceil(scale),height.div_ceil(scale));
            match &mut owned {
                Ok(planes) => {
                    let stride=planes[c].stride;
                    let mut dst=std::mem::take(&mut planes[c].pixels);
                    if w!=stride {
                        for y in 1..h { dst.copy_within(y*stride..y*stride+w,y*w); }
                    }
                    dst.truncate(w*h);
                    dst
                }
                Err(planes) => {
                    let src=&planes[c];
                    if w==src.stride { return src.pixels[..w*h].to_vec(); }
                    let mut dst=Vec::with_capacity(w*h);
                    for row in src.pixels.chunks_exact(src.stride).take(h) {
                        dst.extend_from_slice(&row[..w]);
                    }
                    dst
                }
            }
        });
        Ok(Some(Frame { source_index,random_access:h.key,width,height,scale:self.cfg.scale,planes }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_rows_and_worker_errors() {
        let mut key=[0;106];
        key[..10].copy_from_slice(&[16,8,0,0x9d,1,42,16,0,16,0]);
        let mut cfg=Config::default();
        let h=cfg.parse(&key).unwrap();
        cfg.width=577;
        cfg.height=241;
        let count=cfg.width.div_ceil(16)*cfg.height.div_ceil(16);
        let modes:Vec<_>=(0..count).map(|i| Mode {
            prediction:Prediction::Inter(Motion::default()),segment:0,skip:i%7==0,split:i%3==0,
        }).collect();
        let cache=Mutex::default();
        for n in [1,2,4,8] {
            let run=|workers,broken:bool,stop:bool| {
                let mut bytes=vec![vec![0;4096];n];
                for (i,part) in bytes.iter_mut().enumerate() {
                    part[0]=if i%2==0 { 200 } else { 0 };
                }
                if broken { bytes[n-1].truncate(1); }
                let tokens=bytes.iter().map(|part| Bits::new(part).unwrap()).collect();
                let mut seen=Vec::new();
                partitions(&h,&cfg,tokens,&modes,workers,&cache,|y,row| {
                    if stop && y==1 { return Err(invalid("test output failure")); }
                    seen.push((y,row.active.clone(),row.values.clone()));
                    Ok(())
                })?;
                R::Ok(seen)
            };
            let workers=n.min(4);
            let expected=run(0,false,false).unwrap();
            assert_eq!(expected.len(),16);
            let actual=run(workers,false,false).unwrap();
            assert!(actual==expected);
            assert!(run(workers,true,false).is_err());
            assert!(run(workers,false,true).is_err());
        }
    }

    #[test]
    fn an_earlier_token_error_precedes_a_later_mode_error() {
        // Both partitions are too short for a 256x256 key frame.
        let mut key=vec![16,4,0,0x9d,1,42,0,1,0,1];
        key.resize(43,0);
        let error=Decoder::new().decode(&key).err().unwrap();
        assert!(error.message.ends_with("at bit 8"),"{}",error.message);
        key.resize(1024,0);
        let error=Decoder::new().decode(&key).err().unwrap();
        assert!(error.message.ends_with("at bit 256"),"{}",error.message);
    }

    #[test]
    fn zero_intervals() {
        // The lower endpoint chooses the first branch everywhere. Each
        // block starts with EOB and the chroma uses boundary DC.
        let mut key=vec![16,8,0,0x9d,1,42,15,0,11,0];
        key.resize(106,0);
        let mut d=Decoder::new();
        let mut inter=vec![0;99];
        inter[..3].copy_from_slice(&[17,8,0]);
        assert!(d.decode(&inter).is_err());
        let f=d.decode(&key).unwrap().unwrap();
        assert_eq!((f.width,f.height,f.source_index),(15,11,0));
        assert!(f.random_access);
        assert_eq!(f.planes,[[vec![128;60],vec![129;105]].concat(),vec![128;48],vec![128;48]]);
        key[6]=0;
        assert!(d.decode(&key).is_err());
        key[6]=16;
        key[3]=0;
        assert!(d.decode(&key).is_err());
        key[3]=0x9d;
        key[0]=0;
        assert!(d.decode(&key).unwrap().is_none());
        let f=d.decode(&inter).unwrap().unwrap();
        assert_eq!((f.width,f.height,f.source_index),(16,11,2));
        assert!(!f.random_access);
        assert_eq!(f.planes[0],[128;176]);
    }
}
