#![allow(dead_code,unused_imports)]
#[path="before/src/mpeg2/mod.rs"] mod before;
#[path="after/src/mpeg2/mod.rs"] mod after;
#[path="before/src/math.rs"] mod math;
mod h264;
use std::io::Read;
#[derive(PartialEq,Debug)]
struct PErr { category:String, code:String, message:String }
type R<T> = Result<T,PErr>;
fn corrupt(code:&str,s:&str)->PErr { PErr { category:"corrupt_file".into(),code:code.into(),message:s.into() } }
fn unsupported(code:&str,s:&str)->PErr { PErr { category:"unsupported".into(),code:code.into(),message:s.into() } }

fn compare(data:&[u8]) {
    std::thread::scope(|scope| {
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        let a=scope.spawn(move || before::decode(data,|frame| { tx.send(frame).unwrap(); Ok(()) }));
        let (mut frames,mut bytes)=(0usize,0usize);
        let b=after::decode(data,|y| {
            let x=rx.recv().unwrap();
            macro_rules! check { ($($field:ident),*) => { $(assert!(x.$field==y.$field,"{} frame {frames}",stringify!($field));)* }; }
            check!(source_index,random_access,width,height,chroma,top_field_first,repeat_first_field,
                   progressive,color,sample_aspect,planes);
            frames+=1;
            bytes+=y.planes.iter().map(Vec::len).sum::<usize>();
            Ok(())
        });
        assert!(rx.recv().is_err(),"more frames from main");
        assert_eq!(a.join().unwrap(),b);
        match b {
            Ok(())=>println!("end {frames} {bytes}"),
            Err(e)=>println!("reject {frames} {bytes} {}",e.message),
        }
    })
}
fn main() {
    let mut data=Vec::new();
    std::io::stdin().lock().take(64<<20).read_to_end(&mut data).unwrap();
    assert!(data.len()<64<<20);
    if std::env::args().nth(1).as_deref()==Some("damage") {
        for i in 0u16..2048 {
            // A sequence header with horizontal_size_value zero and no extension.
            let mut bad=vec![0,0,1,179,0,0];
            bad.extend(i.to_be_bytes());
            compare(&bad);
        }
    } else { compare(&data); }
}
