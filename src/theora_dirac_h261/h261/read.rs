use super::*;
use vlc::{AC,CBP,MBA,MVD};

struct Bits<'a> { data:&'a [u8],pos:usize }
impl Bits<'_> {
    fn left(&self) -> usize { self.data.len().saturating_mul(8)-self.pos }
    // Zero-extend only for lookahead. Reads must fit the actual packet.
    fn peek(&self,n:usize) -> usize {
        let p = &self.data[self.pos/8..];
        let v = if p.len()>=4 { u32::from_be_bytes(p[..4].try_into().unwrap()) } else {
            let mut a = [0;4];
            a[..p.len()].copy_from_slice(p);
            u32::from_be_bytes(a)
        };
        ((v<<(self.pos%8))>>(32-n)) as usize
    }
    fn get(&mut self,n:usize) -> R<usize> {
        if self.left()<n { return Err(bad("truncated H.261 field")); }
        let v = self.peek(n);
        self.pos+=n;
        Ok(v)
    }
    fn quant(&mut self) -> R<i32> {
        match self.get(5)? { 0=>Err(bad("zero H.261 quantizer")),q=>Ok(q as i32) }
    }
    fn spare(&mut self) -> R<()> {
        while self.get(1)?!=0 { self.get(8)?; }
        Ok(())
    }
    fn symbol(&mut self,table:&[(u8,u8)],width:usize) -> R<usize> {
        let v = self.peek(width);
        for (i,&(n,code)) in table.iter().enumerate() {
            if n!=0 && v>>(width-n as usize)==code as usize {
                self.get(n as usize)?;
                return Ok(i);
            }
        }
        Err(bad("invalid H.261 address or block pattern"))
    }
    fn motion(&mut self,base:i32) -> R<i32> {
        let v = self.peek(11);
        for (i,&(n,code)) in MVD.iter().enumerate() {
            let word = v>>(11-n);
            let d = if word==code as usize { i as i32 }
                else if (1..16).contains(&i) && word==code as usize+1 { -(i as i32) }
                else { continue };
            self.get(n as usize)?;
            let x = (base+d+16).rem_euclid(32)-16;
            if x== -16 { return Err(bad("H.261 vector exceeds 15")); }
            return Ok(x);
        }
        Err(bad("invalid H.261 motion difference"))
    }

    fn coefficients(&mut self,intra:bool,q:i32,stats:&mut Stats) -> R<Block> {
        static LOOKUP:OnceLock<[u8;8192]> = OnceLock::new();
        let lookup = LOOKUP.get_or_init(|| {
            let mut t = [255;8192];
            for (i,&(_,_,n,code)) in AC.iter().enumerate() {
                let width = 8192>>n;
                let start = code as usize*width;
                t[start..start+width].fill(i as u8);
            }
            t
        });
        let mut block = [0;64];
        let mut index = 0;
        if intra {
            let dc = match self.get(8)? {
                0|128=>return Err(bad("forbidden H.261 intra DC")),
                255=>128,v=>v as i32,
            };
            block[0] = dc*8;
            index = 1;
        }
        loop {
            let (run,level) = if index==0 && self.peek(1)==1 {
                (0,if self.get(2)?==2 {1} else {-1})
            } else if self.peek(2)==2 {
                self.get(2)?;
                break;
            } else if self.peek(6)==1 {
                self.get(6)?;
                let skip = self.get(6)?;
                let v = self.get(8)? as i8;
                if matches!(v,0|-128) { return Err(bad("forbidden H.261 escape level")); }
                stats.escapes+=1;
                (skip,i32::from(v))
            } else {
                let &(skip,mag,n,_) = AC.get(lookup[self.peek(13)] as usize)
                    .ok_or_else(|| bad("invalid H.261 coefficient code"))?;
                self.get(n as usize)?;
                (skip as usize,i32::from(mag)*if self.get(1)?==0 {1} else {-1})
            };
            index+=run;
            if index>=64 { return Err(bad("H.261 coefficient beyond block")); }
            if index!=0 { stats.ac+=1; }
            block[SCAN[index]] = reconstruct(q,level);
            index+=1;
        }
        Ok(block)
    }

    // Raw bitstreams can run directly into a non-aligned PSC. Packet
    // writers may instead append up to seven zero bits at end of picture.
    fn boundary(&mut self,stuffed:bool) -> bool {
        if self.left()==0 || self.peek(20)==16 && self.left()>=20 { return true; }
        // A partial final stuffing word must not be mistaken for
        // packet alignment after a series of complete stuffing words.
        if stuffed { return false; }
        let pad = (8-self.pos%8)%8;
        if pad==0 || self.left()<pad || self.peek(pad)!=0 { return false; }
        self.pos+=pad;
        if self.left()==0 || self.peek(20)==16 && self.left()>=20 { return true; }
        self.pos-=pad;
        false
    }
}

#[derive(Debug)]
pub struct Picture {
    pub cif:bool,pub tr:u8,pub split_screen:bool,pub document:bool,pub release:bool,pub still:bool,
    pub pixels:Vec<u8>,pub stats:Stats,
}

fn picture(bits:&mut Bits<'_>,previous:&[u8]) -> R<Picture> {
    if bits.get(20)?!=16 { return Err(bad("missing H.261 picture start")); }
    let tr = bits.get(5)? as u8;
    let flags = bits.get(6)?;
    let cif = flags&4!=0;
    let grid = Grid::new(cif);
    let reference = previous.len()==grid.bytes();
    let mut pixels = if reference { previous.to_vec() } else { vec![0;grid.bytes()] };
    let mut stats = Stats::default();
    bits.spare()?;
    for g in 0..grid.groups() {
        if bits.get(16)?!=1 || bits.get(4)?!=grid.number(g) { return Err(bad("wrong H.261 group start or number")); }
        let mut q = bits.quant()?;
        if g==0 { stats.quantizer = q as u8; }
        bits.spare()?;
        let mut stuffed = false;
        let mut next = 0;
        let mut last = (0,0);
        loop {
            if bits.peek(11)==15 {
                bits.get(11)?;
                stats.stuffing+=1;
                stuffed = true;
                continue;
            }
            if g+1==grid.groups() && bits.boundary(stuffed) { break; }
            if bits.peek(16)==1 { break; }
            stuffed = false;
            let delta = bits.symbol(&MBA,11)?;
            let mb = next+delta-1;
            if mb>=33 { return Err(bad("macroblock outside H.261 group")); }
            if delta!=1 || mb%11==0 { last = (0,0); }
            next = mb+1;
            let mut kind = 1;
            while bits.get(1)?==0 {
                kind+=1;
                if kind>10 { return Err(bad("invalid H.261 macroblock type")); }
            }
            // Table 2 indexed by the length of the unary word.
            let intra = matches!(kind,4|7);
            let mc = !matches!(kind,1|4|5|7);
            let filter = matches!(kind,2|3|6);
            if matches!(kind,5|6|7|10) { q = bits.quant()?; }
            let pos = grid.origin(g,mb);
            last = if mc { (bits.motion(last.0)?,bits.motion(last.1)?) } else { (0,0) };
            if !grid.valid(pos,last) { return Err(bad("H.261 prediction leaves picture")); }
            if !intra && !reference { return Err(bad("missing H.261 reference picture")); }
            let cbp = match kind { 4|7=>63,3|9=>0,_=>bits.symbol(&CBP,9)? };
            if intra { stats.intra+=1; } else { stats.inter+=1; }
            stats.motion+=usize::from(last!=(0,0));
            stats.filtered+=usize::from(filter);
            for k in 0..6 {
                let (at,w) = grid.block(pos,k);
                let p = if intra { [0;64] } else { predict(previous,(at,w),component(last,k),filter) };
                let e = if cbp&(32>>k)==0 { [0;64] } else {
                    let coeff = bits.coefficients(intra,q,&mut stats)?;
                    if coeff[1..].iter().all(|&x| x==0) { [((coeff[0]+4)>>3).clamp(-256,255);64] }
                    else { transform(&coeff,true) }
                };
                for i in 0..64 { pixels[at+i/8*w+i%8] = (p[i]+e[i]).clamp(0,255) as u8; }
            }
        }
    }
    stats.skipped = 33*grid.groups()-stats.intra-stats.inter;
    if !reference && stats.skipped>0 { return Err(bad("skipped blocks without H.261 reference")); }
    Ok(Picture { cif,tr,split_screen:flags&32!=0,document:flags&16!=0,release:flags&8!=0,
        still:flags&2==0,pixels,stats })
}

#[derive(Default,Clone)]
pub struct Decoder { pub(super) previous:Vec<u8> }
impl Decoder {
    /// One packet. Only successful pictures replace the reference.
    pub fn decode(&mut self,packet:&[u8]) -> R<Picture> {
        let mut bits = Bits { data:packet,pos:0 };
        let p = picture(&mut bits,&self.previous)?;
        if bits.left()!=0 { return Err(bad("extra data after H.261 packet")); }
        self.previous.clone_from(&p.pixels);
        Ok(p)
    }
}

pub struct Pictures<'a> { bits:Bits<'a>,decoder:Decoder }
impl<'a> Pictures<'a> {
    pub fn new(bytes:&'a [u8]) -> Self {
        Self { bits:Bits {data:bytes,pos:0},decoder:Decoder::default() }
    }
    pub fn bit_position(&self) -> usize { self.bits.pos }
}
impl Iterator for Pictures<'_> {
    type Item = R<Picture>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.bits.left()==0 { return None; }
        let result = picture(&mut self.bits,&self.decoder.previous);
        match &result {
            Ok(p)=>self.decoder.previous.clone_from(&p.pixels),
            Err(_)=>self.bits.pos+=self.bits.left(),
        }
        Some(result)
    }
}

pub fn h261_decode(b:&[u8]) -> R<(bool,u8,Vec<u8>)> {
    let p = Decoder::default().decode(b)?;
    Ok((p.cif,p.tr,p.pixels))
}
