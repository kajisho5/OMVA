#![allow(dead_code,unused_imports)]
mod math;
mod theora_dirac_h261;
use theora_dirac_h261::h261::*;
#[derive(Debug)]
pub struct PErr { message:String,code:String }
type R<T> = Result<T,PErr>;
fn corrupt(code:&str,s:&str)->PErr { PErr {message:s.to_owned(),code:code.to_owned()} }
fn unsupported(code:&str,s:&str)->PErr { corrupt(code,s) }

fn main() {
    for cif in [false,true] {
        let (w,h)=if cif {(352,288)} else {(176,144)};
        let mut still=Vec::new();
        for (cw,ch,base) in [(w*2,h*2,32),(w,h,88),(w,h,152)] {
            for y in 0..ch {
                for x in 0..cw {
                    let tr=[[0,3],[1,2]][y%2][x%2];
                    still.push(base+tr*8);
                }
            }
        }
        let bytes=encode_still(cif,Rate::Quantizer(1),&still).unwrap();
        let p=Pictures::new(&bytes).collect::<R<Vec<_>>>().unwrap();
        assert_eq!(p.len(),4);
        for (t,f) in p.iter().enumerate() {
            assert_eq!((f.cif,f.still,f.tr),(cif,true,t as u8));
            for (j,&v) in f.pixels.iter().enumerate() {
                let base=if j<w*h {32} else if j<w*h*5/4 {88} else {152};
                assert!(v.abs_diff(base+8*t as u8)<=1);
            }
        }
        let out=assemble_still([&p[0],&p[1],&p[2],&p[3]]).unwrap();
        assert_eq!(out.len(),still.len());
        assert!(out.iter().zip(still).all(|(x,y)| x.abs_diff(y)<=1));
        let mut e=Encoder::new(cif,Rate::Quantizer(2)).unwrap();
        let mut d=Decoder::default();
        let mut frame=vec![96;w*h*3/2];
        frame[w*h..w*h*5/4].fill(64);
        frame[w*h*5/4..].fill(192);
        for tr in [30,31,0,1,1,3] {
            let packet=e.encode(tr,&frame).unwrap();
            let f=d.decode(&packet).unwrap();
            assert_eq!(f.tr,tr);
            assert_eq!(f.pixels,frame);
        }
        if cif {continue;}
        let packet=h261_encode(false,0,&frame).unwrap();
        for i in 0u16..2048 {
            let mut broken=packet.clone();
            broken[..2].copy_from_slice(&(0x8000+i).to_be_bytes());
            assert!(Decoder::default().decode(&broken).is_err());
        }
        let mut bad=packet;
        bad[3]&=!4; // HI_RES=0
        bad[2]|=2;  // TR=4
        let result=Decoder::default().decode(&bad);
        println!("TR=4 accepted as still: {:?}",result.as_ref().map(|f|(f.tr,f.still)));
        if std::env::args().any(|s|s=="strict") {
            assert!(result.is_err(),"D.3 requires the top three TR bits to be zero");
        }
    }
}
