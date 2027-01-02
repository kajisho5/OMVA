use omva::avi::{read,write,Stream,Packet,Version};
use std::fs::File;
use std::io::{Read,Write,Seek,SeekFrom};

// Leave holes for the zero frames in the large-file example.
struct Sparse(File);
impl Write for Sparse {
    fn write(&mut self,p:&[u8]) -> std::io::Result<usize> {
        if p.len()>=1<<20 && p.iter().all(|&x| x==0) {
            self.0.seek(SeekFrom::Current(p.len() as i64))?;
            Ok(p.len())
        } else { self.0.write(p) }
    }
    fn flush(&mut self) -> std::io::Result<()> { self.0.flush() }
}
impl Seek for Sparse {
    fn seek(&mut self,p:SeekFrom) -> std::io::Result<u64> { self.0.seek(p) }
}

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<3 { return Err("usage: avi read|avi1|dml|large PATH".into()); }
    if a[1]=="read" {
        let mut file = File::open(&a[2]).map_err(|e| e.to_string())?;
        let m = read(&mut file).map_err(|e| e.message)?;
        println!("{} {} {} {}",m.width,m.height,m.packets.len(),m.segments);
        for p in &m.packets {
            file.seek(SeekFrom::Start(p.offset)).map_err(|e| e.to_string())?;
            let mut head = [0;3];
            if p.length>=3 {
                file.read_exact(&mut head).map_err(|e| e.to_string())?;
                println!("{} {} {} {}",p.length,head[0],head[1],head[2]);
            }
        }
        return Ok(());
    }
    let version = match a[1].as_str() {
        "avi1"=>Version::Avi1,"dml"|"large"=>Version::OpenDml,
        _=>return Err("unknown operation".into()),
    };
    let large = a[1]=="large";
    let n:u32 = if large { 1024 } else { 4 };
    let size = n*n*3;
    let mut fmt = Vec::new();
    for v in [40,n,n,0x180001,0,size,0,0,0,0] { fmt.extend(v.to_le_bytes()); }
    let video = Stream {kind:*b"vids",handler:*b"DIB ",scale:1,rate:25,sample_size:0,format:fmt};
    let audio = Stream {kind:*b"auds",handler:[0;4],scale:2,rate:16000,sample_size:2,
        format:vec![1,0,1,0,64,31,0,0,128,62,0,0,2,0,16,0]};
    let zero = vec![0;size as usize];
    let mut packets = vec![];
    for i in 0..if large { 685 } else { 2 } {
        let data:&[u8] = if large || i==0 { &zero } else { &[64;48] };
        packets.push(Packet {stream:0,key:true,data});
        packets.push(Packet {stream:1,key:true,data:&[1;640]});
    }
    let mut out = Sparse(File::create(&a[2]).map_err(|e| e.to_string())?);
    write(&mut out,version,n as u16,n as u16,&[video,audio],&packets).map_err(|e| e.message)
}
