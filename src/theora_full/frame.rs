//! Theora §§7.1–7.8. Block positions in the packet follow a Hilbert
//! curve. Store the samples and predictors in bottom-up raster order.
use super::*;

fn header(b:&mut Bits) -> R<(bool,Vec<usize>)> {
    if b.read(1)?!=0 { return Err(invalid("Theora header packet where a frame was expected")); }
    let intra=b.read(1)?==0;
    let mut qis=vec![b.read(6)? as usize];
    while qis.len()<3 && b.read(1)?!=0 { qis.push(b.read(6)? as usize); }
    if intra && b.read(3)?!=0 { return Err(invalid("reserved Theora intra frame bits")); }
    Ok((intra,qis))
}

fn unary(b:&mut Bits,max:usize) -> R<usize> {
    let mut n=0;
    while n<max && b.read(1)?!=0 { n+=1; }
    Ok(n)
}

// Tables 7.7 and 7.11, indexed by the number of leading ones.
fn flags(b:&mut Bits,count:usize,long:bool) -> R<Vec<bool>> {
    const LONG:[(usize,usize);7]=[(1,0),(2,1),(4,1),(6,2),(10,3),(18,4),(34,12)];
    const SHORT:[(usize,usize);6]=[(1,1),(3,1),(5,1),(7,2),(11,2),(15,4)];
    let codes=if long { &LONG[..] } else { &SHORT[..] };
    let mut out=Vec::with_capacity(count);
    let mut previous=None;
    while out.len()<count {
        let value=match previous {
            Some(v)=>v,
            None=>b.read(1)?!=0,
        };
        let (base,n)=codes[unary(b,codes.len()-1)?];
        let len=base+b.read(n)? as usize;
        if len>count-out.len() {
            return Err(invalid(&format!("Theora flag run exceeds its string at bit {}",b.pos)));
        }
        out.resize(out.len()+len,value);
        previous=(len!=4129).then_some(!value);
    }
    Ok(out)
}

#[derive(Clone,Copy,Debug)]
struct Position {
    plane:usize,
    index:usize,
    next:u8,
}

// Figure 2.4, skipping positions outside a partial super block. Keep
// boundaries because there is a separate flag for each super block.
fn positions(sizes:&[(usize,usize);3]) -> (Vec<Position>,Vec<usize>) {
    const PATH:[usize;16]=[0,1,5,4,8,12,13,9,10,14,15,11,7,6,2,3];
    let mut order=Vec::with_capacity(sizes.iter().map(|(w,h)|w*h).sum());
    let mut edges=vec![0];
    for (plane,&(w,h)) in sizes.iter().enumerate() {
        for y in (0..h).step_by(4) {
            for x in (0..w).step_by(4) {
                for z in PATH {
                    let (col,row)=(x+z%4,y+z/4);
                    if col<w && row<h {
                        order.push(Position {plane,index:row*w+col,next:0});
                    }
                }
                edges.push(order.len());
            }
        }
    }
    (order,edges)
}

fn coded(b:&mut Bits,f:&mut Frame,order:&mut Vec<Position>,edges:&[usize]) -> R<()> {
    if f.intra {
        for block in f.planes.iter_mut().flatten() {
            block.coded=true;
            block.mode=1;
        }
        return Ok(());
    }
    let partial=flags(b,edges.len()-1,true)?;
    let complete=flags(b,partial.iter().filter(|&&p|!p).count(),true)?;
    let n=edges.windows(2).zip(&partial).filter(|(_,p)|**p).map(|(span,_)|span[1]-span[0]).sum();
    let individual=flags(b,n,false)?;
    let (mut c,mut k)=(0,0);
    for (span,is_partial) in edges.windows(2).zip(partial) {
        for pos in &order[span[0]..span[1]] {
            let value=if is_partial {
                k+=1;
                individual[k-1]
            } else { complete[c] };
            f.planes[pos.plane][pos.index].coded=value;
        }
        c+=usize::from(!is_partial);
    }
    order.retain(|p|f.planes[p.plane][p.index].coded);
    Ok(())
}

fn alphabet(b:&mut Bits) -> R<Option<[u8;8]>> {
    // Columns of Table 7.19. Scheme 7 bypasses the prefix code.
    const FIXED:[[u8;8];6]=[
        [3,4,2,0,1,5,6,7],[3,4,0,2,1,5,6,7],[3,2,4,0,1,5,6,7],
        [3,2,0,4,1,5,6,7],[0,3,4,2,1,5,6,7],[0,5,3,4,2,1,6,7],
    ];
    match b.read(3)? {
        7=>Ok(None),
        0=>{
            let mut table=[8;8];
            for mode in 0..8 {
                let index=b.read(3)? as usize;
                if table[index]!=8 { return Err(invalid("duplicate Theora mode code")); }
                table[index]=mode;
            }
            Ok(Some(table))
        }
        n=>Ok(Some(FIXED[n as usize-1])),
    }
}

// Figure 2.6. The top and right edges may cut a super block, but the
// padded frame always contains complete 16x16 macro blocks.
fn macros(w:usize,h:usize) -> impl Iterator<Item=(usize,usize)> {
    (0..h).step_by(4).flat_map(move |y| {
        (0..w).step_by(4).flat_map(move |x| {
            [(x,y),(x,y+2),(x+2,y+2),(x+2,y)].into_iter().filter(move |&(i,j)|i<w && j<h)
        })
    })
}

fn luma(w:usize,x:usize,y:usize) -> [usize;4] {
    let a=y*w+x;
    [a,a+1,a+w,a+w+1]
}

// Table 7.23. The fixed-width representation has a sign even at zero.
fn component(b:&mut Bits,fixed:bool) -> R<i32> {
    let mag=if fixed { b.read(5)? } else {
        match b.read(3)? {
            0=>return Ok(0),
            1=>return Ok(1),
            2=>return Ok(-1),
            3=>2,
            4=>3,
            base=> {
                let n=base as usize-3;
                (1<<n)+b.read(n)?
            }
        }
    };
    Ok(if b.read(1)?==0 {mag as i32} else {-(mag as i32)})
}

type Mv=[i32;2];
fn vector(b:&mut Bits,fixed:bool) -> R<Mv> { Ok([component(b,fixed)?,component(b,fixed)?]) }

fn average(v:&[Mv]) -> Mv {
    let n=v.len() as i32;
    std::array::from_fn(|k| {
        let sum=v.iter().map(|m|m[k]).sum::<i32>();
        (sum+sum.signum()*(n/2))/n
    })
}

fn motion(b:&mut Bits,f:&mut Frame,sizes:&[(usize,usize);3]) -> R<()> {
    let (w,h)=sizes[0];
    let table=alphabet(b)?;
    // Stage each mode in its lower-left luma block, even if that block
    // isn't coded. Macro blocks with only coded chroma imply mode 0.
    for (x,y) in macros(w,h) {
        let indices=luma(w,x,y);
        if indices.iter().any(|&i|f.planes[0][i].coded) {
            f.planes[0][indices[0]].mode=match table {
                Some(t)=>t[unary(b,7)?],
                None=>b.read(3)? as u8,
            };
        }
    }
    let fixed=b.read(1)?!=0;
    let (mut last,mut second)=([0;2],[0;2]);
    let (cw,ch)=sizes[1];
    let nx=2*cw/w;
    let ny=2*ch/h;
    for (x,y) in macros(w,h) {
        let indices=luma(w,x,y);
        let mode=f.planes[0][indices[0]].mode;
        let vectors=if mode==7 {
            let mut v=[[0;2];4];
            second=last;
            for (dst,i) in v.iter_mut().zip(indices) {
                if f.planes[0][i].coded {
                    last=vector(b,fixed)?;
                    *dst=last;
                }
            }
            v
        } else {
            let mv=match mode {
                2=>{ second=last; last=vector(b,fixed)?; last }
                3=>last,
                4=>{ std::mem::swap(&mut last,&mut second); last }
                6=>vector(b,fixed)?,
                _=>[0;2],
            };
            [mv;4]
        };
        for (i,mv) in indices.into_iter().zip(vectors) {
            let block=&mut f.planes[0][i];
            block.mode=mode;
            block.mv=mv;
        }
        // 4:2:0 averages all four, 4:2:2 averages pairs on each row
        // and 4:4:4 copies each vector. Keep the original vector units.
        let group=4/(nx*ny);
        for (i,part) in vectors.chunks_exact(group).enumerate() {
            let index=(y/2*ny+i/nx)*cw+x/2*nx+i%nx;
            let mv=average(part);
            for plane in &mut f.planes[1..] {
                plane[index].mode=mode;
                plane[index].mv=mv;
            }
        }
    }
    Ok(())
}

fn quantizers(b:&mut Bits,f:&mut Frame,order:&[Position],qis:&[usize]) -> R<()> {
    let mut count=order.len();
    for qii in 0..qis.len()-1 {
        let bits=flags(b,count,true)?;
        let mut i=0;
        count=0;
        for pos in order {
            let block=&mut f.planes[pos.plane][pos.index];
            if block.qi==qii {
                block.qi+=usize::from(bits[i]);
                count+=usize::from(bits[i]);
                i+=1;
            }
        }
    }
    for block in f.planes.iter_mut().flatten() { block.qi=qis[block.qi]; }
    Ok(())
}

// Table 7.33. A run can cross a plane or token index but must still fit
// the blocks which have not completed their coefficient lists.
fn eob(b:&mut Bits,token:u8,remaining:usize) -> R<usize> {
    let count=match token {
        0..=2=>usize::from(token)+1,
        3..=5=>{
            let n=usize::from(token)-1;
            (1<<n)+b.read(n)? as usize
        }
        _=>match b.read(12)? { 0=>remaining, n=>n as usize },
    };
    if count>remaining { return Err(invalid("Theora end-of-block run crosses frame boundary")); }
    Ok(count)
}

// Table 7.38. Coefficient storage begins zeroed. A pure zero run
// advances the token position but leaves NCOEFFS at the previous index.
fn coefficient(b:&mut Bits,block:&mut Block,ti:usize,token:u8) -> R<usize> {
    if matches!(token,7|8) {
        let end=ti+1+b.read(if token==7 {3} else {6})? as usize;
        if end>64 { return Err(invalid("Theora zero run exceeds 64 coefficients")); }
        return Ok(end);
    }
    let (run,value)=if (9..=12).contains(&token) {
        (0,[1,-1,2,-2][usize::from(token)-9])
    } else {
        let negative=b.read(1)?!=0;
        let (run,mag)=match token {
            13..=16=>(0,u32::from(token)-10),
            17..=22=>{
                let i=usize::from(token)-17;
                (0,[7,9,13,21,37,69][i]+b.read([1,2,3,4,5,9][i])?)
            }
            23..=27=>(usize::from(token)-22,1),
            28=>(6+b.read(2)? as usize,1),
            29=>(10+b.read(3)? as usize,1),
            30=>(1,2+b.read(1)?),
            31=>{
                let mag=2+b.read(1)?;
                (2+b.read(1)? as usize,mag)
            }
            _=>return Err(invalid("invalid Theora coefficient token")),
        };
        (run,if negative {-(mag as i16)} else {mag as i16})
    };
    let index=ti+run;
    if index>=64 { return Err(invalid("Theora coefficient run exceeds block")); }
    block.coeffs[index]=value;
    block.ncoeffs=(index+1) as u8;
    Ok(index+1)
}

fn coefficients(b:&mut Bits,f:&mut Frame,order:&mut Vec<Position>,
                mut token:impl FnMut(usize,&mut Bits)->R<u8>) -> R<()> {
    let mut tables=[0;2];
    let mut pending=0;
    let mut remaining=order.len();
    for ti in 0..64 {
        // Both pairs of selectors are present even for an all-EOB
        // stream or a nonempty inter packet with no coded blocks.
        if ti<2 { tables=[b.read(4)? as usize,b.read(4)? as usize]; }
        if remaining==0 && ti>0 { break; }
        let group=match ti { 0=>0,1..=5=>1,6..=14=>2,15..=27=>3,_=>4 };
        for pos in order.iter_mut() {
            if usize::from(pos.next)!=ti { continue; }
            let block=&mut f.planes[pos.plane][pos.index];
            block.ncoeffs=ti as u8;
            if pending==0 {
                let t=token(16*group+tables[usize::from(pos.plane!=0)],b)?;
                if t<7 { pending=eob(b,t,remaining)?; }
                else { pos.next=coefficient(b,block,ti,t)? as u8; }
            }
            if pending!=0 {
                pending-=1;
                pos.next=64;
            }
            if pos.next==64 { remaining-=1; }
        }
        order.retain(|p|p.next!=64);
    }
    if pending!=0 || remaining!=0 { return Err(invalid("unfinished Theora coefficient run")); }
    Ok(())
}

// Tables 7.46 and 7.47. The mask has one bit per available predictor
// in the order left, lower left, lower, lower right. Signed division
// truncates toward zero, including for the negative extrapolation term.
fn reference(mode:u8) -> usize {
    match mode { 1=>0,5|6=>2,_=>1 }
}

fn prediction(mask:u8,[l,dl,d,dr]:[i32;4],last:i32) -> i32 {
    match mask {
        0=>last,
        1|3=>l,
        2=>dl,
        4|6|12=>d,
        5=>(l+d)/2,
        7|15=>{
            let value=(29*l-26*dl+29*d)/32;
            for candidate in [d,l,dl] {
                if (value-candidate).abs()>128 { return candidate; }
            }
            value
        }
        8=>dr,
        9|11|13=>(75*l+53*dr)/128,
        10=>(dl+dr)/2,
        _=>(3*dl+10*d+3*dr)/16,
    }
}

fn undo_dc(blocks:&mut [Block],width:usize) {
    let mut last=[0;3];
    for i in 0..blocks.len() {
        if !blocks[i].coded { continue; }
        let r=reference(blocks[i].mode);
        let mut values=[0;4];
        let mut mask=0;
        let mut take=|n:usize,at:usize| {
            let other=&blocks[at];
            if other.coded && reference(other.mode)==r {
                mask|=1<<n;
                values[n]=i32::from(other.coeffs[0]);
            }
        };
        let x=i%width;
        if x!=0 { take(0,i-1); }
        if i>=width {
            if x!=0 { take(1,i-width-1); }
            take(2,i-width);
            if x+1<width { take(3,i-width+1); }
        }
        let dc=i32::from(blocks[i].coeffs[0])+prediction(mask,values,last[r]);
        // §7.8.2 explicitly discards all but the low 16 bits.
        blocks[i].coeffs[0]=dc as i16;
        last[r]=i32::from(blocks[i].coeffs[0]);
    }
}

pub(super) fn decode(data:&[u8],info:&Info,setup:&Setup) -> R<Frame> {
    let mut b=Bits::new(data);
    let (intra,qis)=header(&mut b)?;
    let sizes=std::array::from_fn(|p| {
        let (w,h)=info.dims(p);
        (w/8,h/8)
    });
    let mut f=Frame { intra,qi:qis[0],planes:sizes.map(|(w,h)|vec![Block::default();w*h]) };
    let (mut order,edges)=positions(&sizes);
    coded(&mut b,&mut f,&mut order,&edges)?;
    if !intra { motion(&mut b,&mut f,&sizes)?; }
    quantizers(&mut b,&mut f,&order,&qis)?;
    coefficients(&mut b,&mut f,&mut order,|table,b|setup.token(table,b))?;
    for (plane,(width,_)) in f.planes.iter_mut().zip(sizes) { undo_dc(plane,width); }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(text:&str) -> Vec<u8> {
        let mut data=Vec::new();
        for (i,c) in text.bytes().filter(|&c|c!=b' ').enumerate() {
            if i%8==0 { data.push(0); }
            data[i/8]|=(c-b'0')<<(7-i%8);
        }
        data
    }

    fn blank(sizes:[(usize,usize);3]) -> Frame {
        Frame {intra:false,qi:0,planes:sizes.map(|(w,h)|vec![Block::default();w*h])}
    }

    #[test]
    fn packet_and_run_boundaries() {
        let bytes=pack("00 000011 1 000111 1 111111 000");
        assert_eq!(header(&mut Bits::new(&bytes)).unwrap(),(true,vec![3,7,63]));
        assert!(header(&mut Bits::new(&[0,0x10])).is_err());
        let bytes=pack("1 111111 111111111111 1 0");
        let mut b=Bits::new(&bytes);
        assert!(flags(&mut b,0,true).unwrap().is_empty());
        assert!(flags(&mut b,4130,true).unwrap().iter().all(|&v|v));
        assert_eq!(b.pos,21);
        let bytes=pack("1 11111 1111");
        assert!(flags(&mut Bits::new(&bytes),29,false).is_err());
        assert_eq!(flags(&mut Bits::new(&bytes),30,false).unwrap(),[true;30]);
    }

    #[test]
    fn partial_super_blocks_and_quantizer_indices() {
        let sizes=[(6,2),(3,1),(3,1)];
        let (mut order,edges)=positions(&sizes);
        assert_eq!(edges,[0,8,12,15,18]);
        let mut f=blank(sizes);
        // Partial flags 1010, full flags 10. Individual runs 4,4,3.
        let data=pack("10000 100 1 101 101 100");
        coded(&mut Bits::new(&data),&mut f,&mut order,&edges).unwrap();
        assert_eq!(order.iter().map(|p|p.index).collect::<Vec<_>>(),[0,1,7,6,4,5,11,10,0,1,2]);
        assert!(f.planes[1].iter().all(|p|p.coded));
        assert!(f.planes[2].iter().all(|p|!p.coded));
        // The first two qi values coincide but their indices are distinct.
        let data=pack("0 101 111010 1 111010");
        quantizers(&mut Bits::new(&data),&mut f,&order,&[13,13,4]).unwrap();
        for (i,p) in order.iter().enumerate() {
            assert_eq!(f.planes[p.plane][p.index].qi,if i<3 {13} else {4});
        }
    }

    #[test]
    fn vector_codes_and_history() {
        let bytes=pack("000 001 010 0111 1000 101111 1101110 11111111");
        let mut b=Bits::new(&bytes);
        for value in [0,1,-1,-2,3,-7,15,-31] { assert_eq!(component(&mut b,false).unwrap(),value); }
        for dims in [(2,2),(2,4),(4,4)] {
            let sizes=[(4,4),dims,dims];
            let mut f=blank(sizes);
            for block in f.planes.iter_mut().flatten() { block.coded=true; }
            f.planes[0][13].coded=false;
            // Direct modes 2,7,3,4. Four-vector mode only codes A,B,C.
            // Its last coded luma vector becomes LAST1, never D's zero.
            let bytes=pack("111 010 111 011 100 1 001001 000100 000010 000101 000001 000011 000010 000010");
            let mut b=Bits::new(&bytes);
            motion(&mut b,&mut f,&sizes).unwrap();
            assert_eq!(b.pos,64);
            assert_eq!(f.planes[0][10].mv,[1,1]);
            assert_eq!(f.planes[0][2].mv,[-4,2]);
            for c in &f.planes[1..] {
                match dims {
                    (2,2)=>assert_eq!(c[2].mv,[1,-1]),
                    (2,4)=>assert_eq!([c[4].mv,c[6].mv],[[1,-2],[1,1]]),
                    _=>assert_eq!([c[8].mv,c[9].mv,c[12].mv,c[13].mv],[[1,-2],[0,-1],[1,1],[0,0]]),
                }
            }
        }
    }

    #[test]
    fn end_runs_cross_planes_and_frequency_bands() {
        let sizes=[(2,1),(1,1),(1,1)];
        let mut f=blank(sizes);
        let (mut order,_)=positions(&sizes);
        let bytes=pack("0011 1010 001 0110 1001 111 000000000000");
        let mut tokens=[(3,9),(3,7),(10,1),(22,31),(22,6)].into_iter();
        coefficients(&mut Bits::new(&bytes),&mut f,&mut order,|index,_| {
            let (table,t)=tokens.next().unwrap();
            assert_eq!(table,index);
            Ok(t)
        }).unwrap();
        assert_eq!(tokens.next(),None);
        let y=&f.planes[0];
        assert_eq!(y[0].coeffs[..5],[1,0,0,0,-3]);
        assert_eq!([y[0].ncoeffs,y[1].ncoeffs],[5,2]);
        assert_eq!(f.planes[2][0].ncoeffs,0);
        let mut block=Block::default();
        assert_eq!(coefficient(&mut Bits::new(&[255]),&mut block,0,8).unwrap(),64);
        assert_eq!(block.ncoeffs,0);
        assert!(coefficient(&mut Bits::new(&[255]),&mut block,1,8).is_err());
        assert!(coefficient(&mut Bits::new(&[0]),&mut block,63,23).is_err());
        assert!(eob(&mut Bits::new(&[]),2,2).is_err());
    }

    #[test]
    fn dc_uses_reference_classes_and_wraps() {
        assert_eq!(prediction(7,[-22,4,90,13],0),58);
        assert_eq!(prediction(15,[500,0,20,0],0),20);
        assert_eq!(prediction(7,[0,0,500,0],0),0);
        assert_eq!(prediction(5,[-2,0,1,0],0),0);
        let mut row=vec![Block::default();6];
        for (i,(mode,dc)) in [(1,32760),(1,580),(6,4),(0,0),(1,-1),(2,-3)].into_iter().enumerate() {
            row[i].coded=i!=3;
            row[i].mode=mode;
            row[i].coeffs[0]=dc;
        }
        undo_dc(&mut row,6);
        assert_eq!(row.iter().map(|b|b.coeffs[0]).collect::<Vec<_>>(),[32760,-32196,4,0,-32197,-3]);
    }
}
