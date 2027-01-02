//! Picture reconstruction in coded order. Only shown pictures are returned.
use std::sync::Arc;
use super::{invalid,motion::Motion,Plane,feature,header::Config,R};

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
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    pub fn decode(&mut self, data: &[u8]) -> R<Option<Frame>> {
        let mut cfg=self.cfg.clone();
        let mut h=cfg.parse(data)?;
        let (width,height)=(cfg.width,cfg.height);
        let cols=width.div_ceil(16);
        let rows=height.div_ceil(16);
        if cols*rows>65536 { return Err(feature(&format!("{width}x{height} exceeds decoder picture budget"))); }
        let mut image=std::array::from_fn(|c| {
            let n=if c==0 {16} else {8};
            Plane::new(cols*n,rows*n)
        });
        let mut segments=if h.key {vec![0;cols*rows]} else {self.segments.clone()};
        let mut motion=vec![Motion::default();cols];
        let mut modes=vec![[0;4];cols];
        let mut coeff=vec![[0;9];cols];
        let mut filters=Vec::with_capacity(cols*rows);
        for y in 0..rows {
            let mut side=Motion::default();
            let mut corner=Motion::default();
            let mut left=[0;4];
            let mut ctx=[0;9];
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
                    let split=m.mode==4;
                    let (r,nz)=h.residual(&cfg,segment,y,split,skip,(&mut ctx,&mut coeff[x]))?;
                    let src=self.refs[m.reference-1].as_ref().ok_or_else(|| invalid("missing VP8 reference"))?;
                    m.reconstruct(&mut image,src,x,y,h.version,&r);
                    let adjust=match m.mode {0=>1,4=>3,_=>2};
                    filters.push(h.filter(&cfg,segment,m.reference,Some(adjust),split || nz));
                    m
                } else {
                    let m=h.intra(&mut left,&mut modes[x])?;
                    let split=m.y==4;
                    let (r,nz)=h.residual(&cfg,segment,y,split,skip,(&mut ctx,&mut coeff[x]))?;
                    m.reconstruct(&mut image,x,y,&r);
                    filters.push(h.filter(&cfg,segment,0,split.then_some(0),split || nz));
                    Motion::default()
                };
                corner=motion[x];
                side=current;
                motion[x]=current;
            }
        }
        for (i,f) in filters.iter().enumerate() { f.apply(&mut image,i%cols,i/cols); }
        let source_index=self.index;
        self.index=self.index.checked_add(1).ok_or_else(|| feature("too many pictures"))?;
        let image=Arc::new(image);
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
        let planes=std::array::from_fn(|c| {
            let scale=if c==0 {1} else {2};
            let (w,h)=(width.div_ceil(scale),height.div_ceil(scale));
            let mut dst=Vec::with_capacity(w*h);
            for row in image[c].pixels.chunks_exact(image[c].stride).take(h) {
                dst.extend_from_slice(&row[..w]);
            }
            dst
        });
        Ok(Some(Frame { source_index,random_access:h.key,width,height,scale:self.cfg.scale,planes }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
