//! H.261 elementary stream, planar eight-bit Y, Cb and Cr in 4:2:0 order.
//! Each picture depends only on the last reconstructed picture.
use super::{bad,no,R};
use crate::math::cos_pi;
use std::sync::OnceLock;
mod vlc;
mod read;
pub use read::{Decoder,Picture,Pictures,h261_decode};
mod write;
pub use write::{Encoder,Rate,h261_encode};

type Block = [i32;64];
type Vector = (i32,i32);

// Figure 12, positions in the spatially indexed coefficient array.
const SCAN:[usize;64] = [
    0,1,8,16,9,2,3,10,17,24,32,25,18,11,4,5,
    12,19,26,33,40,48,41,34,27,20,13,6,7,14,21,28,
    35,42,49,56,57,50,43,36,29,22,15,23,30,37,44,51,
    58,59,52,45,38,31,39,46,53,60,61,54,47,55,62,63,
];

fn reconstruct(q:i32,level:i32) -> i32 {
    (level.signum()*(q*(2*level.abs()+1)-(1-q%2))).clamp(-2048,2047)
}

// Section 3.2.4. Retain both 20-bit factors until the final rounding.
// Even for 64 coefficients of magnitude 2048 the sum fits in 56 bits.
fn transform(input:&Block,inverse:bool) -> Block {
    static BASIS:OnceLock<[[[i64;8];8];2]> = OnceLock::new();
    let basis = &BASIS.get_or_init(|| {
        let mut b = [[[0;8];8];2];
        for f in 0..8 {
            for x in 0..8 {
                let angle = if f==0 { 0.25 } else { ((2*x+1)*f) as f64/16. };
                let t = cos_pi(angle)*524288.;
                let w = (t+if t<0. {-0.5} else {0.5}) as i64;
                b[0][f][x] = w;
                b[1][x][f] = w;
            }
        }
        b
    })[inverse as usize];
    let mut tmp = [[0i64;8];8];
    for (y,line) in input.chunks_exact(8).enumerate() {
        for (k,&v) in line.iter().enumerate() {
            if v!=0 { for x in 0..8 { tmp[x][y]+=basis[x][k]*i64::from(v); } }
        }
    }
    let mut out = [0;64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 1i64<<39;
            for k in 0..8 { sum+=basis[y][k]*tmp[x][k]; }
            let v = (sum>>40) as i32;
            out[y*8+x] = if inverse { v.clamp(-256,255) } else { v };
        }
    }
    out
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Grid { w:usize,h:usize }
impl Grid {
    fn new(cif:bool) -> Self {
        if cif { Self {w:352,h:288} } else { Self {w:176,h:144} }
    }
    fn bytes(self) -> usize { self.w*self.h*3/2 }
    fn groups(self) -> usize { self.w*self.h/(176*48) }
    fn number(self,g:usize) -> usize { if self.w==352 { g+1 } else { g*2+1 } }
    fn origin(self,g:usize,mb:usize) -> (usize,usize) {
        let cols = self.w/176;
        ((g%cols*11+mb%11)*16,(g/cols*3+mb/11)*16)
    }
    fn valid(self,(x,y):(usize,usize),(dx,dy):Vector) -> bool {
        (0..=self.w as i32-16).contains(&(x as i32+dx)) &&
        (0..=self.h as i32-16).contains(&(y as i32+dy))
    }
    fn block(self,(x,y):(usize,usize),k:usize) -> (usize,usize) {
        if k<4 { ((y+k/2*8)*self.w+x+k%2*8,self.w) }
        else { (self.w*self.h*k/4+y/2*(self.w/2)+x/2,self.w/2) }
    }
}

fn predict(reference:&[u8],(at,w):(usize,usize),(dx,dy):Vector,filter:bool) -> Block {
    let start = (at as i32+dy*w as i32+dx) as usize;
    let mut p = [0;64];
    for y in 0..8 {
        for x in 0..8 {
            p[y*8+x] = i32::from(reference[start+y*w+x]);
        }
    }
    if filter {
        // Each filter is local to one block. Defer division until
        // both passes have run, including the two unfiltered edges.
        let mut t = [0;64];
        for i in 0..64 {
            t[i] = if matches!(i%8,0|7) { 4*p[i] } else { p[i-1]+2*p[i]+p[i+1] };
        }
        for i in 0..64 {
            let v = if (8..56).contains(&i) { t[i-8]+2*t[i]+t[i+8] } else { 4*t[i] };
            p[i] = (v+8)>>4;
        }
    }
    p
}

fn component(mv:Vector,k:usize) -> Vector {
    if k<4 { mv } else { (mv.0/2,mv.1/2) }
}

#[derive(Clone,Copy,Default,Debug)]
pub struct Stats {
    pub intra:usize,pub inter:usize,pub skipped:usize,pub motion:usize,pub filtered:usize,
    pub ac:usize,pub escapes:usize,pub quantizer:u8,pub stuffing:usize,
}

#[cfg(test)]
mod tests;

// Figure D.1 labels the four samples clockwise as 0, 3, 2 and 1.
// Apply the same sampling phase independently to each component.
fn phase(grid:Grid,part:usize,mut visit:impl FnMut(usize,usize)) {
    let mut base = 0;
    for scale in [1,2,2] {
        let w = grid.w/scale;
        let h = grid.h/scale;
        for y in 0..h {
            for x in 0..w {
                let row = 2*y+usize::from(matches!(part,1|2));
                let col = 2*x+usize::from(part>=2);
                visit(base+y*w+x,4*base+row*2*w+col);
            }
        }
        base+=w*h;
    }
}

/// Annex D. The input to the four-picture still sequence is 352 by
/// 288 when cif is false and 704 by 576 when true.
pub fn encode_still(cif:bool,rate:Rate,full:&[u8]) -> R<Vec<u8>> {
    let grid = Grid::new(cif);
    if full.len()!=grid.bytes()*4 { return Err(bad("wrong H.261 still dimensions")); }
    let mut encoder = Encoder::new(cif,rate)?;
    let mut sub = vec![0;grid.bytes()];
    let mut sequence = Vec::new();
    for n in 0..4 {
        phase(grid,n,|i,j| sub[i] = full[j]);
        let mut packet = encoder.encode(n as u8,&sub)?;
        packet[3]&=!4;
        sequence.extend(packet);
    }
    Ok(sequence)
}

/// Assemble the last decoded version of each sub-image in a still.
pub fn assemble_still(parts:[&Picture;4]) -> R<Vec<u8>> {
    let cif = parts[0].cif;
    let grid = Grid::new(cif);
    let mut full = vec![0;grid.bytes()*4];
    for (n,sub) in parts.iter().enumerate() {
        if !sub.still || sub.tr as usize!=n || sub.cif!=cif || sub.pixels.len()!=grid.bytes() {
            return Err(bad("invalid H.261 sub-image in still"));
        }
        phase(grid,n,|i,j| full[j] = sub.pixels[i]);
    }
    Ok(full)
}
