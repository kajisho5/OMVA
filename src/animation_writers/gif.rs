//! GIF89a §§18–23, 26 and Appendix F:
//! https://www.w3.org/Graphics/GIF/spec-gif89a.txt
use super::*;
use crate::gif::{Frame,Image};
mod palette;

#[derive(Clone,Copy,Default,Debug,PartialEq,Eq)]
struct Rect {
    left:usize,
    top:usize,
    right:usize,
    bottom:usize,
}

impl Rect {
    fn contains(self,x:usize,y:usize) -> bool {
        x>=self.left && x<self.right && y>=self.top && y<self.bottom
    }

    fn add(&mut self,x:usize,y:usize) {
        self.left=self.left.min(x);
        self.top=self.top.min(y);
        self.right=self.right.max(x+1);
        self.bottom=self.bottom.max(y+1);
    }

    fn width(self) -> usize { self.right-self.left }
    fn height(self) -> usize { self.bottom-self.top }
}

fn validate(img:&Image) -> R<bool> {
    let (w,h,n)=(img.width,img.height,img.frames.len());
    if w==0 || h==0 || n==0 { return Err(invalid("GIF needs a nonempty screen and at least one frame")); }
    // Same limits as the GIF decoder. Check these before multiplying.
    if w>65535 || h>65535 || n>65536 || w>(1<<26)/h/n {
        return Err(unsupported("GIF exceeds 16-bit dimensions, 64 Mi pixels or 65536 frames"));
    }
    let mut transparent=false;
    for (i,f) in img.frames.iter().enumerate() {
        if f.rgba.len()!=w*h*4 { return Err(invalid(&format!("wrong RGBA length in GIF frame {i}"))); }
        for (pos,p) in f.rgba.chunks_exact(4).enumerate() {
            match p[3] {
                0=>transparent=true,
                255=>(),
                a=>return Err(unsupported(&format!("GIF frame {i} pixel {pos} has alpha {a}, use 0 or 255"))),
            }
        }
    }
    Ok(transparent)
}

// The previous display remains in place except for its disposal
// rectangle. The input comparison deliberately uses the original colours
// so a static part of a quantized or dithered image does not flicker.
struct Canvas<'a> {
    frame:&'a Frame,
    before:Option<&'a Frame>,
    erased:Rect,
    stride:usize,
}

impl Canvas<'_> {
    fn paint(&self,p:usize,x:usize,y:usize) -> bool {
        self.erased.contains(x,y) || self.before.is_none_or(|prev|
            prev.rgba[p..p+4]!=self.frame.rgba[p..p+4])
    }

    // Transparency skips a write. An opaque pixel becoming transparent
    // must therefore be cleared by disposal of THIS frame. Extend the
    // rectangle to include those pixels even when they did not change.
    fn area(&self,height:usize,next:Option<&Frame>) -> (Rect,bool) {
        let mut rect=Rect { left:self.stride,top:height,..Rect::default() };
        let mut clear=false;
        for (i,c) in self.frame.rgba.chunks_exact(4).enumerate() {
            if c[3]==0 { continue; }
            let (x,y)=(i%self.stride,i/self.stride);
            let erase=next.is_some_and(|f|f.rgba[4*i+3]==0);
            clear|=erase;
            if erase || self.paint(4*i,x,y) { rect.add(x,y); }
        }
        if self.before.is_none() {
            rect=Rect {left:0,top:0,right:self.stride,bottom:height};
        } else if rect.right==0 {
            // Identical frames still carry independent delays.
            rect=Rect {left:0,top:0,right:1,bottom:1};
        }
        (rect,clear)
    }

    fn patch(&self,rect:Rect,dither:bool) -> (Image,bool) {
        let mut rgba=Vec::with_capacity(rect.width()*rect.height()*4);
        let mut skipped=false;
        let mut opaque=true;
        for y in rect.top..rect.bottom {
            for x in rect.left..rect.right {
                let p=4*(y*self.stride+x);
                let pixel=&self.frame.rgba[p..p+4];
                opaque&=pixel[3]==255;
                if pixel[3]==0 {
                    rgba.extend([0;4]);
                } else if self.paint(p,x,y) {
                    rgba.extend_from_slice(pixel);
                } else {
                    rgba.extend([0;4]);
                    skipped=true;
                }
            }
        }
        // When the only transparency is an optimization, prefer all
        // 256 exact colours to 255 approximate colours plus a skip code.
        if skipped && opaque && !palette::fits(&rgba,255) {
            let mut all=Vec::with_capacity(rgba.len());
            for y in rect.top..rect.bottom {
                let p=4*(y*self.stride+rect.left);
                all.extend_from_slice(&self.frame.rgba[p..p+4*rect.width()]);
            }
            if palette::fits(&all,256) { rgba=all; }
        }
        let reduced=palette::reduce(&mut rgba,rect.width(),dither);
        let frame=Frame { rgba,delay_cs:self.frame.delay_cs };
        (Image {width:rect.width(),height:rect.height(),loops:None,frames:vec![frame]},reduced)
    }
}

fn word(out:&mut Vec<u8>,n:usize) { out.extend_from_slice(&(n as u16).to_le_bytes()); }

// OMVA's static GIF writer packs one exact palette and the LZW stream
// for the rectangle. Carry its palette into a local table whenever the
// animation has no matching global one. Check the expected single-image
// layout before using its image data.
fn append(out:&mut Vec<u8>,global:&mut Vec<u8>,img:&Image,patch:&Image,rect:Rect,
          clear:bool,alpha:bool) -> R<()> {
    let coded=crate::gif::encode(patch)?;
    let unexpected=||invalid("unexpected static GIF layout");
    let packed=*coded.get(10).filter(|&&v|v&128!=0).ok_or_else(unexpected)?;
    let n=6usize<<(packed&7);
    let colors=coded.get(13..13+n).ok_or_else(unexpected)?;
    let block=coded.get(13+n..).filter(|b|b.len()>=22 && b[..3]==[0x21,0xf9,4]
        && b[8]==0x2c && b[17]==0 && b.last()==Some(&0x3b)).ok_or_else(unexpected)?;
    if out.is_empty() {
        out.extend_from_slice(b"GIF89a");
        word(out,img.width);
        word(out,img.height);
        // A global background colour would make disposal 2 paint that
        // colour after a completely opaque 256-colour local frame.
        if alpha && img.frames.len()>1 {
            out.extend([0x70,0,0]);
        } else {
            out.extend([packed,0,0]);
            out.extend_from_slice(colors);
            global.extend_from_slice(colors);
        }
        if let Some(repeat)=img.loops {
            out.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
            out.extend_from_slice(&repeat.to_le_bytes());
            out.push(0);
        }
    }
    let disposal=if clear {2} else {1};
    out.extend([0x21,0xf9,4,(disposal<<2)|(block[3]&1)]);
    out.extend_from_slice(&block[4..9]);
    word(out,rect.left);
    word(out,rect.top);
    word(out,rect.width());
    word(out,rect.height());
    if colors==global.as_slice() {
        out.push(0);
    } else {
        out.push(0x80|(packed&7));
        out.extend_from_slice(colors);
    }
    out.extend_from_slice(&block[18..block.len()-1]);
    Ok(())
}

pub(super) fn encode(img:&Image,dither:bool) -> R<Vec<u8>> {
    let alpha=validate(img)?;
    let mut out=Vec::new();
    let mut global=Vec::new();
    let mut erased=Rect::default();
    let mut before=None;
    let mut reduced=false;
    for (i,frame) in img.frames.iter().enumerate() {
        // A photograph may be followed by a representable drawing.
        // Repaint unchanged source colours too on this transition: the
        // retained value for one of them might only be an approximation.
        if reduced {
            let transparent=alpha && frame.rgba.chunks_exact(4).any(|p|p[3]==0);
            if palette::fits(&frame.rgba,256-usize::from(transparent)) {
                erased=Rect {left:0,top:0,right:img.width,bottom:img.height};
                reduced=false;
            }
        }
        let canvas=Canvas {frame,before,erased,stride:img.width};
        let next=img.frames.get(i+1).or_else(||img.loops.and_then(|_|img.frames.first()));
        let (rect,clear)=canvas.area(img.height,next);
        let (patch,lossy)=canvas.patch(rect,dither);
        reduced|=lossy;
        append(&mut out,&mut global,img,&patch,rect,clear,alpha)?;
        erased=if clear {rect} else {Rect::default()};
        before=Some(frame);
    }
    out.push(0x3b);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rgba:Vec<u8>,delay_cs:u16) -> Frame { Frame { rgba,delay_cs } }

    fn patch(data:&[u8],i:usize) -> [u16;4] {
        let part=crate::gif::layout(data).unwrap().parts[i].start;
        // The application block appears only before the first frame.
        assert!(i>0);
        assert_eq!(data[part+8],0x2c);
        std::array::from_fn(|k| {
            let p=part+9+k*2;
            u16::from_le_bytes([data[p],data[p+1]])
        })
    }

    #[test]
    fn moving_sprite_and_timed_erase() {
        let mut base=vec![0;20*12*4];
        base[84..88].copy_from_slice(&[30,120,200,255]);
        let mut a=base.clone();
        let mut b=base.clone();
        a[252..256].copy_from_slice(&[255,0,0,255]); // (3,3)
        b[436..440].copy_from_slice(&[0,255,0,255]); // (9,5)
        let mut img=Image {width:20,height:12,loops:None,frames:vec![
            frame(base.clone(),1),frame(a,0),frame(b.clone(),1000),frame(b,65535),frame(base,3),
        ]};
        for loops in [None,Some(0),Some(3),Some(65535)] {
            img.loops=loops;
            let bytes=encode(&img,false).unwrap();
            assert_eq!(patch(&bytes,1),[3,3,1,1]);
            assert_eq!(patch(&bytes,2),[9,5,1,1]);
            assert_eq!(patch(&bytes,3),[9,5,1,1]);
            assert_eq!(crate::gif::decode(&bytes).unwrap(),img);
        }
    }

    #[test]
    fn all_indices_opaque_then_transparent() {
        let opaque:Vec<_>=(0..=255u8).flat_map(|v|[v,v,255-v,255]).collect();
        let mut hole=opaque.clone();
        hole[..4].fill(0);
        let empty=vec![0;opaque.len()];
        let img=Image {width:16,height:16,loops:Some(0),frames:vec![
            frame(empty.clone(),4),frame(opaque.clone(),5),frame(hole,1),
            frame(opaque,12),frame(empty,13),
        ]};
        let bytes=encode(&img,true).unwrap();
        assert_eq!(crate::gif::decode(&bytes).unwrap(),img);
        assert_eq!(encode(&img,false).unwrap(),bytes);
    }

    #[test]
    fn local_change_on_quantized_background() {
        let gradient:Vec<u8>=(0..4096).flat_map(|i|[(i%64*4) as u8,(i/64*4) as u8,17,255]).collect();
        let mut spot=gradient.clone();
        spot[1032..1036].copy_from_slice(&[255,0,0,255]);
        let solid=[0,0,17,255].repeat(4096);
        let img=Image { width:64,height:64,loops:None,frames:vec![
            frame(gradient,5),frame(spot,6),frame(solid,7),
        ]};
        let plain=encode(&img,false).unwrap();
        let dithered=encode(&img,true).unwrap();
        assert_ne!(plain,dithered);
        assert_eq!(dithered,encode(&img,true).unwrap());
        for bytes in [plain,dithered] {
            assert_eq!(patch(&bytes,1),[2,4,1,1]);
            let result=crate::gif::decode(&bytes).unwrap();
            let mut expected=result.frames[0].rgba.clone();
            let squared:u64=expected.iter().zip(&img.frames[0].rgba)
                .map(|(&a,&b)|u64::from(a.abs_diff(b)).pow(2)).sum();
            assert!(squared<4096*3*64);
            expected[1032..1036].copy_from_slice(&[255,0,0,255]);
            assert_eq!(result.frames[1].rgba,expected);
            assert_eq!(result.frames[2],img.frames[2]);
        }
    }

    #[test]
    fn checked_input() {
        let mut img=Image {width:1,height:1,loops:None,frames:vec![frame(vec![0,0,0,127],1)]};
        assert!(encode(&img,false).is_err());
        img.frames[0].rgba.pop();
        assert!(encode(&img,false).is_err());
        img.width=usize::MAX;
        img.height=usize::MAX;
        assert!(encode(&img,false).is_err());
        img.frames.clear();
        assert!(encode(&img,false).is_err());
    }
}
