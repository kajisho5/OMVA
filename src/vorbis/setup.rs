//! Stream headers and mapping topology (§§4.2 and 5).
use super::{book::Book,floor::Floor,residue::Residue,invalid,feature,Bits,R,ilog};

pub(super) struct Mapping {
    pub pairs: Vec<(usize,usize)>,
    pub mux: Vec<usize>,
    pub submaps: Vec<(usize,usize)>,
}

pub struct Setup {
    pub channels: usize,
    pub rate: u32,
    pub sizes: [usize;2],
    pub(super) books: Vec<Book>,
    pub(super) floors: Vec<Floor>,
    pub(super) residues: Vec<Residue>,
    pub(super) maps: Vec<Mapping>,
    pub(super) modes: Vec<(bool,usize)>,
}

fn header(data: &[u8], kind: u8) -> R<&[u8]> {
    if data.len()<7 || data[0]!=kind || &data[1..7]!=b"vorbis" {
        return Err(invalid(&format!("expected type {kind} header")));
    }
    Ok(&data[7..])
}

fn word(data: &mut &[u8]) -> R<usize> {
    let mut b=Bits::new(data);
    let n=b.get(32)?;
    *data=&data[4..];
    Ok(n)
}

fn string(data: &mut &[u8]) -> R<()> {
    let len=word(data)?;
    let text=data.get(..len).ok_or_else(|| invalid("truncated comment string"))?;
    std::str::from_utf8(text).map_err(|_| invalid("invalid UTF-8 in comments"))?;
    *data=&data[len..];
    Ok(())
}

fn comments(mut data: &[u8]) -> R<()> {
    string(&mut data)?;
    for _ in 0..word(&mut data)? { string(&mut data)?; }
    Bits::new(data).expect(1,1)
}

impl Setup {
    pub fn parse(id: &[u8], comment: &[u8], setup: &[u8]) -> R<Self> {
        let mut b=Bits::new(header(id,1)?);
        let version=b.get(32)?;
        if version!=0 { return Err(feature(&format!("version {version}"))); }
        let channels=b.get(8)?;
        let rate=b.get(32)? as u32;
        if channels==0 || rate==0 { return Err(invalid("zero channels or sample rate")); }
        for _ in 0..3 { b.get(32)?; }
        let sizes=[1<<b.get(4)?,1<<b.get(4)?];
        if sizes[0]<64 || sizes[1]>8192 || sizes[0]>sizes[1] {
            return Err(invalid(&format!("block sizes {sizes:?}")));
        }
        b.expect(1,1)?;
        comments(header(comment,3)?)?;
        let mut b=Bits::new(header(setup,5)?);
        let mut books=Vec::new();
        let mut budget=4*1024*1024;
        for _ in 0..=b.get(8)? { books.push(Book::read(&mut b,&mut budget)?); }
        for _ in 0..=b.get(6)? { b.expect(16,0)?; }
        let mut floors=Vec::new();
        for _ in 0..=b.get(6)? { floors.push(Floor::read(&mut b,&books)?); }
        let mut residues=Vec::new();
        for _ in 0..=b.get(6)? { residues.push(Residue::read(&mut b,&books)?); }
        let mut maps=Vec::new();
        for _ in 0..=b.get(6)? {
            b.expect(16,0)?;
            let count=if b.flag()? {b.get(4)?+1} else {1};
            let mut pairs=Vec::new();
            if b.flag()? {
                let n=ilog(channels-1);
                for _ in 0..=b.get(8)? {
                    let magnitude=b.index(n,channels)?;
                    let angle=b.index(n,channels)?;
                    if magnitude==angle { return Err(invalid("coupling a channel to itself")); }
                    pairs.push((magnitude,angle));
                }
            }
            b.expect(2,0)?;
            let mut mux=vec![0;channels];
            if count>1 {
                for m in &mut mux { *m=b.index(4,count)?; }
            }
            let mut submaps=Vec::new();
            for _ in 0..count {
                b.get(8)?;
                submaps.push((b.index(8,floors.len())?,b.index(8,residues.len())?));
            }
            maps.push(Mapping { pairs,mux,submaps });
        }
        let mut modes=Vec::new();
        for _ in 0..=b.get(6)? {
            let long=b.flag()?;
            b.expect(32,0)?;
            modes.push((long,b.index(8,maps.len())?));
        }
        b.expect(1,1)?;
        Ok(Self { channels,rate,sizes,books,floors,residues,maps,modes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing() {
        assert!(header(b"\x01vorbis",1).is_ok());
        assert!(header(b"\x05vorbis",3).is_err());
        assert!(comments(&[0;9]).is_err());
        let mut data=[0;9];
        data[8]=1;
        comments(&data).unwrap();
        data[3]=128;
        assert!(comments(&data).is_err());
    }
}
