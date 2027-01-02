//! Lossless WebP animation. RFC 9649 §§2.3–2.4, 2.7 and 3.4.
//! https://www.rfc-editor.org/rfc/rfc9649.html
use super::{invalid,unsupported,R};
use crate::webp::{Frame,Image};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Rect {
    x:usize,
    y:usize,
    w:usize,
    h:usize,
}

fn changed(width:usize,before:&[u8],after:&[u8]) -> Rect {
    let rows=before.chunks_exact(4*width).zip(after.chunks_exact(4*width));
    let Some(top)=rows.clone().position(|(a,b)|a!=b) else {
        // An unchanged frame still has its own duration and display event.
        return Rect { x:0,y:0,w:1,h:1 };
    };
    let bottom=rows.clone().rposition(|(a,b)|a!=b).unwrap_or(top)+1;
    let (mut left,mut right)=(width,0);
    for (a,b) in rows.take(bottom).skip(top) {
        // Only the columns outside the rectangle found so far can enlarge it.
        let a=a.as_chunks::<4>().0;
        let b=b.as_chunks::<4>().0;
        if a[..left]!=b[..left] {
            left=a[..left].iter().zip(b).position(|(p,q)|p!=q).unwrap_or(left);
        }
        if a[right..]!=b[right..] {
            let skip=a[right..].iter().zip(&b[right..]).rev().take_while(|(p,q)|p==q).count();
            right=width-skip;
        }
        if left==0 && right==width { break; }
    }
    // The origin is expressed in pairs of pixels. Include the original
    // values of any extra row and column introduced by rounding down.
    let (x,y)=(left&!1,top&!1);
    Rect { x,y,w:right-x,h:bottom-y }
}

fn put24(out:&mut Vec<u8>,n:usize) {
    out.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
}

fn validate(img:&Image) -> R<()> {
    let (w,h)=(img.width,img.height);
    if w==0 || h==0 || img.frames.is_empty() {
        return Err(invalid("WebP needs a nonempty canvas and at least one frame"));
    }
    // Each loop starts with a full-canvas VP8L image. Keep the same
    // bounds as the OMVA WebP reader so the result can be read back.
    if w>16384 || h>16384 { return Err(unsupported("WebP VP8L sides cannot exceed 16384 pixels")); }
    if img.frames.len()>65536 || w*h>(1<<26)/img.frames.len() {
        return Err(unsupported("WebP exceeds 64 Mi pixels in total or 65536 frames"));
    }
    for (i,f) in img.frames.iter().enumerate() {
        if f.rgba.len()!=4*w*h { return Err(invalid(&format!("WebP frame {i} needs {} RGBA bytes",4*w*h))); }
        if f.duration_ms>0xffffff { return Err(invalid(&format!("WebP frame {i} duration exceeds 16777215 ms"))); }
    }
    Ok(())
}

/// Write complete straight RGBA canvases as an initial frame and lossless
/// replacement rectangles. A still image has no loop count or duration.
pub fn encode(img:&Image) -> R<Vec<u8>> {
    let Some(loops)=img.loops else { return crate::webp::encode(img); };
    validate(img)?;
    let (w,h)=(img.width,img.height);
    let mut out=b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
    let flags=out.len();
    out.extend([2,0,0,0]);
    put24(&mut out,w-1);
    put24(&mut out,h-1);
    let [red,green,blue,alpha]=img.background;
    out.extend_from_slice(b"ANIM\x06\0\0\0");
    out.extend([blue,green,red,alpha]);
    out.extend(loops.to_le_bytes());

    let mut tile=Image { width:w,height:h,loops:None,background:[0;4],
        frames:vec![Frame { rgba:Vec::new(),duration_ms:0 }] };
    let mut previous=None;
    let limit=||unsupported("WebP animation exceeds RIFF size or available memory");
    for frame in &img.frames {
        // Viewers may ignore the background color. Overwrite the entire
        // initial canvas so no pixel depends on that choice.
        let Rect { x,y,w:tw,h:th }=match previous {
            None => Rect { x:0,y:0,w,h },
            Some(prior) => changed(w,prior,&frame.rgba),
        };
        tile.width=tw;
        tile.height=th;
        let pixels=&mut tile.frames[0].rgba;
        pixels.clear();
        pixels.try_reserve_exact(4*tw*th).map_err(|_|limit())?;
        for row in y..y+th {
            let start=4*(row*w+x);
            pixels.extend_from_slice(&frame.rgba[start..start+4*tw]);
        }
        if out[flags]&16==0 && pixels.as_chunks::<4>().0.iter().any(|p|p[3]!=255) { out[flags]|=16; }

        // The simple lossless writer supplies precisely the VP8L subchunk,
        // including its RIFF padding, after the 12-byte file header.
        let still=crate::webp::encode(&tile)?;
        let image=still.get(12..).filter(|s|s.starts_with(b"VP8L") && s.len()%2==0)
            .ok_or_else(||invalid("WebP still writer did not supply a padded VP8L chunk"))?;
        let added=24usize.checked_add(image.len()).ok_or_else(limit)?;
        if out.len().checked_add(added).is_none_or(|n|n>u32::MAX as usize-1) { return Err(limit()); }
        out.try_reserve(added).map_err(|_|limit())?;
        out.extend_from_slice(b"ANMF");
        out.extend(((added-8) as u32).to_le_bytes());
        for n in [x/2,y/2,tw-1,th-1,frame.duration_ms as usize] { put24(&mut out,n); }
        // B=1 overwrites even fully transparent pixels and their hidden
        // RGB. D=0 leaves the new canvas intact for the next comparison.
        out.push(2);
        out.extend_from_slice(image);
        previous=Some(frame.rgba.as_slice());
    }
    let size=(out.len()-8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk<'a>(data:&mut &'a [u8],tag:&[u8;4]) -> &'a [u8] {
        assert_eq!(&data[..4],tag);
        let len=u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        let contents=&data[8..8+len];
        if len%2!=0 { assert_eq!(data[8+len],0); }
        *data=&data[8+len+len%2..];
        contents
    }

    // Parse the RIFF structure independently. Only VP8L decompression is
    // delegated to the still reader. Start with an unrelated clear color.
    fn check(img:&Image) -> Vec<[usize;4]> {
        let file=encode(img).unwrap();
        let mut rest=file.as_slice();
        let riff=chunk(&mut rest,b"RIFF");
        assert!(rest.is_empty());
        let mut rest=riff.strip_prefix(b"WEBP").unwrap();
        let head=chunk(&mut rest,b"VP8X");
        let translucent=img.frames.iter().flat_map(|f|f.rgba.iter().skip(3).step_by(4)).any(|&a|a<255);
        assert_eq!(&head[..4],&[if translucent {18} else {2},0,0,0]);
        let triple=|d:&[u8]|usize::from(d[0])+256*usize::from(d[1])+65536*usize::from(d[2]);
        assert_eq!(head.len(),10);
        assert_eq!((triple(&head[4..])+1,triple(&head[7..])+1),(img.width,img.height));
        let [r,g,b,a]=img.background;
        let anim=chunk(&mut rest,b"ANIM");
        assert_eq!(&anim[..4],&[b,g,r,a]);
        assert_eq!(&anim[4..],&img.loops.unwrap().to_le_bytes());
        let mut canvas=[7,8,9,10].repeat(img.width*img.height);
        let mut rects=Vec::new();
        for frame in &img.frames {
            let body=chunk(&mut rest,b"ANMF");
            let x=2*triple(body);
            let y=2*triple(&body[3..]);
            let w=1+triple(&body[6..]);
            let h=1+triple(&body[9..]);
            assert_eq!(triple(&body[12..]),frame.duration_ms as usize);
            assert_eq!(body[15],2);
            assert!(x+w<=img.width && y+h<=img.height);
            let mut compressed=&body[16..];
            chunk(&mut compressed,b"VP8L");
            assert!(compressed.is_empty());
            let (cw,ch,picture)=crate::webp::still(&body[16..]).unwrap();
            assert_eq!((cw,ch),(w,h));
            let crate::webp::Coded::Lossless(rgba)=picture else { panic!("expected VP8L"); };
            for (index,pixel) in rgba.chunks_exact(4).enumerate() {
                let dst=4*((y+index/w)*img.width+x+index%w);
                canvas[dst..dst+4].copy_from_slice(pixel);
            }
            assert_eq!(canvas,frame.rgba);
            rects.push([x,y,w,h]);
        }
        assert!(rest.is_empty());
        assert_eq!(&crate::webp::decode(&file).unwrap(),img);
        rects
    }

    #[test]
    fn odd_changes_and_hidden_rgb() {
        let mut pixels=[31,12,8,255].repeat(7*5);
        let mut img=Image { width:7,height:5,frames:Vec::new(),background:[11,22,33,44],loops:Some(0x1234) };
        for (i,c,duration_ms) in [(0,[31,12,8,255],0),(24,[12,7,8,0],0x123456),
            (24,[21,7,8,0],1),(24,[21,7,8,0],0xffffff),(34,[17,6,14,128],12)] {
            pixels[4*i..4*i+4].copy_from_slice(&c);
            img.frames.push(Frame { rgba:pixels.clone(),duration_ms });
        }
        assert_eq!(check(&img),[[0,0,7,5],[2,2,2,2],[2,2,2,2],[0,0,1,1],[6,4,1,1]]);
    }

    #[test]
    fn unchanged_opaque_frames_and_limits() {
        let mut img=Image { width:1,height:1,background:[5,8,3,0],loops:Some(0),
            frames:vec![Frame { rgba:vec![0,0,0,255],duration_ms:10 }] };
        assert_eq!(check(&img),[[0,0,1,1]]);
        img.frames[0].duration_ms=1<<24;
        assert!(encode(&img).is_err());
        img.frames[0].duration_ms=0;
        img.width=usize::MAX;
        assert!(encode(&img).is_err());
        img.width=2;
        assert!(encode(&img).is_err());
        img.frames.clear();
        assert!(encode(&img).is_err());
    }

    #[test]
    fn every_difference_mask_in_four_by_three() {
        let before=[0;48];
        for mask in 1..4096 {
            let mut after=before;
            let (mut x,mut y,mut end_x,mut end_y)=(4,3,0,0);
            for i in 0..12 {
                if mask&(1<<i)==0 { continue; }
                after[4*i+i%4]=1;
                x=x.min(i%4/2*2);
                y=y.min(i/4/2*2);
                end_x=end_x.max(i%4+1);
                end_y=end_y.max(i/4+1);
            }
            assert_eq!(changed(4,&before,&after),Rect { x,y,w:end_x-x,h:end_y-y });
        }
    }
}
