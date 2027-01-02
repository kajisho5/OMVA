//! APNG, W3C PNG Third Edition §§4.9, 5, 11.3.6.
//! https://www.w3.org/TR/png-3/
//!
//! The image API uses complete, unassociated RGBA display canvases. Encode
//! only the changed rectangle, including changes to RGB under zero alpha.
use super::*;
use crate::png::{self,Frame,Image};

const SIGNATURE:&[u8]=b"\x89PNG\r\n\x1a\n";
const PIXEL_LIMIT:usize=256<<20; // Same aggregate canvas budget as png::decode.
const MAX_INTEGER:u32=0x7fff_ffff;

fn next_chunk<'a>(bytes:&mut &'a [u8]) -> R<&'a [u8]> {
    let [a,b,c,d,..]=*bytes else { return Err(invalid("truncated APNG chunk length")); };
    let n=u32::from_be_bytes([*a,*b,*c,*d]);
    if n>MAX_INTEGER || bytes.len()<12+n as usize {
        return Err(invalid("invalid APNG chunk length"));
    }
    let (chunk,rest)=bytes.split_at(12+n as usize);
    *bytes=rest;
    Ok(chunk)
}

/// Read a complete animation, including the separate default image if any.
/// The PNG decoder validates CRCs, frame numbering, the zlib streams, and
/// composes frames in the original sample precision before disposal.
pub fn decode(data:&[u8]) -> R<Image> {
    let mut bytes=data.strip_prefix(SIGNATURE).ok_or_else(||invalid("missing APNG signature"))?;
    let mut first=None;
    loop {
        let at=data.len()-bytes.len();
        let chunk=next_chunk(&mut bytes)?;
        match &chunk[4..8] {
            b"IDAT"|b"IEND" => return Err(invalid("missing APNG acTL before IDAT")),
            b"fcTL" if first.is_none() => first=Some(at),
            b"acTL" => {
                // Table 7 requires both chunks before IDAT when the default
                // image is animated, but does not order them relative to one
                // another. The shared PNG decoder expects acTL first.
                if let Some(start)=first {
                    if chunk.len()!=20 { return Err(invalid("invalid APNG acTL length")); }
                    let mut ordered=Vec::new();
                    ordered.try_reserve_exact(data.len())
                        .map_err(|_|unsupported("APNG stream too large to reorder controls"))?;
                    ordered.extend_from_slice(&data[..start]);
                    ordered.extend_from_slice(chunk);
                    ordered.extend_from_slice(&data[start..at]);
                    ordered.extend_from_slice(bytes);
                    return png::decode(&ordered);
                }
                return png::decode(data);
            }
            _ => {}
        }
    }
}

// §5.5. CRC covers the chunk type and payload, including the fdAT sequence.
const CRC:[u32;256]={
    let mut table=[0;256];
    let mut i=0;
    while i<table.len() {
        let mut v=i as u32;
        let mut j=0;
        while j<8 {
            v=(v>>1)^if v&1!=0 {0xedb88320} else {0};
            j+=1;
        }
        table[i]=v;
        i+=1;
    }
    table
};

fn chunk(out:&mut Vec<u8>,kind:&[u8;4],prefix:&[u8],data:&[u8]) -> R<()> {
    let n=prefix.len().checked_add(data.len()).filter(|&n|n<=MAX_INTEGER as usize)
        .ok_or_else(||unsupported("APNG chunk too large"))?;
    out.try_reserve(12+n).map_err(|_|unsupported("APNG output too large"))?;
    out.extend_from_slice(&(n as u32).to_be_bytes());
    let start=out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(prefix);
    out.extend_from_slice(data);
    let mut v=u32::MAX;
    for &x in &out[start..] { v=(v>>8)^CRC[(x^v as u8) as usize]; }
    out.extend_from_slice(&(!v).to_be_bytes());
    Ok(())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Rect {
    x:usize,
    y:usize,
    w:usize,
    h:usize,
}

impl Rect {
    fn full(img:&Image) -> Self { Self {x:0,y:0,w:img.width,h:img.height} }

    fn pixels(self,img:&Image,src:&[u8]) -> Vec<u8> {
        let bpp=usize::from(img.depth)/2;
        let mut pixels=Vec::with_capacity(self.w*self.h*bpp);
        for y in self.y..self.y+self.h {
            let at=(y*img.width+self.x)*bpp;
            pixels.extend_from_slice(&src[at..at+self.w*bpp]);
        }
        pixels
    }
}

// After disposal the baseline is either transparent black or a borrowed
// displayed frame with at most one cleared rectangle. PREVIOUS simply keeps
// the baseline from before rendering. No extra full canvas copy is needed.
#[derive(Clone,Copy,Default)]
struct Canvas<'a> {
    frame:Option<&'a [u8]>,
    clear:Option<Rect>,
}

impl Canvas<'_> {
    fn changes(self,img:&Image,new:&[u8]) -> Rect {
        let bpp=usize::from(img.depth)/2;
        let stride=img.width*bpp;
        let (mut x0,mut y0,mut x1,mut y1)=(stride,img.height,0,0);
        for (y,row) in new.chunks_exact(stride).enumerate() {
            let old=self.frame.map(|p|&p[y*stride..(y+1)*stride]);
            let clear=self.clear.filter(|r|y>=r.y && y<r.y+r.h);
            if clear.is_none() && old==Some(row) { continue; }
            let black=match (old,clear) {
                (None,_) => 0..stride,
                (_,Some(r)) => r.x*bpp..(r.x+r.w)*bpp,
                _ => 0..0,
            };
            let differs=|i:usize| {
                let value=if black.contains(&i) {0} else {old.map_or(0,|p|p[i])};
                row[i]!=value
            };
            if let Some(x)=(0..stride).find(|&i|differs(i)) {
                x0=x0.min(x);
                y0=y0.min(y);
                x1=x1.max((x..stride).rfind(|&i|differs(i)).unwrap_or(x)+1);
                y1=y+1;
            }
        }
        // A repeated canvas still needs a nonempty frame and its own delay.
        if y1==0 { return Rect {x:0,y:0,w:1,h:1}; }
        Rect {x:x0/bpp,y:y0,w:x1.div_ceil(bpp)-x0/bpp,h:y1-y0}
    }
}

fn sequence(n:&mut u32) -> R<[u8;4]> {
    if *n>MAX_INTEGER { return Err(unsupported("too many APNG sequence numbers")); }
    let bytes=n.to_be_bytes();
    *n+=1;
    Ok(bytes)
}

// PNG §11.3.6.3 uses exactly the PNG image datastream at the rectangle
// dimensions. Reuse the PNG encoder's adaptive filters and DEFLATE.
fn raster(out:&mut Vec<u8>,img:&Image,src:&[u8],r:Rect,mut seq:Option<&mut u32>) -> R<()> {
    let still=Image {width:r.w,height:r.h,depth:img.depth,plays:None,poster:None,
        frames:vec![Frame {pixels:r.pixels(img,src),delay:[0,0]}]};
    let encoded=png::encode(&still)?;
    let mut bytes=&encoded[SIGNATURE.len()..];
    while !bytes.is_empty() {
        let part=next_chunk(&mut bytes)?;
        if &part[4..8]!=b"IDAT" { continue; }
        if let Some(n)=seq.as_deref_mut() {
            chunk(out,b"fdAT",&sequence(n)?,&part[8..part.len()-4])?;
        } else {
            out.extend_from_slice(part);
        }
    }
    Ok(())
}

/// Encode one or more timed frames. A zero delay denominator retains its
/// on-wire meaning of 100. An explicit poster never seeds the animation.
pub fn encode(img:&Image) -> R<Vec<u8>> {
    let Some(plays)=img.plays else { return Err(invalid("APNG needs a play count")); };
    let n=img.frames.len();
    if n==0 || n>MAX_INTEGER as usize || plays>MAX_INTEGER || img.width==0 || img.height==0
        || !matches!(img.depth,8|16) {
        return Err(invalid("invalid APNG dimensions, bit depth or animation counts"));
    }
    let count=n+usize::from(img.poster.is_some());
    let len=img.width.checked_mul(img.height).and_then(|p|p.checked_mul(usize::from(img.depth)/2))
        .filter(|&size|size<=PIXEL_LIMIT/count)
        .ok_or_else(||unsupported("APNG exceeds 256 MiB of output pixels"))?;
    if img.frames.iter().any(|f|f.pixels.len()!=len)
        || img.poster.as_ref().is_some_and(|p|p.len()!=len) {
        return Err(invalid("APNG requires a complete RGBA canvas per frame and poster"));
    }

    let mut out=SIGNATURE.to_vec();
    let dims=[img.width,img.height].map(|v|(v as u32).to_be_bytes()).concat();
    chunk(&mut out,b"IHDR",&dims,&[img.depth,6,0,0,0])?;
    chunk(&mut out,b"acTL",&(n as u32).to_be_bytes(),&plays.to_be_bytes())?;
    let full=Rect::full(img);
    if let Some(poster)=&img.poster { raster(&mut out,img,poster,full,None)?; }
    let mut seq=0;
    let mut base=Canvas::default();
    let mut rect=if img.poster.is_none() {full} else {base.changes(img,&img.frames[0].pixels)};
    for (i,f) in img.frames.iter().enumerate() {
        // Choose the disposal yielding the smallest rectangle for the next
        // frame. Prefer NONE on ties. First-frame PREVIOUS equals BACKGROUND.
        let mut dispose=0;
        let mut next=rect;
        if let Some(after)=img.frames.get(i+1) {
            let shown=Canvas {frame:Some(&f.pixels),clear:None};
            let cleared=Canvas {clear:Some(rect),..shown};
            next=shown.changes(img,&after.pixels);
            let mut selected=shown;
            for (mode,candidate) in [(1,cleared),(2,base)] {
                if next.w*next.h==1 || (mode==2 && i==0) { break; }
                let r=candidate.changes(img,&after.pixels);
                if r.w*r.h<next.w*next.h {
                    (dispose,selected,next)=(mode,candidate,r);
                }
            }
            base=selected;
        }
        let mut control=[0u8;26];
        control[..4].copy_from_slice(&sequence(&mut seq)?);
        for (field,v) in control[4..20].as_chunks_mut::<4>().0.iter_mut().zip([rect.w,rect.h,rect.x,rect.y]) {
            *field=(v as u32).to_be_bytes();
        }
        control[20..22].copy_from_slice(&f.delay[0].to_be_bytes());
        control[22..24].copy_from_slice(&f.delay[1].to_be_bytes());
        control[24]=dispose;
        // SOURCE preserves hidden RGB and never rounds translucent colors.
        chunk(&mut out,b"fcTL",&control,&[])?;
        let idat=i==0 && img.poster.is_none();
        raster(&mut out,img,&f.pixels,rect,(!idat).then_some(&mut seq))?;
        rect=next;
    }
    chunk(&mut out,b"IEND",&[],&[])?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(bytes:&[u8]) -> Vec<&[u8]> {
        let mut rest=&bytes[8..];
        let mut list=Vec::new();
        while !rest.is_empty() { list.push(next_chunk(&mut rest).unwrap()); }
        list
    }

    fn controls(data:&[u8]) -> Vec<([u32;4],u8)> {
        parts(data).into_iter().filter(|p|&p[4..8]==b"fcTL").map(|p| {
            let dims=[12,16,20,24].map(|i|u32::from_be_bytes(p[i..i+4].try_into().unwrap()));
            (dims,p[32])
        }).collect()
    }

    #[test]
    fn crop_repeated_frames_and_reversible_edits() {
        for depth in [8,16] {
            let bpp=depth as usize/2;
            let a=vec![73;11*9*bpp];
            let mut b=a.clone();
            b[(2*11+1)*bpp+1]^=1;
            b[(6*11+7)*bpp+1]^=1;
            let mut c=a.clone();
            c[(7*11+9)*bpp+1]^=1;
            let img=Image {width:11,height:9,depth,plays:Some(0),poster:None,frames:vec![
                Frame {pixels:a,delay:[0,0]},
                Frame {pixels:b,delay:[5,0]},
                Frame {pixels:c.clone(),delay:[0,60]},
                Frame {pixels:c,delay:[65535,65535]},
            ]};
            let data=encode(&img).unwrap();
            assert_eq!(controls(&data),[([11,9,0,0],0),([7,5,1,2],2),([1,1,9,7],0),([1,1,0,0],0)]);
            assert_eq!(decode(&data).unwrap(),img);
            assert!(data.len()<png::encode(&img).unwrap().len());
        }
    }

    #[test]
    fn poster_does_not_seed_animation_and_hidden_rgb_matters() {
        let mut a=vec![0;9*4];
        let mut b=a.clone();
        a[4]=21;
        b[32]=42;
        let img=Image {width:9,height:1,depth:8,plays:Some(3),poster:Some(vec![255;9*4]),
            frames:vec![Frame {pixels:a,delay:[1001,30000]},Frame {pixels:b,delay:[1,3]}]};
        let data=encode(&img).unwrap();
        assert_eq!(controls(&data),[([1,1,1,0],1),([1,1,8,0],0)]);
        assert_eq!(decode(&data).unwrap(),img);
    }

    // Construct the ancillary frame chunks independently of the encoder.
    // Use only a static 1x1 PNG to obtain the zlib data for each patch.
    fn patch(out:&mut Vec<u8>,seq:&mut u32,depth:u8,x:u8,ops:[u8;2],pixel:Vec<u8>) {
        let mut ctl=[0;26];
        ctl[..4].copy_from_slice(&seq.to_be_bytes());
        *seq+=1;
        ctl[7]=1;
        ctl[11]=1;
        ctl[15]=x;
        ctl[24..].copy_from_slice(&ops);
        chunk(out,b"fcTL",&[],&ctl).unwrap();
        let still=Image {width:1,height:1,depth,plays:None,poster:None,
            frames:vec![Frame {pixels:pixel,delay:[0,0]}]};
        let data=png::encode(&still).unwrap();
        let z=&data[41..data.len()-16];
        for slice in [&z[..2],&[],&z[2..]] {
            chunk(out,b"fdAT",&seq.to_be_bytes(),slice).unwrap();
            *seq+=1;
        }
    }

    #[test]
    fn source_over_previous_and_background_at_both_precisions() {
        for depth in [8,16] {
            // With opacities 3/5 over 1/3, resulting alpha is 11/15.
            // Unassociated RGB weights are 9/11 and 2/11. The low 16-bit
            // channel bytes deliberately differ from the high bytes.
            let [bg,fg,mix]=if depth==8 {
                [vec![16,80,144,85],vec![112,48,0,153],vec![95,54,26,187]]
            } else {
                [[0x1031u16,0x5071,0x9091,0x5555],[0x7024,0x3009,0x0013,0x9999],
                    [24242,13805,6744,48059]].map(|p|p.map(u16::to_be_bytes).concat())
            };
            let clear=vec![0;bg.len()];
            let poster=vec![255;bg.len()*2];
            let still=Image {width:2,height:1,depth,plays:None,poster:None,
                frames:vec![Frame {pixels:poster.clone(),delay:[0,0]}]};
            let data=png::encode(&still).unwrap();
            let mut out=data[..33].to_vec();
            chunk(&mut out,b"acTL",&6u32.to_be_bytes(),&2u32.to_be_bytes()).unwrap();
            out.extend_from_slice(&data[33..data.len()-12]);
            let mut seq=0;
            patch(&mut out,&mut seq,depth,1,[2,0],fg.clone());
            patch(&mut out,&mut seq,depth,0,[0,0],bg.clone());
            patch(&mut out,&mut seq,depth,0,[2,1],fg.clone());
            patch(&mut out,&mut seq,depth,1,[1,0],fg.clone());
            patch(&mut out,&mut seq,depth,0,[0,1],clear.clone());
            patch(&mut out,&mut seq,depth,0,[0,0],clear.clone());
            out.extend_from_slice(&data[data.len()-12..]);
            let img=decode(&out).unwrap();
            assert_eq!(img.poster,Some(poster));
            assert_eq!(img.plays,Some(2));
            let expected=[(&clear,&fg),(&bg,&clear),(&mix,&clear),(&bg,&fg),(&bg,&clear),(&clear,&clear)];
            assert_eq!(img.frames.len(),expected.len());
            for (f,(a,b)) in img.frames.iter().zip(expected) {
                assert_eq!(f.pixels,[a.as_slice(),b.as_slice()].concat());
            }
            assert_eq!(decode(&encode(&img).unwrap()).unwrap(),img);
        }
    }

    fn single() -> Image {
        Image {width:1,height:1,depth:8,plays:Some(MAX_INTEGER),poster:None,
            frames:vec![Frame {pixels:vec![9,8,7,6],delay:[4,3]}]}
    }

    #[test]
    fn control_order_and_bad_chunks() {
        let img=single();
        let data=encode(&img).unwrap();
        let mut ordered=parts(&data);
        ordered.swap(1,2);
        let bytes=[SIGNATURE,&ordered.concat()].concat();
        assert_eq!(decode(&bytes).unwrap(),img);
        for i in 0..data.len() {
            assert!(decode(&data[..i]).is_err());
            let mut damaged=data.clone();
            damaged[i]^=1;
            assert!(decode(&damaged).is_err());
        }
        // Malformed controls with valid CRCs. Cover the sequence number,
        // empty or out-of-bounds rectangles, and invalid disposal and blend.
        for (i,value) in [(3,1),(7,0),(11,0),(12,255),(19,1),(24,3),(25,2)] {
            let mut ctl=ordered[1][8..34].to_vec();
            ctl[i]=value;
            let mut bad=data[..53].to_vec();
            chunk(&mut bad,b"fcTL",&[],&ctl).unwrap();
            bad.extend_from_slice(&data[91..]);
            assert!(decode(&bad).is_err());
        }
        let mut too_many=data[..33].to_vec();
        chunk(&mut too_many,b"acTL",&MAX_INTEGER.to_be_bytes(),&0u32.to_be_bytes()).unwrap();
        too_many.extend_from_slice(&data[53..]);
        assert!(decode(&too_many).is_err());
    }

    #[test]
    fn reject_static_png_and_malformed_canvases() {
        let mut img=single();
        img.plays=None;
        img.frames[0].delay=[0,0];
        assert!(decode(&png::encode(&img).unwrap()).is_err());
        assert!(encode(&img).is_err());
        img.plays=Some(u32::MAX);
        assert!(encode(&img).is_err());
        img.plays=Some(1);
        img.width=usize::MAX;
        assert!(encode(&img).is_err());
        img.width=1;
        img.poster=Some(vec![0;3]);
        assert!(encode(&img).is_err());
        img.poster=None;
        img.frames[0].pixels.pop();
        assert!(encode(&img).is_err());
    }
}
