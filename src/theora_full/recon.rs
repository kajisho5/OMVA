//! Theora 2017-06-03 §§7.9–7.10. https://www.theora.org/doc/Theora.pdf
use super::{invalid,Block,Frame,Info,Planes,R,Setup};

// Figure 2.8. For each frequency in row-major order, its token index.
const ZIGZAG:[usize;64]=[
     0, 1, 5, 6,14,15,27,28,
     2, 4, 7,13,16,26,29,42,
     3, 8,12,17,25,30,41,43,
     9,11,18,24,31,40,44,53,
    10,19,23,32,39,45,52,54,
    20,22,33,38,46,51,55,60,
    21,34,37,47,50,56,59,61,
    35,36,48,49,57,58,62,63,
];

type Residual=[[i16;8];8];

// Figure 7.1 and Table 7.65. All products take a signed 16-bit
// argument, including the sums and differences before scaling by C4.
// The largest product is 64277 * 32768 in magnitude and fits in i32.
fn inverse(y:[i16;8]) -> [i16;8] {
    let y=y.map(i32::from);
    let c4=|v:i32| (46341*i32::from(v as i16))>>16;
    let t0=c4(y[0]+y[4]);
    let t1=c4(y[0]-y[4]);
    let t2=((25080*y[2])>>16)-((60547*y[6])>>16);
    let t3=((60547*y[2])>>16)+((25080*y[6])>>16);
    let t4=((12785*y[1])>>16)-((64277*y[7])>>16);
    let t5=((54491*y[5])>>16)-((36410*y[3])>>16);
    let t6=((36410*y[5])>>16)+((54491*y[3])>>16);
    let t7=((64277*y[1])>>16)+((12785*y[7])>>16);

    let a=t0+t3;
    let b=t1+t2;
    let c=t1-t2;
    let d=t0-t3;
    let e=t4+t5;
    let f=c4(t4-t5);
    let g=c4(t7-t6);
    let h=t7+t6;
    let (i,j)=(g+f,g-f);
    [a+h,b+i,c+j,d+e,d-e,c-j,b-i,a-h].map(|v|v as i16)
}

fn residual(block:&Block,dc:u16,ac:&[u16;64]) -> Residual {
    let base=i32::from(block.coeffs[0])*i32::from(dc);
    // §7.9.4 step 2(d)vii. DC prediction can produce a nonzero DC
    // even for a zero coefficient count. Round before truncating.
    if block.ncoeffs<2 { return [[((base+15)>>5) as i16;8];8]; }

    let mut rows=[[0;8];8];
    rows[0][0]=base as i16;
    for i in 1..64 {
        let c=block.coeffs[ZIGZAG[i]];
        rows[i/8][i%8]=(i32::from(c)*i32::from(ac[i])) as i16;
    }
    for row in &mut rows {
        if *row!=[0;8] { *row=inverse(*row); }
    }
    // The column transform goes from bottom to top. Its final division
    // rounds half-way values toward positive infinity.
    for x in 0..8 {
        let col=inverse(std::array::from_fn(|y|rows[y][x]));
        for y in 0..8 { rows[y][x]=((i32::from(col[y])+8)>>4) as i16; }
    }
    rows
}

fn line(src:&[u8],w:usize,x:i32,y:i32) -> [u8;8] {
    let start=y.clamp(0,(src.len()/w-1) as i32) as usize*w;
    let row=&src[start..start+w];
    let mut pixels=[0;8];
    if (0..=w as i32-8).contains(&x) {
        pixels.copy_from_slice(&row[x as usize..x as usize+8]);
    } else {
        for (i,p) in pixels.iter_mut().enumerate() {
            *p=row[(x+i as i32).clamp(0,w as i32-1) as usize];
        }
    }
    pixels
}

// §§7.5, 7.9.1.3. Truncate both components toward zero for one
// predictor, away from zero for the other. Even a diagonal fractional
// displacement uses only these two samples.
fn predict(src:&[u8],w:usize,x:usize,y:usize,mv:[i32;2],units:[i32;2]) -> [[u8;8];8] {
    let x1=x as i32+mv[0]/units[0];
    let y1=y as i32+mv[1]/units[1];
    let x2=x1+(mv[0]%units[0]).signum();
    let y2=y1+(mv[1]%units[1]).signum();
    let mut pred=[[0;8];8];
    for (j,row) in pred.iter_mut().enumerate() {
        *row=line(src,w,x1,y1+j as i32);
        if x1!=x2 || y1!=y2 {
            let second=line(src,w,x2,y2+j as i32);
            for (p,q) in row.iter_mut().zip(second) {
                *p=((u16::from(*p)+u16::from(q))>>1) as u8;
            }
        }
    }
    pred
}

// For each of eight positions along an edge, sample four pixels
// across it. The tapered response is zero beyond twice the limit.
fn edge(dst:&mut [u8],start:usize,along:usize,across:usize,limit:i32) {
    for i in 0..8 {
        let k=start+i*along;
        let a=i32::from(dst[k]);
        let b=i32::from(dst[k+across]);
        let c=i32::from(dst[k+2*across]);
        let d=i32::from(dst[k+3*across]);
        let r=(a+3*(c-b)-d+4)>>3;
        let delta=r.signum()*r.abs().min((2*limit-r.abs()).max(0));
        dst[k+across]=(b+delta).clamp(0,255) as u8;
        dst[k+2*across]=(c-delta).clamp(0,255) as u8;
    }
}

fn filter(dst:&mut [u8],w:usize,blocks:&[Block],limit:i32) {
    if limit==0 { return; }
    let cols=w/8;
    for (i,b) in blocks.iter().enumerate() {
        if !b.coded { continue; }
        let x=i%cols*8;
        let pos=(i/cols)*8*w+x;
        // §7.10.3. The order matters at corners. Right and top are
        // handled here only when the next block will skip them.
        if x>0 { edge(dst,pos-2,w,1,limit); }
        if i>=cols { edge(dst,pos-2*w,1,w,limit); }
        if x+8<w && !blocks[i+1].coded { edge(dst,pos+6,w,1,limit); }
        if i+cols<blocks.len() && !blocks[i+cols].coded { edge(dst,pos+6*w,1,w,limit); }
    }
}

fn source(reference:Option<&Planes>,p:usize,size:usize) -> R<&[u8]> {
    reference.map(|r|r[p].as_slice()).filter(|d|d.len()==size)
        .ok_or_else(||invalid(&format!("missing or malformed Theora reference plane {p}")))
}

pub(super) fn reconstruct(info:&Info,setup:&Setup,frame:&Frame,prev:Option<&Planes>,gold:Option<&Planes>) -> R<Planes> {
    if frame.qi>=64 { return Err(invalid("invalid Theora frame quantization index")); }
    let mut planes=Planes::default();
    for (p,dst) in planes.iter_mut().enumerate() {
        let (w,h)=info.dims(p);
        let blocks=&frame.planes[p];
        if w==0 || h==0 || w%8!=0 || h%8!=0 || w.checked_mul(h).map(|n|n/64)!=Some(blocks.len()) {
            return Err(invalid(&format!("Theora plane {p} has the wrong block count or dimensions")));
        }
        let previous=if frame.intra {
            dst.resize(w*h,0);
            &[][..]
        } else {
            let before=source(prev,p,w*h)?;
            // This also reconstructs all uncoded blocks.
            dst.extend_from_slice(before);
            before
        };
        let units=[if w==info.width {2} else {4},if h==info.height {2} else {4}];
        for (i,b) in blocks.iter().enumerate() {
            if frame.intra && (!b.coded || b.mode!=1) {
                return Err(invalid(&format!("Theora intra plane {p} has an inter or uncoded block {i}")));
            }
            if !b.coded { continue; }
            if b.qi>=64 || b.mode>7 {
                return Err(invalid(&format!("invalid quantizer or mode in Theora plane {p} block {i}")));
            }
            let x=i%(w/8)*8;
            let y=i/(w/8)*8;
            let pred=match b.mode {
                1 => [[128;8];8],
                5|6 => predict(source(gold,p,w*h)?,w,x,y,b.mv,units),
                _ => predict(previous,w,x,y,b.mv,units),
            };
            let qti=usize::from(b.mode!=1);
            let dc=setup.matrix(qti,p,frame.qi)[0];
            let res=residual(b,dc,setup.matrix(qti,p,b.qi));
            for j in 0..8 {
                let start=(y+j)*w+x;
                for k in 0..8 {
                    dst[start+k]=(i32::from(pred[j][k])+i32::from(res[j][k])).clamp(0,255) as u8;
                }
            }
        }
        filter(dst,w,blocks,i32::from(setup.limit(frame.qi)));
    }
    Ok(planes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_signed_truncation() {
        // §7.9.3.1 steps 1–55, including sums that exceed 16 bits at C4.
        assert_eq!(inverse([-192,1,-13,57,8,0,21,-43]),[-98,-154,-210,-114,-138,-26,-178,-174]);
        assert_eq!(inverse([32767,-32768,-32768,32767,32767,32767,-32768,32767]),
            [-23115,26435,31097,13322,6766,-1029,9033,3019]);
        assert_eq!(inverse([-32767,32767,32767,32767,32767,32767,32767,-32768]),
            [-17069,-10812,-17052,4760,-24846,-13016,-24652,-28381]);
    }

    #[test]
    fn coefficient_count_selects_dc_rule() {
        let mut b=Block::default();
        // A zero token count can still leave a predicted DC. A product
        // exactly half way between two residual values rounds down.
        b.coeffs[0]=-1;
        assert_eq!(residual(&b,16,&[32;64]),[[-1;8];8]);
        b.coeffs[0]=1024;
        b.ncoeffs=1;
        assert_eq!(residual(&b,32,&[16;64]),[[1024;8];8]);
        b.ncoeffs=2;
        assert_eq!(residual(&b,32,&[16;64]),[[-1024;8];8]);
    }

    #[test]
    fn natural_order_matrices_and_zigzag_tokens() {
        let mut b=Block { ncoeffs:64,..Block::default() };
        let mut ac=[4;64];
        b.coeffs[0]=5;
        // (zigzag slot, natural frequency, token, scale)
        for (z,i,c,q) in [(1,1,-9,20),(2,8,7,12),(13,11,16,32),
            (45,37,14,28),(37,50,-10,16),(63,63,8192,12)] {
            b.coeffs[z]=c;
            ac[i]=q;
        }
        // Apply the numbered transform steps to rows, then columns.
        assert_eq!(residual(&b,16,&ac),[
            [-48,197,-357,397,-378,371,-188,53],
            [241,-618,914,-1150,1144,-910,636,-213],
            [-339,954,-1433,1657,-1631,1449,-952,331],
            [406,-1136,1665,-1961,1960,-1661,1146,-392],
            [-390,1097,-1665,1985,-1988,1665,-1090,401],
            [292,-935,1430,-1667,1685,-1421,929,-308],
            [-253,651,-932,1106,-1124,924,-644,270],
            [49,-242,362,-359,364,-362,237,-58],
        ]);
    }

    #[test]
    fn fractional_vectors_and_repeated_borders() {
        let src:Vec<u8>=(0..=255).collect();
        // Quarter-pixel x, half-pixel y. Vectors (-1,1) and (-2,2).
        let block=predict(&src,16,0,8,[-5,3],[4,2]);
        assert_eq!(block[0],[152,152,152,153,154,155,156,157]);
        assert_eq!(block[7],[240,240,240,241,242,243,244,245]);
        assert_eq!(predict(&src,16,8,0,[31,-31],[2,2]),[[15;8];8]);
        assert_eq!(predict(&src,16,8,8,[-16,-8],[2,2])[0],[64,65,66,67,68,69,70,71]);
        // Mixed signs choose a diagonal pair, with fractional parts
        // of one or three quarters selecting the same pair.
        let mut impulse=[0;256];
        impulse[16*7+1]=255;
        for mv in [[1,-3],[3,-1],[2,-2]] {
            assert_eq!(predict(&impulse,16,0,8,mv,[4,4])[0][0],127);
        }
    }

    #[test]
    fn corner_order_and_coded_edges() {
        let original:Vec<u8>=(0..256).map(|i|[11,44,17,66][i/128*2+i%16/8]).collect();
        // The four pixels meeting at the center, after §7.10.3. Each
        // mask bit denotes one coded block in bottom-up raster order.
        for (mask,corner) in [(1,[19,36,17,66]),(2,[19,44,17,58]),(4,[13,44,22,59]),
            (8,[11,48,25,54]),(6,[19,44,27,48]),(9,[19,42,25,52]),(15,[19,42,25,52])] {
            let blocks:Vec<_>=(0..4).map(|i|Block { coded:mask&(1<<i)!=0,..Block::default() }).collect();
            let mut plane=original.clone();
            filter(&mut plane,16,&blocks,0);
            assert_eq!(plane,original);
            filter(&mut plane,16,&blocks,10);
            assert_eq!([plane[119],plane[120],plane[135],plane[136]],corner);
        }
    }
}
