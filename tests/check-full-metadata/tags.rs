// Compile with #255. Explicit ID3v2.4 sizes, flags, UTF-8 and opaque data.
use omva::metadata::{Encoding,Id3Tag,Id3Value};

fn length(n:usize) -> [u8;4] {
    [0,0,(n/128) as u8,(n%128) as u8]
}

fn file(title:&str, i:u16) -> Vec<u8> {
    let mut frame = b"TIT2".to_vec();
    frame.extend(length(1+title.len()));
    frame.extend([0,0,3]);
    frame.extend(title.as_bytes());
    frame.extend(b"PRIV\0\0\0\x06\0\0x\0");
    frame.extend(i.to_be_bytes());
    frame.extend([0,127]);
    let mut data = b"ID3\x04\0\0".to_vec();
    data.extend(length(frame.len()));
    data.extend(frame);
    data.extend([255,251,128,0,42]);
    data
}

#[test]
fn exact_text_replacement_and_opaque_tail() {
    for i in 0..512u16 {
        let a = format!("{}-{i}","音".repeat(i as usize%90));
        let b = format!("{i}.{}","π".repeat(100-i as usize%93));
        let data = file(&a,i);
        let text = |v:&str| Id3Value::text(Encoding::Utf8,v);
        let tag = Id3Tag::read(&data).unwrap();
        assert_eq!(tag.value(0).unwrap(),text(&a));
        assert_eq!(tag.find("PRIV"),Some(1));
        let result = tag.edit(0,Some(&text(&b))).unwrap();
        assert_eq!(result,file(&b,i));
        assert_eq!(Id3Tag::read(&result).unwrap().edit(0,Some(&text(&a))).unwrap(),data);
        for at in [6,9,14,17] {
            let mut bad = data.clone();
            bad[at] |= 128;
            assert!(Id3Tag::read(&bad).is_err());
        }
    }
}
