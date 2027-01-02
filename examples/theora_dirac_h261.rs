use omva::theora_dirac_h261::{Theora,Vc2,h261_encode,h261_decode};
fn main() {
    let h = Theora{width:321,height:200,fps:(25,1),pixel_format:2};
    let b = h.write().unwrap();
    assert_eq!(&b[10..14],&[0,21,0,13]);
    assert_eq!(Theora::read(&b).unwrap(),h);
    let unit = Vc2{code:32,previous:13,data:&[1,2]};
    let mut v = unit.write().unwrap();
    assert_eq!(v[8],15);
    assert_eq!(Vc2::read(&v).unwrap(),unit);
    v[8]+=1;
    assert!(Vc2::read(&v).is_err());
    for cif in [false,true] {
        let w = if cif {352} else {176};
        let n = w*w/11*9;
        let mut p = vec![128;n*3/2];
        for (i,x) in p[..n].iter_mut().enumerate() { *x = (16+i%w/8+3*(i/w/8)) as u8; }
        p[n..n+n/4].fill(96);
        let b = h261_encode(cif,0,&p).unwrap();
        assert_eq!(b[..4],[0,1,0,if cif {14} else {6}]);
        assert!(h261_decode(&b[1..]).is_err());
        assert_eq!(h261_decode(&b).unwrap(),(cif,0,p.clone()));
        if let Some(path) = std::env::args().nth(1) {
            std::fs::write(format!("{path}{w}.h261"),b).unwrap();
            std::fs::write(format!("{path}{w}.raw"),p).unwrap();
        }
    }
}
