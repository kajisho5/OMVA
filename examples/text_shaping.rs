use omva::text_shaping::*;

fn words(v:&[u16]) -> Vec<u8> { v.iter().flat_map(|x| x.to_be_bytes()).collect() }

fn main() -> omva::R<()> {
    assert_eq!(graphemes("a\u{301}🇯🇵👩‍🔬")?,[0,3,11,22]);
    assert_eq!(japanese_breaks("あ「い」う。")?,[3,12,18]);
    assert_eq!(visual_order("a אב 12",false)?,[0,1,7,8,6,4,2]);
    assert!(visual_order("a\u{202e}",false).is_err());
    let vert = words(&[2,8,1,42,1,1,5]);
    assert_eq!(single(&vert,5)?,42);
    let lig = words(&[1,8,1,14,1,1,5,1,4,17,2,6]);
    assert_eq!(ligature(&lig,&[5,6])?,Some((17,2)));
    assert_eq!(ligature(&lig,&[5,7])?,None);
    let pair = words(&[1,12,4,0,1,18,1,1,5,1,6,65526]);
    assert_eq!(kern(&pair,5,6,false)?,-10);
    let colr = words(&[0,1,0,14,0,20,2,5,0,2,6,9,7,65535]);
    assert_eq!(layers(&colr,5)?,[(6,9),(7,65535)]);
    let axes = words(&[1,0,16,2,1,20,0,8,0x7767,0x6874,100,0,400,0,900,0,0,256]);
    assert_eq!(axis(&axes,*b"wght",250.)?,-0.5);
    for i in 0..lig.len() { assert!(ligature(&lig[..i],&[5,6]).is_err()); }
    for i in 0..pair.len() { assert!(kern(&pair[..i],5,6,false).is_err()); }
    for i in 0..colr.len() { assert!(layers(&colr[..i],5).is_err()); }
    println!("PASS: Unicode, kinsoku and OpenType subtable fixtures");
    Ok(())
}
