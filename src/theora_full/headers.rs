//! Theora specification, chapter 6. https://www.theora.org/doc/Theora.pdf
use super::{invalid,unsupported,Bits,R};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Info {
    pub version:[u8;3],
    /// Dimensions of the full coded luma plane, in pixels.
    pub width:usize,
    pub height:usize,
    pub pic_width:usize,
    pub pic_height:usize,
    /// Offset of the displayable picture from the lower left.
    pub pic_x:usize,
    pub pic_y:usize,
    pub fps:[u32;2],
    /// Pixel aspect ratio. A zero in either field means unspecified.
    pub aspect:[u32;2],
    pub color_space:u8,
    pub bitrate:u32,
    pub quality:u8,
    /// Number of low bits in the granule position for the frame delta.
    pub shift:u8,
    /// 0, 2 and 3 denote 4:2:0, 4:2:2 and 4:4:4 respectively.
    pub pf:u8,
    pub superblocks:u32,
    pub blocks:u64,
    pub macroblocks:u32,
}

#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct Comments {
    pub vendor:String,
    /// Complete NAME=value strings in packet order, including repeated names.
    pub comments:Vec<String>,
    /// Chapter 6 explicitly permits a short comment packet. Keep the complete
    /// fields and report the truncation without blocking video decoding.
    pub truncated:bool,
}

fn payload(packet:&[u8],kind:u8) -> R<&[u8]> {
    if packet.first()!=Some(&kind) || packet.get(1..7)!=Some(b"theora") {
        return Err(invalid(&format!("missing Theora header {kind:#x} signature")));
    }
    Ok(&packet[7..])
}

fn identification(packet:&[u8]) -> R<Info> {
    let mut b=Bits::new(payload(packet,0x80)?);
    let version=[b.read(8)? as u8,b.read(8)? as u8,b.read(8)? as u8];
    if version[..2]!=[3,2] {
        return Err(unsupported(&format!("Theora version {}.{}",version[0],version[1])));
    }
    let (mw,mh)=(b.read(16)?,b.read(16)?);
    let (width,height)=((mw*16) as usize,(mh*16) as usize);
    let (pic_width,pic_height)=(b.read(24)? as usize,b.read(24)? as usize);
    let (pic_x,pic_y)=(b.read(8)? as usize,b.read(8)? as usize);
    // §2 and Fig. 2.1 constrain the entire picture, including its origin.
    if width==0 || height==0 || pic_width==0 || pic_height==0
        || pic_x+pic_width>width || pic_y+pic_height>height {
        return Err(invalid("empty or out-of-frame Theora picture in identification header"));
    }
    let fps=[b.read(32)?,b.read(32)?];
    if fps.contains(&0) { return Err(invalid("zero Theora frame-rate numerator or denominator")); }
    let aspect=[b.read(24)?,b.read(24)?];
    let color_space=b.read(8)? as u8;
    if color_space>2 { return Err(unsupported("reserved Theora color space")); }
    let bitrate=b.read(24)?;
    let quality=b.read(6)? as u8;
    let shift=b.read(5)? as u8;
    let pf=b.read(2)? as u8;
    if pf==1 || b.read(3)?!=0 {
        return Err(invalid("reserved Theora pixel format or identification flags"));
    }
    // Tables 6.5 and 6.6. NBS needs up to 36 bits even though NMBS fits 32.
    let macroblocks=mw*mh;
    let blocks=u64::from(macroblocks)*[6,0,8,12][pf as usize];
    let chroma_w=mw.div_ceil(if pf==3 {2} else {4});
    let chroma_h=mh.div_ceil(if pf==0 {4} else {2});
    let superblocks=mw.div_ceil(2)*mh.div_ceil(2)+2*chroma_w*chroma_h;
    Ok(Info {version,width,height,pic_width,pic_height,pic_x,pic_y,fps,aspect,
        color_space,bitrate,quality,shift,pf,superblocks,blocks,macroblocks})
}

/// The three headers in the way in which Matroska keeps them (RFC 9559 and its codec
/// specification, V_THEORA): how many there are without the last one, the sizes of these in
/// bytes that are summed up until one is below 255, and the headers.
pub fn laced(headers:[&[u8];3]) -> Vec<u8> {
    let mut all=vec![2];
    for header in &headers[..2] {
        all.extend(std::iter::repeat_n(255,header.len()/255));
        all.push((header.len()%255) as u8);
    }
    for header in headers { all.extend(header); }
    all
}

pub fn unlaced(private:&[u8]) -> Option<[Vec<u8>;3]> {
    let mut rest=private.strip_prefix(&[2])?;
    let mut sizes=[0usize;2];
    for size in &mut sizes {
        loop {
            let (&byte,behind)=rest.split_first()?;
            rest=behind;
            *size+=usize::from(byte);
            if byte<255 { break; }
        }
    }
    let (first,rest)=rest.split_at_checked(sizes[0])?;
    let (second,third)=rest.split_at_checked(sizes[1])?;
    (!third.is_empty()).then(|| [first,second,third].map(<[u8]>::to_vec))
}

#[test]
fn headers_come_back_from_matroska() {
    for sizes in [[42,254,3],[42,255,1],[510,0,900]] {
        let headers=sizes.map(|size| vec![size as u8;size]);
        let all=laced([&headers[0],&headers[1],&headers[2]]);
        assert_eq!(unlaced(&all).as_ref(),Some(&headers));
        assert_eq!(unlaced(&all[..all.len()-sizes[2]]),None);
    }
}

// §6.3.1 stores these lengths little-endian, unlike the packet bit fields.
fn length(data:&mut &[u8]) -> Option<usize> {
    let (field,rest)=data.split_at_checked(4)?;
    *data=rest;
    Some(u32::from_le_bytes(field.try_into().ok()?) as usize)
}

fn text<'a>(data:&mut &'a [u8]) -> R<Option<&'a str>> {
    let Some(n)=length(data) else { return Ok(None); };
    let Some((field,rest))=data.split_at_checked(n) else { return Ok(None); };
    *data=rest;
    std::str::from_utf8(field).map(Some).map_err(|_|invalid("invalid UTF-8 in Theora comments"))
}

fn comments(packet:&[u8]) -> R<Comments> {
    let mut data=payload(packet,0x81)?;
    let mut result=Comments {truncated:true,..Comments::default()};
    let Some(vendor)=text(&mut data)? else { return Ok(result); };
    result.vendor=vendor.to_owned();
    let Some(n)=length(&mut data) else { return Ok(result); };
    // Never reserve from the untrusted vector count or length.
    for i in 0..n {
        let Some(value)=text(&mut data)? else { return Ok(result); };
        if i>=65536 { return Err(unsupported("more than 65536 complete Theora comments")); }
        if !value.split_once('=').is_some_and(|(name,_)|name.bytes().all(|v|(0x20..=0x7d).contains(&v))) {
            return Err(invalid(&format!("invalid Theora comment field {i}")));
        }
        result.comments.try_reserve(1).map_err(|_|unsupported("too many Theora comments"))?;
        result.comments.push(value.to_owned());
    }
    result.truncated=false;
    Ok(result)
}

fn ilog(v:usize) -> usize { (usize::BITS-v.leading_zeros()) as usize }

fn scales(b:&mut Bits<'_>) -> R<[u32;64]> {
    let n=b.read(4)? as usize+1;
    let mut table=[0;64];
    for v in &mut table { *v=b.read(n)?; }
    Ok(table)
}

// A knot specifies the base matrix at one quantizer index. Interior knots
// belong to both adjacent intervals and have the same value from either side.
#[derive(Clone,Copy)]
struct Knot {
    qi:usize,
    index:usize,
}

fn ranges(b:&mut Bits<'_>,count:usize) -> R<Vec<Knot>> {
    let mut knots=Vec::new();
    let mut qi=0;
    loop {
        let index=b.read(ilog(count-1))? as usize;
        if index>=count { return Err(invalid("Theora quantization matrix index out of range")); }
        knots.push(Knot {qi,index});
        if qi==63 { return Ok(knots); }
        qi+=b.read(ilog(62-qi))? as usize+1;
        if qi>63 { return Err(invalid("Theora quantization ranges exceed 63")); }
    }
}

// §§6.4.2–6.4.3. Build each table in natural coefficient order. Shared
// ranges still require reapplying the minimum for the destination type.
fn matrices(b:&mut Bits<'_>) -> R<Vec<[u16;64]>> {
    let ac=scales(b)?;
    let dc=scales(b)?;
    let count=b.read(9)? as usize+1;
    if count>384 { return Err(invalid("more than 384 Theora base matrices")); }
    let mut bases=Vec::new();
    for _ in 0..count {
        let mut base=[0;64];
        for v in &mut base { *v=b.read(8)?; }
        bases.push(base);
    }
    let mut sets:Vec<Vec<Knot>>=Vec::new();
    let mut result=Vec::with_capacity(6*64);
    for set in 0..6 {
        let knots=if set==0 || b.read(1)?!=0 {
            ranges(b,count)?
        } else {
            let from=if set>=3 && b.read(1)?!=0 {set-3} else {set-1};
            sets[from].clone()
        };
        let dc_min=if set<3 {16} else {32};
        for pair in knots.windows(2) {
            let (a,z)=(pair[0],pair[1]);
            let span=(z.qi-a.qi) as u32;
            for qi in a.qi..z.qi+usize::from(z.qi==63) {
                let left=(z.qi-qi) as u32;
                let right=(qi-a.qi) as u32;
                let mut matrix=[0;64];
                for (ci,value) in matrix.iter_mut().enumerate() {
                    let mix=left*bases[a.index][ci]+right*bases[z.index][ci];
                    // Round the interpolated base first, then truncate the
                    // scaled value in hundredths before the DCT factor of 4.
                    let base=(2*mix+span)/(2*span);
                    let (scale,min)=if ci==0 {(dc[qi],dc_min)} else {(ac[qi],dc_min/2)};
                    *value=(scale*base/100*4).clamp(min,4096) as u16;
                }
                result.push(matrix);
            }
        }
        sets.push(knots);
    }
    Ok(result)
}

// §6.4.4 describes a full tree in preorder. A branch's left child is the
// next node, so we only store the right index. A full tree with 32 leaves
// has exactly 63 nodes. A single leaf is a valid zero-bit code.
#[derive(Clone,Copy)]
enum Node { Token(u8), Branch(u8) }

fn subtree(b:&mut Bits<'_>,nodes:&mut Vec<Node>,depth:u8) -> R<()> {
    if depth>32 || nodes.len()>=63 {
        return Err(invalid("Theora token tree exceeds 32 bits or 32 entries"));
    }
    if b.read(1)?!=0 {
        nodes.push(Node::Token(b.read(5)? as u8));
    } else {
        let parent=nodes.len();
        nodes.push(Node::Branch(0));
        subtree(b,nodes,depth+1)?;
        nodes[parent]=Node::Branch(nodes.len() as u8);
        subtree(b,nodes,depth+1)?;
    }
    Ok(())
}

pub(super) struct Setup {
    limits:[u8;64],
    matrices:Vec<[u16;64]>,
    tables:Vec<Vec<Node>>,
}

impl Setup {
    fn read(packet:&[u8]) -> R<Self> {
        let mut b=Bits::new(payload(packet,0x82)?);
        // Fig. 6.5 and §6.4.1 specify the loop filter resolution NBITS
        // followed by the 64 limits, including zero-bit values (§5.2.5).
        let n=b.read(3)? as usize;
        let mut limits=[0;64];
        for v in &mut limits { *v=b.read(n)? as u8; }
        let matrices=matrices(&mut b)?;
        let mut tables=Vec::with_capacity(80);
        for _ in 0..80 {
            let mut nodes=Vec::new();
            subtree(&mut b,&mut nodes,0)?;
            tables.push(nodes);
        }
        Ok(Self {limits,matrices,tables})
    }

    pub(super) fn limit(&self,qi:usize) -> u8 { self.limits[qi] }

    pub(super) fn matrix(&self,qti:usize,pli:usize,qi:usize) -> &[u16;64] {
        &self.matrices[(qti*3+pli)*64+qi]
    }

    pub(super) fn token(&self,table:usize,b:&mut Bits<'_>) -> R<u8> {
        let nodes=self.tables.get(table).ok_or_else(||invalid("invalid Theora token table index"))?;
        let mut i=0;
        loop {
            match nodes[i] {
                Node::Token(v)=>return Ok(v),
                Node::Branch(right)=>i=if b.read(1)?==0 {i+1} else {right as usize},
            }
        }
    }
}

pub(super) fn parse(id:&[u8],comment:&[u8],setup:&[u8]) -> R<(Info,Comments,Setup)> {
    Ok((identification(id)?,comments(comment)?,Setup::read(setup)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // §5 packs fields from the most significant bit down.
    struct Packet(Vec<u8>,usize);

    impl Packet {
        fn new(kind:u8) -> Self {
            let mut data=b"\x80theora".to_vec();
            data[0]=kind;
            Self(data,0)
        }

        fn bits(&mut self,v:u32,n:usize) {
            assert!(n==32 || v<(1<<n));
            for i in (0..n).rev() {
                if self.1==0 { self.0.push(0); }
                *self.0.last_mut().unwrap()|=(((v>>i)&1) as u8)<<(7-self.1);
                self.1=(self.1+1)%8;
            }
        }

        fn leaf(&mut self,token:u32) { self.bits(32+token,6); }
    }

    fn id(pf:u32) -> Vec<u8> {
        let mut p=Packet::new(0x80);
        for (v,n) in [(0x03022a,24),(5,16),(3,16),(7,24),(3,24),(73,8),(45,8),
            (30000,32),(1001,32),(0,24),(65537,24),(2,8),(0xffffff,24),
            (63,6),(31,5),(pf,2),(0,3)] { p.bits(v,n); }
        p.0
    }

    #[test]
    fn identification_geometry_rate_and_revision() {
        for (pf,superblocks,blocks) in [(0,10,90),(2,14,120),(3,18,180)] {
            let info=identification(&id(pf)).unwrap();
            assert_eq!(info,Info {version:[3,2,42],width:80,height:48,pic_width:7,pic_height:3,
                pic_x:73,pic_y:45,fps:[30000,1001],aspect:[0,65537],color_space:2,bitrate:0xffffff,
                quality:63,shift:31,pf:pf as u8,superblocks,blocks,macroblocks:15});
        }
        let mut huge=id(3);
        huge[10..14].fill(255);
        let info=identification(&huge).unwrap();
        assert_eq!(info.blocks,12*65535u64*65535);
        assert_eq!(info.superblocks,3<<30);
        assert!(identification(&id(1)).is_err());
        for i in 0..42 { assert!(identification(&id(0)[..i]).is_err()); }
        for (index,value) in [(0,0x81),(2,0),(7,2),(8,1),(11,0),(13,0),(20,74),(21,46),
            (29,0),(36,3),(41,1)] {
            let mut packet=id(0);
            packet[index]=value;
            if index==29 { packet[26..30].fill(0); }
            assert!(identification(&packet).is_err(),"byte {index}");
        }
    }

    fn tagged(fields:&[&[u8]]) -> Vec<u8> {
        let mut data=b"\x81theora\x03\0\0\0abc".to_vec();
        data.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        for &field in fields {
            data.extend_from_slice(&(field.len() as u32).to_le_bytes());
            data.extend_from_slice(field);
        }
        data
    }

    #[test]
    fn comment_strings_duplicates_and_short_packet() {
        let data=tagged(&[b"Title=a=b",b"TITLE=\0",b"=\xc3\xa9"]);
        let c=comments(&data).unwrap();
        assert_eq!(c.vendor,"abc");
        assert_eq!(c.comments,["Title=a=b","TITLE=\0","=é"]);
        assert!(!c.truncated);
        for i in 0..7 { assert!(comments(&data[..i]).is_err()); }
        for i in 7..data.len() { assert!(comments(&data[..i]).unwrap().truncated); }
        let mut huge=data.clone();
        huge[14..18].fill(255);
        let c=comments(&huge).unwrap();
        assert!(c.truncated && c.comments.len()==3);
        huge[18..22].fill(255);
        assert!(comments(&huge).unwrap().comments.is_empty());
        let many=tagged(&vec![b"=".as_slice();65537]);
        assert!(comments(&many).is_err());
        let c=comments(&many[..many.len()-1]).unwrap();
        assert!(c.truncated && c.comments.len()==65536);
        for field in [b"not a pair".as_slice(),b"~=",b"\0=",b"FOO=\xff"] {
            assert!(comments(&tagged(&[field])).is_err());
        }
    }

    fn setup() -> Vec<u8> {
        let mut p=Packet::new(0x82);
        p.bits(7,3);
        for i in 0..64 { p.bits(127-i,7); }
        p.bits(15,4);
        for i in 0..64 { p.bits(if i==63 {65535} else {155},16); }
        p.bits(7,4);
        for i in 0..64 { p.bits(if i==4 {0} else {250},8); }
        p.bits(2,9);
        for base in [[5,7,255],[10,14,0],[30,2,101]] {
            for v in base { p.bits(v,8); }
            for _ in 3..64 { p.bits(0,8); }
        }
        // Intra Y has knots at 0, 2, 63. Cb reuses it. Cr is constant.
        for (v,n) in [(0,2),(1,6),(1,2),(60,6),(2,2),(0,1),(1,1),(2,2),(62,6),(2,2)] {
            p.bits(v,n);
        }
        p.bits(0b00_01_01,6); // Previous set, corresponding Cb, corresponding Cr.
        p.bits(0,1);
        p.leaf(9);
        p.bits(0,1);
        p.leaf(9);
        p.leaf(31);
        for i in 1..80 { p.leaf(i%32); }
        p.0
    }

    #[test]
    fn quantization_knots_rounding_copy_and_limits() {
        let data=setup();
        let (_,_,s)=parse(&id(0),&tagged(&[]),&data).unwrap();
        assert_eq!([s.limit(0),s.limit(63)],[127,64]);
        assert_eq!(s.matrix(0,0,0)[..4],[48,40,1580,8]);
        // The halfway bases are 7.5, 10.5 and 127.5. Round before scaling.
        assert_eq!(s.matrix(0,0,1)[..4],[80,68,792,8]);
        assert_eq!(s.matrix(0,0,2)[..4],[100,84,8,8]);
        assert_eq!(s.matrix(0,0,3)[..4],[100,84,12,8]);
        assert_eq!(s.matrix(0,0,63)[..4],[300,4096,4096,8]);
        assert_eq!(s.matrix(0,1,4)[0],16);
        assert_eq!(s.matrix(1,1,4)[0],32);
        assert_eq!(s.matrix(1,0,0)[..4],[300,16,624,16]);
        assert_eq!(s.matrix(1,1,0)[..4],[48,40,1580,16]);
        assert_eq!(s.matrix(1,2,0),s.matrix(1,0,0));
        assert!(Setup::read(&data[..data.len()-1]).is_err());
    }

    #[test]
    fn huffman_duplicates_zero_bit_codes_and_packet_end() {
        let s=Setup::read(&setup()).unwrap();
        let mut b=Bits::new(&[0b0101_1111]);
        for code in [9,9,31,31] { assert_eq!(s.token(0,&mut b).unwrap(),code); }
        assert!(s.token(0,&mut b).is_err());
        let mut empty=Bits::new(&[]);
        assert_eq!(s.token(79,&mut empty).unwrap(),15);
        assert!(s.token(80,&mut empty).is_err());
    }

    fn plain(count:u32) -> Packet {
        let mut p=Packet::new(0x82);
        p.bits(0,3);
        for _ in 0..2 {
            p.bits(0,4);
            for _ in 0..64 { p.bits(1,1); }
        }
        p.bits(count-1,9);
        if count<=384 { for _ in 0..64*count { p.bits(0,8); } }
        p
    }

    #[test]
    fn zero_bit_indices_and_bad_quantization_parameters() {
        let mut p=plain(1);
        p.bits(61,6); // Length 62, then ilog(0) for both index and final size.
        p.bits(0,8);
        for _ in 0..80 { p.leaf(0); }
        let s=Setup::read(&p.0).unwrap();
        assert_eq!(s.limit(33),0);
        assert_eq!(s.matrix(1,2,63)[..2],[32,16]);
        assert!(Setup::read(&plain(385).0).err().unwrap().message.contains("384"));
        let mut p=plain(1);
        p.bits(63,6);
        p.0.extend_from_slice(&setup());
        assert!(Setup::read(&p.0).is_err());
        let mut p=plain(3);
        p.bits(0,2);
        p.bits(62,6);
        p.bits(3,2);
        p.0.extend_from_slice(&setup());
        assert!(Setup::read(&p.0).is_err());
    }

    #[test]
    fn huffman_tree_limits_before_recursion() {
        fn tree(p:&mut Packet,count:u32) {
            if count==1 { p.leaf(1); }
            else {
                p.bits(0,1);
                tree(p,count/2);
                tree(p,count-count/2);
            }
        }
        for count in [32,33] {
            let mut p=Packet::new(0x82);
            tree(&mut p,count);
            let mut b=Bits::new(&p.0[7..]);
            assert_eq!(subtree(&mut b,&mut Vec::new(),0).is_ok(),count==32);
        }
        let mut b=Bits::new(&[0;512]);
        assert!(subtree(&mut b,&mut Vec::new(),0).is_err());
        assert_eq!(b.pos,33);
    }
}
