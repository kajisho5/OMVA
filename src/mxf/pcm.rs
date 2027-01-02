// SMPTE ST 377-1 structural metadata, ST 382 clip-wrapped Wave sound.
use super::{bad,limit,primer::PROPERTIES,Pattern,R};

type Id = [u8;16];
const WAVE:Id = 0x060e2b34_04010101_0d010301_02060200u128.to_be_bytes();
const AUDIO:Id = 0x060e2b34_01020101_0d010301_16010201u128.to_be_bytes();
const SOUND:Id = 0x060e2b34_04010101_01030202_02000000u128.to_be_bytes();
const TC:Id = 0x060e2b34_04010101_01030201_01000000u128.to_be_bytes();
const INDEX:Id = 0x060e2b34_02530101_0d010201_01100100u128.to_be_bytes();
const RATE:u32 = 48000;
const PACK_LEN:u64 = 20+88+16;

fn pack(kind:u8,variant:u8) -> Id {
    [6,14,43,52,2,5,1,1,13,1,2,1,1,kind,variant,0]
}

// All non-essence values here are bounded, fixed-schema metadata under 64 KiB.
fn klv(dst:&mut Vec<u8>,key:Id,value:&[u8]) {
    dst.extend(key);
    dst.extend([0x83,0]);
    dst.extend((value.len() as u16).to_be_bytes());
    dst.extend(value);
}

fn rate(hz:u32) -> [u8;8] { ((u64::from(hz)<<32)|1).to_be_bytes() }

fn batch(ids:&[Id]) -> Vec<u8> {
    let mut out = (ids.len() as u32).to_be_bytes().to_vec();
    out.extend(16u32.to_be_bytes());
    for id in ids { out.extend(id); }
    out
}

fn string(s:&str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_be_bytes).collect()
}

struct Set(Vec<u8>);

impl Set {
    fn new(uid:Id) -> Self {
        let mut fields = Self(vec![]);
        fields.add(0x3c0a,uid);
        fields
    }
    fn add(&mut self,tag:u16,value:impl AsRef<[u8]>) {
        let bytes = value.as_ref();
        self.0.extend(tag.to_be_bytes());
        self.0.extend((bytes.len() as u16).to_be_bytes());
        self.0.extend(bytes);
    }
    fn write(self,dst:&mut Vec<u8>,kind:u8) {
        klv(dst,[6,14,43,52,2,83,1,1,13,1,1,1,1,1,kind,0],&self.0);
    }
}

struct Clip {
    prefix:[u8;15],
    op:Id,
    channels:u16,
    bits:u16,
    align:u16,
    samples:u64,
}

impl Clip {
    fn id(&self,n:u8) -> Id {
        let mut id = [0;16];
        id[..15].copy_from_slice(&self.prefix);
        id[15] = n;
        id
    }

    // ST 330 basic UMID, original instance with a UUID material number.
    fn umid(&self,material:bool) -> [u8;32] {
        let kind = if self.channels==1 { 8 } else { 9 };
        let mut id = [0;32];
        id[..16].copy_from_slice(&[6,10,43,52,1,1,1,5,1,1,kind,0x20,0x13,0,0,0]);
        id[16..].copy_from_slice(&self.id(if material { 31 } else { 32 }));
        id
    }

    fn header(&self) -> Vec<u8> {
        let mut out = vec![];
        let mut primer = (PROPERTIES.len() as u32).to_be_bytes().to_vec();
        primer.extend(18u32.to_be_bytes());
        for &(tag,ul) in PROPERTIES {
            primer.extend(tag.to_be_bytes());
            primer.extend(ul.to_be_bytes());
        }
        klv(&mut out,pack(5,1),&primer);

        let mut preface = Set::new(self.id(1));
        preface.add(0x3b02,[0;8]); // No UTC creation date in the input.
        preface.add(0x3b05,[1,3]);
        preface.add(0x3b08,self.id(if self.op[12]==16 { 20 } else { 10 }));
        preface.add(0x3b06,batch(&[self.id(2)]));
        preface.add(0x3b03,self.id(3));
        preface.add(0x3b09,self.op);
        preface.add(0x3b0a,batch(&[WAVE]));
        preface.add(0x3b0b,batch(&[]));
        preface.write(&mut out,0x2f);

        let mut ident = Set::new(self.id(2));
        ident.add(0x3c09,self.id(5));
        ident.add(0x3c01,string("OMVA"));
        ident.add(0x3c02,string("OMVA MXF"));
        ident.add(0x3c04,string(env!("CARGO_PKG_VERSION")));
        ident.add(0x3c05,0x2658d573_125b_4a91_9931_a59c16af945eu128.to_be_bytes());
        ident.add(0x3c06,[0;8]);
        ident.write(&mut out,0x30);

        let mut store = Set::new(self.id(3));
        store.add(0x1901,batch(&[self.id(10),self.id(20)]));
        store.add(0x1902,batch(&[self.id(4)]));
        store.write(&mut out,0x18);
        let mut data = Set::new(self.id(4));
        data.add(0x2701,self.umid(false));
        data.add(0x3f06,2u32.to_be_bytes());
        data.add(0x3f07,1u32.to_be_bytes());
        data.write(&mut out,0x23);
        self.package(&mut out,true);
        self.package(&mut out,false);

        let mut desc = Set::new(self.id(27));
        desc.add(0x3006,1u32.to_be_bytes());
        desc.add(0x3001,rate(RATE));
        desc.add(0x3002,self.samples.to_be_bytes());
        desc.add(0x3004,WAVE);
        desc.add(0x3d03,rate(RATE));
        desc.add(0x3d02,[0]);
        desc.add(0x3d07,u32::from(self.channels).to_be_bytes());
        desc.add(0x3d01,u32::from(self.bits).to_be_bytes());
        desc.add(0x3d0a,self.align.to_be_bytes());
        desc.add(0x3d09,(RATE*u32::from(self.align)).to_be_bytes());
        desc.write(&mut out,0x48);
        out
    }

    fn package(&self,out:&mut Vec<u8>,material:bool) {
        let base = if material { 10 } else { 20 };
        let mut pkg = Set::new(self.id(base));
        pkg.add(0x4401,self.umid(material));
        pkg.add(0x4405,[0;8]);
        pkg.add(0x4404,[0;8]);
        pkg.add(0x4403,batch(&[self.id(base+1),self.id(base+4)]));
        if !material { pkg.add(0x4701,self.id(27)); }
        pkg.write(out,if material { 0x36 } else { 0x37 });

        for tc in [false,true] {
            let first = base+if tc { 4 } else { 1 };
            let def = if tc { TC } else { SOUND };
            let duration = if tc { self.samples/1920 } else { self.samples };
            let mut track = Set::new(self.id(first));
            track.add(0x4801,if tc { 2u32 } else { 1 }.to_be_bytes());
            track.add(0x4804,if tc || material { &[0;4] } else { &AUDIO[12..] });
            track.add(0x4803,self.id(first+1));
            track.add(0x4b01,rate(if tc { 25 } else { RATE }));
            track.add(0x4b02,[0;8]);
            track.write(out,0x3b);
            let mut seq = Set::new(self.id(first+1));
            seq.add(0x0201,def);
            seq.add(0x0202,duration.to_be_bytes());
            seq.add(0x1001,batch(&[self.id(first+2)]));
            seq.write(out,0x0f);
            let mut component = Set::new(self.id(first+2));
            component.add(0x0201,def);
            component.add(0x0202,duration.to_be_bytes());
            if tc {
                component.add(0x1501,[0;8]);
                component.add(0x1502,25u16.to_be_bytes());
                component.add(0x1503,[0]);
                component.write(out,0x14);
            } else {
                component.add(0x1201,[0;8]);
                component.add(0x1101,if material { self.umid(false) } else { [0;32] });
                component.add(0x1102,u32::from(material).to_be_bytes());
                component.write(out,0x11);
            }
        }
    }

    fn index(&self) -> Vec<u8> {
        let mut set = Set::new(self.id(6));
        set.add(0x3f0b,rate(RATE));
        set.add(0x3f0c,[0;8]);
        set.add(0x3f0d,self.samples.to_be_bytes());
        set.add(0x3f05,u32::from(self.align).to_be_bytes());
        set.add(0x3f06,2u32.to_be_bytes());
        set.add(0x3f07,1u32.to_be_bytes());
        set.add(0x3f08,[0]);
        let mut out = vec![];
        klv(&mut out,INDEX,&set.0);
        out
    }

    fn partition(&self,out:&mut Vec<u8>,kind:u8,prev:u64,footer:u64,meta:u64,index:u64) {
        let mut fields = vec![0,1,0,3,0,0,0,1];
        for n in [out.len() as u64,prev,footer,meta,index] { fields.extend(n.to_be_bytes()); }
        fields.extend(if index==0 { 0u32 } else { 2 }.to_be_bytes());
        fields.extend([0;8]);
        fields.extend(u32::from(kind==3).to_be_bytes());
        fields.extend(self.op);
        fields.extend(batch(&[WAVE]));
        klv(out,pack(kind,4),&fields);
    }
}

/// Create a single clip from interleaved 48 kHz signed little-endian PCM.
/// Supply the first 15 bytes of a fresh UUIDv8 namespace per file. The last
/// byte identifies each object. No clock or random state affects the output.
/// The 25 fps timecode tracks require a multiple of 1920 sample frames.
pub fn write_pcm(pattern:Pattern,prefix:[u8;15],channels:u16,bits:u16,pcm:&[u8]) -> R<Vec<u8>> {
    if prefix[6]>>4!=8 || prefix[8]>>6!=2 { return Err(bad("expected an RFC 9562 version 8 UUID prefix")); }
    if !(1..=8).contains(&channels) || !matches!(bits,16|24) {
        return Err(limit("MXF Wave writer requires 1-8 channels of 16- or 24-bit PCM"));
    }
    let align = channels*(bits/8);
    if pcm.is_empty() || !pcm.len().is_multiple_of(usize::from(align)) {
        return Err(bad("MXF requires nonempty complete PCM sample frames"));
    }
    let samples = pcm.len() as u64/u64::from(align);
    if !samples.is_multiple_of(1920) { return Err(limit("partial 25 fps MXF timecode frame")); }
    if pcm.len() as u64>=1<<56 { return Err(limit("Wave clip exceeds ST 382 length field")); }
    let op = match pattern {
        Pattern::Op1a=>[6,14,43,52,4,1,1,1,13,1,2,1,1,1,1,0],
        Pattern::OpAtom=>[6,14,43,52,4,1,1,2,13,1,2,1,16,0,0,0],
    };
    let clip = Clip {prefix,op,channels,bits,align,samples};
    let meta = clip.header();
    let index = clip.index();
    let body = PACK_LEN+meta.len() as u64;
    let footer = body+PACK_LEN+24+pcm.len() as u64;
    let total = usize::try_from(footer+PACK_LEN+index.len() as u64+60)
        .map_err(|_| limit("MXF output exceeds address space"))?;
    let mut out = vec![];
    out.try_reserve_exact(total).map_err(|_| limit("MXF output allocation failed"))?;
    clip.partition(&mut out,2,0,footer,meta.len() as u64,0);
    out.extend(meta);
    clip.partition(&mut out,3,0,footer,0,0);
    out.extend(AUDIO);
    out.extend(((0x87u64<<56)|pcm.len() as u64).to_be_bytes());
    out.extend(pcm);
    clip.partition(&mut out,4,body,footer,0,index.len() as u64);
    out.extend(index);
    let mut rip = vec![];
    for (sid,offset) in [(0u32,0),(1,body),(0,footer)] {
        rip.extend(sid.to_be_bytes());
        rip.extend(offset.to_be_bytes());
    }
    rip.extend(60u32.to_be_bytes());
    klv(&mut out,pack(0x11,1),&rip);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mxf::{read,Essence};

    const PREFIX:[u8;15] = [0,1,2,3,4,5,128,7,128,9,10,11,12,13,14];

    #[test]
    fn clip_layout() {
        let pcm = [0x5a;11520];
        for op in [Pattern::OpAtom,Pattern::Op1a] {
            let bytes = write_pcm(op,PREFIX,2,24,&pcm).unwrap();
            let file = read(&bytes).unwrap();
            let items = file.items();
            let audio = items.iter().find(|p| p.essence()==Some(Essence::Sound)).unwrap();
            assert_eq!(audio.value,pcm);
            assert_eq!(audio.width,7);
            assert_eq!(audio.key[12..],[22,1,2,1]);
            let index = &items[items.len()-2];
            assert_eq!(&index.value[56..64],&[0x3f,5,0,4,0,0,0,6]);
            assert_eq!(&index.value[48..56],&1920u64.to_be_bytes());
            assert_eq!(&bytes[80..84],&[0;4]);
            assert_eq!(bytes[98],u8::from(op==Pattern::Op1a));
            assert_eq!(file.write().unwrap(),bytes);
            let primer = items[1].value;
            for item in &items[2..] {
                if item.partition() { break; }
                let mut fields = item.value;
                while !fields.is_empty() {
                    assert!(primer[8..].chunks_exact(18).any(|e| e[..2]==fields[..2]));
                    let n = u16::from_be_bytes([fields[2],fields[3]]);
                    fields = &fields[4+usize::from(n)..];
                }
            }
        }
    }

    #[test]
    fn invalid_clip() {
        let pcm = [0;3840];
        for (channels,bits,n) in [(1,16,0),(1,16,1),(1,16,3838),(0,24,3840),(9,16,3840),(1,32,3840)] {
            assert!(write_pcm(Pattern::Op1a,PREFIX,channels,bits,&pcm[..n]).is_err());
        }
        assert!(write_pcm(Pattern::Op1a,[0;15],1,16,&pcm).is_err());
        let original = write_pcm(Pattern::OpAtom,PREFIX,1,16,&pcm).unwrap();
        let end = original.len();
        for pos in [52,60,end-29,end-17,end-5,end-1] {
            let mut bytes = original.clone();
            bytes[pos] ^= 1;
            assert!(read(&bytes).is_err(),"offset {pos}");
        }
    }

    #[test]
    fn partition_keys_and_essence_placement() {
        let original = write_pcm(Pattern::Op1a,PREFIX,1,16,&[0;3840]).unwrap();
        let f = read(&original).unwrap();
        let footer = f.items().iter().find(|p| p.partition() && p.key[13]==4).unwrap();
        let start = footer.offset;
        let value = start+17+usize::from(footer.width);
        let mut closed = original.clone();
        closed[start+14] = 2;
        assert!(read(&closed).is_ok());
        for (pos,v) in [(14,0),(14,5),(15,1),(start+14,1),(start+14,3),(start+15,1)] {
            let mut data = original.clone();
            data[pos] = v;
            assert!(read(&data).is_err(),"partition key byte {pos} = {v}");
        }
        let mut data = original.clone();
        data[value+24..value+32].fill(0);
        assert!(read(&data).is_err());
        let rip = f.items().last().unwrap().offset;
        let mut data = original[..rip].to_vec();
        assert!(read(&data).is_ok());
        data[value+59] = 1;
        assert!(read(&data).is_err());
        data[value+59] = 0;
        data[value+63] = 1;
        assert!(read(&data).is_err());
        let audio = f.items().iter().find(|p| p.essence().is_some()).unwrap();
        let mut data = original.clone();
        data.splice(rip..rip,original[audio.offset..start].iter().copied());
        assert!(read(&data).is_err());
    }
}
