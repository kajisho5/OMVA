//! GIF89a image and animation writer. The input consists of already
//! validated RGBA canvases with either opaque or transparent pixels.

use super::{lzw, Image};
use crate::R;
use std::collections::BTreeMap;

type Rgb = [u8;3];
type Pixel = [u8;4];

#[derive(Clone,Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    fn pixels(self, src: &[Pixel], stride: usize) -> impl Iterator<Item = Pixel> + '_ {
        (self.y..self.y+self.h).flat_map(move |y| {
            let start = y*stride+self.x;
            src[start..start+self.w].iter().copied()
        })
    }

    fn changed(self, src: &[Pixel], prev: &[Pixel]) -> Self {
        let (mut left,mut top,mut right,mut bottom) = (self.w,self.h,0,0);
        for (i,(a,b)) in src.iter().zip(prev).enumerate() {
            if a != b {
                let (x,y) = (i%self.w,i/self.w);
                left = left.min(x);
                top = top.min(y);
                right = right.max(x+1);
                bottom = bottom.max(y+1);
            }
        }
        // Preserve a repeated frame's own delay with a one-pixel update.
        if right == 0 { return Self { x:0, y:0, w:1, h:1 }; }
        Self { x:left, y:top, w:right-left, h:bottom-top }
    }
}

struct Indexed {
    colors: Vec<Rgb>,
    indices: Vec<u8>,
    transparent: bool,
    exact: bool,
}

fn index(src: &[Pixel], stride: usize, rect: Rect) -> Indexed {
    let transparent = rect.pixels(src,stride).any(|p| p[3] == 0);
    let mut colors = Vec::new();
    if transparent { colors.push([0;3]); }
    // Keep the most recent color at each hash position. Always check
    // the RGB triplet, and let the ordered map resolve collisions.
    let mut cache = [None;1024];
    let mut lookup = BTreeMap::new();
    let mut indices = Vec::with_capacity(rect.w*rect.h);
    for [r,g,b,a] in rect.pixels(src,stride) {
        if a == 0 {
            indices.push(0);
            continue;
        }
        let rgb = [r,g,b];
        let hash = (u32::from_be_bytes([0,r,g,b]).wrapping_mul(0x9e37_79b9) >> 22) as usize;
        if let Some((old,id)) = cache[hash] {
            if old == rgb {
                indices.push(id);
                continue;
            }
        }
        let id = *lookup.entry(rgb).or_insert_with(|| {
            colors.push(rgb);
            colors.len()-1
        });
        if id >= 256 { return reduce(src,stride,rect,transparent); }
        cache[hash] = Some((rgb,id as u8));
        indices.push(id as u8);
    }
    Indexed { colors,indices,transparent,exact:true }
}

// Keep the histogram bounded even for a photograph with millions of
// colors. Each occupied 5:5:5 cell retains the full-precision sums.
fn cell([r,g,b,_]: Pixel) -> usize {
    (usize::from(r>>3)<<10) | (usize::from(g>>3)<<5) | usize::from(b>>3)
}

#[derive(Default,Clone,Copy)]
struct Bin {
    count: u64,
    sum: [u64;3],
}

impl Bin {
    fn mean(self) -> Rgb {
        self.sum.map(|s| ((s+self.count/2)/self.count) as u8)
    }
}

struct Group {
    ids: Vec<usize>,
    channel: usize,
    weight: u64,
    total: Bin,
}

impl Group {
    fn new(ids: Vec<usize>, bins: &[Bin]) -> Self {
        let mut total = Bin::default();
        let (mut low,mut high) = ([255;3],[0;3]);
        for &id in &ids {
            let bin = bins[id];
            total.count += bin.count;
            let color = bin.mean();
            for k in 0..3 {
                total.sum[k] += bin.sum[k];
                low[k] = low[k].min(color[k]);
                high[k] = high[k].max(color[k]);
            }
        }
        let mut channel = 0;
        for k in 1..3 {
            if high[k]-low[k] > high[channel]-low[channel] { channel = k; }
        }
        let range = u64::from(high[channel]-low[channel]);
        Self { ids, channel, weight:range*range*total.count, total }
    }

    fn split(mut self, bins: &[Bin]) -> (Self,Self) {
        self.ids.sort_by_cached_key(|&id| bins[id].mean()[self.channel]);
        let mut before = 0;
        let mut cut = 0;
        while cut+1 < self.ids.len() && before*2 < self.total.count {
            before += bins[self.ids[cut]].count;
            cut += 1;
        }
        let other = self.ids.split_off(cut);
        (Self::new(self.ids,bins),Self::new(other,bins))
    }
}

fn reduce(src: &[Pixel], stride: usize, rect: Rect, transparent: bool) -> Indexed {
    let mut bins = vec![Bin::default();32768];
    for p in rect.pixels(src,stride) {
        if p[3] == 0 { continue; }
        let bin = &mut bins[cell(p)];
        bin.count += 1;
        for (sum,byte) in bin.sum.iter_mut().zip(p) { *sum += u64::from(byte); }
    }
    let ids = (0..bins.len()).filter(|&i| bins[i].count != 0).collect();
    let mut groups = vec![Group::new(ids,&bins)];
    // Cut the most populous wide color ranges first, at the weighted
    // median. The two children always contain at least one used cell.
    while groups.len() < 256-usize::from(transparent) {
        let mut best = 0;
        for i in 1..groups.len() {
            if groups[i].weight > groups[best].weight { best = i; }
        }
        if groups[best].weight == 0 { break; }
        let (a,b) = groups.swap_remove(best).split(&bins);
        groups.push(a);
        groups.push(b);
    }
    let mut colors = Vec::new();
    if transparent { colors.push([0;3]); }
    let mut map = vec![0u8;bins.len()];
    for group in groups {
        for id in group.ids { map[id] = colors.len() as u8; }
        colors.push(group.total.mean());
    }
    let indices = rect.pixels(src,stride).map(|p| if p[3] == 0 { 0 } else { map[cell(p)] }).collect();
    Indexed { colors,indices,transparent,exact:false }
}

fn word(out: &mut Vec<u8>, value: usize) {
    out.extend_from_slice(&(value as u16).to_le_bytes());
}

fn table(out: &mut Vec<u8>, colors: &[Rgb], bits: u8) {
    out.extend_from_slice(colors.as_flattened());
    out.resize(out.len() + 3*((1usize << bits)-colors.len()),0);
}

fn sub_blocks(out: &mut Vec<u8>, bytes: &[u8]) {
    for part in bytes.chunks(255) {
        out.push(part.len() as u8);
        out.extend_from_slice(part);
    }
    out.push(0);
}

pub(super) fn write(img: &Image) -> R<Vec<u8>> {
    let full = Rect { x:0, y:0, w:img.width, h:img.height };
    let alpha = img.frames.iter().any(|f| f.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
    let mut out = b"GIF89a".to_vec();
    word(&mut out,img.width);
    word(&mut out,img.height);
    let mut global = Vec::new();
    let mut previous = None;
    for (n,frame) in img.frames.iter().enumerate() {
        let pixels = frame.rgba.as_chunks::<4>().0;
        let rect = match previous {
            Some(prev) => full.changed(pixels,prev),
            None => full,
        };
        let coded = index(pixels,img.width,rect);
        let bits = coded.colors.len().max(2).next_power_of_two().ilog2() as u8;
        if n == 0 {
            // An animation with transparency must also clear a preceding
            // opaque 256-color frame, which has no spare transparent index.
            if alpha && img.frames.len() > 1 {
                out.extend_from_slice(&[0x70 | (bits-1),0,0]);
            } else {
                out.extend_from_slice(&[0xf0 | (bits-1),0,0]);
                table(&mut out,&coded.colors,bits);
                global.clone_from(&coded.colors);
            }
            if let Some(count) = img.loops {
                out.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
                out.extend_from_slice(&count.to_le_bytes());
                out.push(0);
            }
        }
        // Transparent pixels leave old canvas pixels untouched. Restore
        // the background between transparent frames and redraw them in full.
        let disposal = if alpha { 2 } else { 1 };
        out.extend_from_slice(&[0x21,0xf9,4,(disposal<<2) | u8::from(coded.transparent)]);
        out.extend_from_slice(&frame.delay_cs.to_le_bytes());
        out.extend_from_slice(&[0,0,0x2c]);
        for v in [rect.x,rect.y,rect.w,rect.h] { word(&mut out,v); }
        if coded.colors == global {
            out.push(0);
        } else {
            out.push(0x80 | (bits-1));
            table(&mut out,&coded.colors,bits);
        }
        let min = bits.max(2);
        out.push(min);
        sub_blocks(&mut out,&lzw::encode(&coded.indices,min));
        previous = if !alpha && coded.exact { Some(pixels) } else { None };
    }
    out.push(0x3b);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Frame;

    #[test]
    fn palette_cache_collisions() {
        // These two colors share the first slot of the palette cache.
        let a = [0,0,0,255];
        let b = [0,2,98,255];
        let rect = Rect { x:0, y:0, w:6, h:1 };
        let coded = index(&[a,b,b,a,a,b],6,rect);
        assert_eq!(coded.indices,[0,1,1,0,0,1]);
        assert_eq!(coded.colors,[[0,0,0],[0,2,98]]);
    }

    #[test]
    fn palette_capacity_and_transparency() {
        let mut pixels: Vec<_> = (0..=255).map(|r| [r,9,3,255]).collect();
        let rect = Rect { x:0, y:0, w:256, h:1 };
        let exact = index(&pixels,256,rect);
        assert!(exact.exact && !exact.transparent);
        assert_eq!(exact.colors.len(),256);
        assert_eq!(exact.indices, (0..=255).collect::<Vec<u8>>());
        pixels[12][3] = 0;
        let alpha = index(&pixels,256,rect);
        assert!(alpha.exact && alpha.transparent);
        assert_eq!(alpha.indices[12],0);
        assert_eq!(alpha.indices[0],1);
        pixels.push([12,9,3,255]);
        let reduced = index(&pixels,257,Rect { w:257, ..rect });
        assert!(!reduced.exact && reduced.transparent);
        assert_eq!(reduced.indices[12],0);
        assert_eq!(reduced.colors.len(),33);
        assert_eq!(reduced.colors[reduced.indices[0] as usize],[4,9,3]);
    }

    #[test]
    fn animation_metadata_and_disposal() {
        let image = Image { width:2, height:1, loops:Some(513), frames:vec![
            Frame { rgba:vec![1,2,3,255,4,5,6,255], delay_cs:0x1234 },
            Frame { rgba:vec![0;8], delay_cs:3 },
        ] };
        let bytes = write(&image).unwrap();
        assert_eq!(&bytes[..13],b"GIF89a\x02\0\x01\0\x70\0\0");
        assert_eq!(&bytes[13..32],b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x01\x02\0");
        assert_eq!(&bytes[32..40],&[0x21,0xf9,4,8,0x34,0x12,0,0]);
        assert_eq!(&bytes[40..50],&[0x2c,0,0,0,0,2,0,1,0,0x80]);
        assert_eq!(&bytes[50..57],&[1,2,3,4,5,6,2]);
        assert!(bytes.windows(8).any(|s| s == [0x21,0xf9,4,9,3,0,0,0]));
        assert_eq!(bytes.last(),Some(&0x3b));
    }

    #[test]
    fn changed_rectangle_and_repeated_frame() {
        let full = Rect { x:0, y:0, w:5, h:4 };
        let canvas = [[0;4];20];
        let same = full.changed(&canvas,&canvas);
        assert_eq!((same.x,same.y,same.w,same.h),(0,0,1,1));
        let mut next = canvas;
        next[7] = [2;4];
        next[18] = [3;4];
        let rect = full.changed(&next,&canvas);
        assert_eq!((rect.x,rect.y,rect.w,rect.h),(2,1,2,3));
        assert_eq!(rect.pixels(&next,5).collect::<Vec<_>>(),
                   [[2;4],[0;4],[0;4],[0;4],[0;4],[3;4]]);
    }

    #[test]
    fn sub_block_length_limit() {
        let mut bytes = Vec::new();
        sub_blocks(&mut bytes,&[42;511]);
        assert_eq!(bytes.len(),515);
        assert_eq!(bytes[0],255);
        assert_eq!(bytes[256],255);
        assert_eq!(&bytes[512..],&[1,42,0]);
    }
}
