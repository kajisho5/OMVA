//! YUV4MPEG2, whose text in front says everything about the pictures, and H.261, which
//! counts its pictures itself (Rec. ITU-T H.261 §4.2.1.2).
use super::{boxed,invalid,missing_rate,unsupported,Stream};
use crate::images::HEADER;
use crate::input::{Input,Source};
use crate::movie::{Sample,Samples};
use crate::mux::foreign::{self,Played};
use crate::mux::new_entries::{pictures,PictureFacts};
use crate::plain_pictures::Coding;
use crate::raw_video::{Interlace,Y4mReader};
use crate::R;

/// A line of text may have so many bytes.
const LINE:usize=1<<16;

/// The line that begins at `at`, without its end.
fn line(data:&Input,at:u64) -> R<Vec<u8>> {
    // Those of pictures have a few bytes, and only the first one is usually longer.
    for size in [64,LINE] {
        let mut text=data.bytes(at,size)?;
        if let Some(end)=text.iter().position(|&byte| byte==b'\n') {
            text.truncate(end);
            return Ok(text);
        }
    }
    Err(invalid(&format!("a line of YUV4MPEG2 at byte {at} does not end")))
}

fn stream(data:Input,codec:&[u8],header:&[u8],facts:&PictureFacts,scale:u32,samples:Samples) -> R<Stream> {
    let config=[boxed(b"mkvc",codec)?,boxed(HEADER,header)?].concat();
    let length=samples.length();
    Ok(Stream {
        data,entry:pictures(b"mkv ",&config,facts)?,size:Some((facts.width.into(),facts.height.into())),
        scale,samples,played:vec![Played {start:0,media:0,length}],left_out:Vec::new(),
    })
}

fn picture(offset:u64,size:u32,duration:u32,sync:bool) -> Sample {
    Sample {offset,size,time:0,duration,shift:0,sync,depends:0,entry:0}
}

pub(super) fn y4m(data:Input,rate:Option<(u32,u32)>) -> R<Stream> {
    let first=line(&data,0)?;
    let text=[&first[..],b"\n"].concat();
    let coding=Coding::of_y4m(&text)?;
    let front=[&text[..],b"F"].concat();
    let header=Y4mReader::read(&front)?.header().clone();
    let size=header.frame_bytes()?;
    let (num,den)=match (header.fps,rate) {
        ((0,0),None) => return Err(missing_rate(None)),
        ((0,0),Some(rate)) => rate,
        (stated,Some(rate)) if u64::from(stated.0)*u64::from(rate.1)!=u64::from(rate.0)*u64::from(stated.1) => {
            return Err(invalid("requested rate conflicts with stream timing"));
        }
        (stated,_) => stated,
    };
    // Half a picture is the time of a field.
    let scale=num.checked_mul(2).ok_or_else(||unsupported("YUV4MPEG2 with too many pictures per second"))?;
    let mut samples=Samples::default();
    let (mut at,mut noted)=(text.len() as u64,0u64);
    while at<data.length() {
        let tag=line(&data,at)?;
        let wrong=||invalid(&format!("at byte {at} of the YUV4MPEG2 file a picture should begin"));
        let fields=tag.strip_prefix(b"FRAME").ok_or_else(wrong)?;
        if !fields.is_empty() && fields[0]!=b' ' { return Err(wrong()); }
        let mut halves=2;
        let mut is_said=false;
        for field in fields.split(|&byte| byte==b' ').filter(|field| !field.is_empty()) {
            match field {
                [b'X',..] => noted+=1,
                // How often the picture is shown: in fields if they were taken one after the
                // other, and as a whole otherwise.
                [b'I',shown,scan @ (b'i'|b'p'),b'i'|b'p'|b'?'] if header.interlace==Interlace::Mixed && !is_said => {
                    is_said=true;
                    halves=match (shown,scan) {
                        (b't'|b'b',_) => 2,
                        (b'T'|b'B',_) => 3,
                        (b'1'..=b'3',b'p') => 2*u32::from(shown-b'0'),
                        _ => return Err(wrong()),
                    };
                }
                _ => return Err(wrong()),
            }
        }
        if header.interlace==Interlace::Mixed && !is_said { return Err(wrong()); }
        at+=tag.len() as u64+1;
        if data.length()-at<size as u64 {
            return Err(invalid(&format!("the last picture of the YUV4MPEG2 file has {} of its {size} bytes",data.length()-at)));
        }
        let duration=halves.checked_mul(den).ok_or_else(foreign::too_long)?;
        samples.push(1,&Sample {time:samples.length(),..picture(at,size as u32,duration,true)});
        at+=size as u64;
    }
    if samples.count()==0 { return Err(invalid("a YUV4MPEG2 file without pictures")); }
    let facts=PictureFacts {
        width:coding.width as u16,height:coding.height as u16,
        pixel:Some((header.aspect.0,header.aspect.1)).filter(|shape| shape.0!=shape.1),..Default::default()
    };
    let mut left_out:Vec<String>=header.extensions.iter().filter(|text| !text.starts_with("XCOLORRANGE=") && !text.starts_with("XYSCSS=")).map(|text| format!("the remark {text}")).collect();
    if noted>0 { left_out.push(format!("{noted} remarks about single pictures")); }
    Ok(Stream {left_out,..stream(data.clone(),b"Y4M",&text,&facts,scale,samples)?})
}

/// The bits of a stream that is not aligned to bytes.
fn bits(d:&[u8],at:usize,count:usize) -> Option<u32> {
    (at..at+count).try_fold(0,|value,at| Some(value<<1|u32::from(d.get(at/8)?>>(7-at%8)&1)))
}

/// Whether a picture of H.261 begins with the bit `at`: its start code, and behind its header
/// and the spare information the first group of blocks.
fn begins(d:&[u8],at:usize) -> bool {
    if bits(d,at,20)!=Some(16) { return false; }
    let mut at=at+31;
    // The spare bytes have a bit in front of each.
    for _ in 0..64 {
        match bits(d,at,1) {
            Some(1) => at+=9,
            Some(_) => return bits(d,at+1,20)==Some(1<<4|1),
            None => return false,
        }
    }
    false
}

pub(super) fn is_h261(d:&[u8]) -> bool {
    d.starts_with(&[0,1]) && begins(d,0)
}

/// Pictures follow each other every 1001/30000 s, and the stream says how many of them were
/// left out.
pub(super) fn h261(data:Input,rate:Option<(u32,u32)>) -> R<Stream> {
    if rate.is_some() { return Err(unsupported("H.261 states the times of its pictures, omit the frame rate")); }
    if data.length()>1<<29 { return Err(unsupported("a stream of H.261 with more than 512 MiB")); }
    let bytes=data.bytes(0,data.length() as usize)?;
    let mut starts=Vec::new();
    let mut at=0;
    while at<bytes.len() {
        // The fifteen zeros of the start code have a byte of zero among them, and behind the
        // ones in front of a picture stands its 1.
        if bytes[at]!=0 { at+=1; continue; }
        let Some(behind)=bytes[at..].iter().position(|&byte| byte!=0) else { break };
        let one=(at+behind)*8+bytes[at+behind].leading_zeros() as usize;
        if one>=15 && begins(&bytes,one-15) { starts.push(one-15); }
        at+=behind;
    }
    let (Some(0),Some(is_cif))=(starts.first(),bits(&bytes,28,1)) else { return Err(invalid("no start of an H.261 picture at byte 0")) };
    // Annex D: four pictures that are the parts of one of twice the size, whose number is no time.
    if starts.iter().any(|&start| bits(&bytes,start+29,1)==Some(0)) { return Err(unsupported("still images of H.261 (Annex D)")); }
    let (width,height)=if is_cif==1 {(352,288)} else {(176,144)};
    let number=|at:usize| bits(&bytes,at+20,5).unwrap_or(0);
    let ends:Vec<usize>=starts[1..].iter().copied().chain([bytes.len()*8]).collect();
    let is_aligned=starts.iter().all(|at| at%8==0);
    let mut moved=Vec::new();
    let mut samples=Samples::default();
    let mut duration=1;
    for (index,(&start,&end)) in starts.iter().zip(&ends).enumerate() {
        if let Some(&next)=starts.get(index+1) { duration=(number(next)+31-number(start))%32+1; }
        let (offset,size)=if is_aligned { (start/8,(end-start)/8) } else {
            let from=moved.len();
            let shift=start%8;
            for at in start/8..end.div_ceil(8) {
                let next=bytes.get(at+1).copied().unwrap_or(0);
                moved.push(((u16::from(bytes[at])<<8|u16::from(next))>>(8-shift)) as u8);
            }
            moved.truncate(from+(end-start).div_ceil(8));
            // The rest of the last byte is the beginning of the next picture, which has zeros there.
            // The bits that fill up the file and those that fill up the picture can be a whole
            // byte together. No picture ends with so many zeros.
            if index+1==starts.len() && moved.last()==Some(&0) { moved.pop(); }
            (from,moved.len()-from)
        };
        let size=u32::try_from(size).map_err(|_|foreign::too_long())?;
        samples.push(1,&Sample {time:samples.length(),..picture(offset as u64,size,duration*1001,index==0)});
    }
    // 12:11 is the shape of the pixels (§3.1: the picture is 4:3).
    let facts=PictureFacts {width,height,pixel:Some((12,11)),..Default::default()};
    stream(if is_aligned {data} else {moved.into()},b"H261",&[],&facts,30000,samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theora_dirac_h261::h261::{Decoder,Encoder,Rate};

    fn times(stream:&Stream) -> Vec<(i64,u32,u32)> {
        stream.samples.iter().map(|s| (s.time,s.duration,s.size)).collect()
    }

    #[test]
    fn fields_of_mixed_pictures_count() {
        let file=b"YUV4MPEG2 W2 H2 F30000:1001 Im A10:11 C420mpeg2 XNOTE\nFRAME Itii\n123456FRAME ITii XA\n123456FRAME I3pp\n123456".to_vec();
        let read=y4m(file.clone().into(),None).unwrap();
        assert_eq!((read.scale,times(&read)),(60000,vec![(0,2002,6),(2002,3003,6),(5005,6006,6)]));
        assert_eq!(read.left_out,["the remark XNOTE","1 remarks about single pictures"]);
        for end in 0..file.len() {
            let whole=matches!(end,0..=54)||end==54+11+6||end==54+11+6+14+6;
            assert_eq!(y4m(file[..end].to_vec().into(),None).is_ok(),whole && end>54,"{end}");
        }
    }

    #[test]
    fn a_rate_comes_from_the_file_or_the_caller() {
        let file=|rate:&str| Input::from(format!("YUV4MPEG2 W1 H1 F{rate} Ip C444\nFRAME\n123").into_bytes());
        assert_eq!(y4m(file("0:0"),None).err().map(|e| e.code),Some("missing_frame_rate".into()));
        assert_eq!(times(&y4m(file("0:0"),Some((25,1))).unwrap()),[(0,2,3)]);
        assert!(y4m(file("25:1"),Some((50,2))).is_ok());
        assert!(y4m(file("25:1"),Some((30,1))).is_err());
    }

    #[test]
    fn pictures_of_h261_that_begin_within_a_byte() {
        let frames:Vec<Vec<u8>>=(0..3).map(|n| (0..38016).map(|i| (i/97*(n+3)%200+20) as u8).collect()).collect();
        let mut shifts=0;
        for quantizer in 4..12 {
            let mut encoder=Encoder::new(false,Rate::Quantizer(quantizer)).unwrap();
            // The numbers of the pictures: 30, 1 and 2, which is 3 and 1 later.
            let packets:Vec<Vec<u8>>=frames.iter().zip([30,1,2]).map(|(frame,number)| encoder.encode(number,frame).unwrap()).collect();
            let direct:Vec<Vec<u8>>={ let mut d=Decoder::default(); packets.iter().map(|p| d.decode(p).unwrap().pixels).collect() };
            // The encoder fills up each picture to whole bytes with the code of 11 bits that means
            // nothing (H.261, table 1). One more of them moves the next one away from a byte.
            let mut all=Vec::new();
            for packet in &packets {
                shifts+=usize::from(all.len()%8!=0);
                all.extend(packet.iter().flat_map(|byte| (0..8).map(move |k| byte>>(7-k)&1)));
                all.extend([0,0,0,0,0,0,0,1,1,1,1]);
            }
            all.resize(all.len().next_multiple_of(8),0);
            let file:Vec<u8>=all.chunks(8).map(|d| d.iter().fold(0,|v,bit| v<<1|bit)).collect();
            assert!(is_h261(&file));
            let read=h261(file.into(),None).unwrap();
            assert_eq!(read.samples.iter().map(|s| s.duration).collect::<Vec<_>>(),[3003,1001,1001],"{quantizer}");
            let mut decoder=Decoder::default();
            for (sample,wanted) in read.samples.iter().zip(&direct) {
                let data=read.data.bytes(sample.offset,sample.size as usize).unwrap();
                assert!(&decoder.decode(&data).unwrap().pixels==wanted,"{quantizer}");
            }
        }
        assert!(shifts>0);
        // A still image of 352x288 in four parts.
        let still=crate::theora_dirac_h261::h261::encode_still(false,Rate::Quantizer(8),&vec![90;352*288*3/2]).unwrap();
        assert!(is_h261(&still));
        assert_eq!(h261(still.clone().into(),None).err().unwrap().category,"unsupported_format");
    }
}
