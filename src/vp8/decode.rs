//! Picture reconstruction in coded order. Only shown pictures are returned.
use super::{Plane,feature,header::Config,R};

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
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    pub fn decode(&mut self, data: &[u8]) -> R<Option<Frame>> {
        let mut cfg=self.cfg.clone();
        let mut h=cfg.parse(data)?;
        if !h.key { return Err(feature("inter prediction")); }
        let (width,height)=(cfg.width,cfg.height);
        let cols=width.div_ceil(16);
        let rows=height.div_ceil(16);
        if cols*rows>65536 { return Err(feature(&format!("{width}x{height} exceeds decoder picture budget"))); }
        let mut image=std::array::from_fn(|c| {
            let n=if c==0 {16} else {8};
            Plane::new(cols*n,rows*n)
        });
        let mut modes=vec![[0;4];cols];
        let mut coeff=vec![[0;9];cols];
        let mut filters=Vec::with_capacity(cols*rows);
        for y in 0..rows {
            let mut left=[0;4];
            let mut ctx=[0;9];
            for x in 0..cols {
                let segment=if let Some(map)=h.map {
                    let i=usize::from(h.modes.read(map[0])?);
                    2*i+usize::from(h.modes.read(map[1+i])?)
                } else {0};
                let skip=if let Some(p)=h.skip {h.modes.read(p)?} else {false};
                let m=h.intra(&mut left,&mut modes[x])?;
                let split=m.y==4;
                let (residual,nz)=h.residual(&cfg,segment,y,split,skip,(&mut ctx,&mut coeff[x]))?;
                m.reconstruct(&mut image,x,y,&residual);
                filters.push(h.filter(&cfg,segment,0,split.then_some(0),split || nz));
            }
        }
        for (i,f) in filters.iter().enumerate() { f.apply(&mut image,i%cols,i/cols); }
        let source_index=self.index;
        self.index=self.index.checked_add(1).ok_or_else(|| feature("too many pictures"))?;
        self.cfg=cfg;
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
