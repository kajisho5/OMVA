use super::{bad,Format::{self,*},Planes,R};

/// Byte offset of the first stored row and distance between stored rows.
/// For bottom-up storage the first stored row is the last visible line.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Rows { pub offset:usize,pub stride:usize,pub bottom_up:bool }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Layout { pub main:Rows,pub uv:Option<Rows> }

impl Layout {
    /// Consecutive planes, each with its own optional trailing row padding.
    pub fn new(stride:usize,height:usize,uv_stride:Option<usize>,bottom_up:bool) -> R<Self> {
        let offset = stride.checked_mul(height).ok_or_else(|| bad("raw plane offset overflow"))?;
        Ok(Self { main:Rows { offset:0,stride,bottom_up },uv:uv_stride.map(|stride| Rows { offset,stride,bottom_up }) })
    }
}

impl Rows {
    fn bounds(self,width:usize,n:usize,len:usize) -> R<std::ops::Range<usize>> {
        let end = self.stride.checked_mul(n-1).and_then(|v| self.offset.checked_add(v))
            .and_then(|v| v.checked_add(width));
        if self.stride<width { return Err(bad("row stride shorter than active bytes")); }
        Ok(self.offset..end.filter(|&x| x<=len).ok_or_else(|| bad("raw plane outside frame"))?)
    }

    fn at(self,y:usize,h:usize) -> usize {
        self.offset+self.stride*if self.bottom_up { h-1-y } else { y }
    }
}

impl Format {
    /// Bytes used by a single row, excluding any whole padding words.
    pub fn row_bytes(self,w:usize) -> R<usize> {
        self.sizes(w,2)?;
        Ok(match self {
            R210|R10k => 4*w,
            V210 => (2*w).div_ceil(3)*4,
            Uyvy|Yuy2|P010 => 2*w,
            Nv12 => w,
        })
    }

    fn walk(self,w:usize,h:usize,layout:Layout,len:usize,mut row:impl FnMut(usize,usize,usize)) -> R<()> {
        let (_,_,size) = self.sizes(w,h)?;
        let active = self.row_bytes(w)?;
        let pitch = if self==V210 { size/h } else { active };
        let range = layout.main.bounds(active,h,len)?;
        if layout.uv.is_some()!=matches!(self,Nv12|P010) { return Err(bad("unexpected number of raw planes")); }
        if let Some(uv) = layout.uv {
            let other = uv.bounds(active,h/2,len)?;
            if other.start<range.end && range.start<other.end { return Err(bad("overlapping raw planes")); }
        }
        for y in 0..h { row(pitch*y,layout.main.at(y,h),active); }
        if let Some(uv) = layout.uv {
            for y in 0..h/2 { row(pitch*(h+y),uv.at(y,h/2),active); }
        }
        Ok(())
    }

    /// Ignore row padding. Reserved bits within a sample word are still checked.
    pub fn unpack_rows(self,w:usize,h:usize,layout:Layout,src:&[u8]) -> R<Planes> {
        let (_,_,size) = self.sizes(w,h)?;
        self.walk(w,h,layout,src.len(),|_,_,_| ())?;
        let mut packed = vec![0;size];
        self.walk(w,h,layout,src.len(),|to,from,n| packed[to..to+n].copy_from_slice(&src[from..from+n]))?;
        self.unpack(w,h,&packed)
    }

    /// Leave destination padding, leading bytes and plane gaps intact.
    pub fn pack_rows(self,w:usize,h:usize,p:[&[u16];3],layout:Layout,dst:&mut [u8]) -> R<()> {
        let packed = self.pack(w,h,p)?;
        self.walk(w,h,layout,dst.len(),|from,to,n| dst[to..to+n].copy_from_slice(&packed[from..from+n]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn different_pitches_and_guards() {
        for fmt in [R210,R10k,V210,Uyvy,Yuy2,Nv12,P010] {
            for bottom_up in [false,true] {
                let (n,c,_) = fmt.sizes(14,6).unwrap();
                let p = [n,c,c].map(|n| (0..n as u16).collect::<Vec<_>>());
                let active = fmt.row_bytes(14).unwrap();
                let second = matches!(fmt,Nv12|P010);
                let layout = Layout { main:Rows { offset:4,stride:active+7,bottom_up },
                    uv:second.then_some(Rows { offset:500,stride:active+19,bottom_up }) };
                let mut dst = [0xcf;800];
                fmt.pack_rows(14,6,p.each_ref().map(Vec::as_slice),layout,&mut dst).unwrap();
                for i in 0..6 {
                    let tail = 4+(active+7)*i+active;
                    assert_eq!(&dst[tail..tail+7],&[0xcf;7]);
                    let src = fmt.pack(14,6,p.each_ref().map(Vec::as_slice)).unwrap();
                    let start = (if bottom_up { 5-i } else { i })*if fmt==V210 { 128 } else { active };
                    assert_eq!(&dst[tail-active..tail],&src[start..start+active]);
                }
                assert_eq!(fmt.unpack_rows(14,6,layout,&dst).unwrap(),p);
                let mut broken = layout;
                broken.main.stride = usize::MAX;
                assert!(fmt.unpack_rows(14,6,broken,&dst).is_err());
                broken.main.stride = active-1;
                assert!(fmt.unpack_rows(14,6,broken,&dst).is_err());
            }
        }
    }
}
