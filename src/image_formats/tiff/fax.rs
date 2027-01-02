//! ITU-T T.4 §4, T.6 §2, TIFF 6.0 §§10 and 11.
use super::{bad,limit,R};
use super::codes::{Bits,Packed};

// T.6 Tables 2 and 3, white then black. A leading one keeps the
// length of codes with initial zeros. Indices 64..103 encode 64..2560.
const CODES:[[u16;104];2] = [
    [
        0b1_00110101,0b1_000111,0b1_0111,0b1_1000,0b1_1011,0b1_1100,0b1_1110,0b1_1111,
        0b1_10011,0b1_10100,0b1_00111,0b1_01000,0b1_001000,0b1_000011,0b1_110100,0b1_110101,
        0b1_101010,0b1_101011,0b1_0100111,0b1_0001100,0b1_0001000,0b1_0010111,0b1_0000011,0b1_0000100,
        0b1_0101000,0b1_0101011,0b1_0010011,0b1_0100100,0b1_0011000,0b1_00000010,0b1_00000011,0b1_00011010,
        0b1_00011011,0b1_00010010,0b1_00010011,0b1_00010100,0b1_00010101,0b1_00010110,0b1_00010111,0b1_00101000,
        0b1_00101001,0b1_00101010,0b1_00101011,0b1_00101100,0b1_00101101,0b1_00000100,0b1_00000101,0b1_00001010,
        0b1_00001011,0b1_01010010,0b1_01010011,0b1_01010100,0b1_01010101,0b1_00100100,0b1_00100101,0b1_01011000,
        0b1_01011001,0b1_01011010,0b1_01011011,0b1_01001010,0b1_01001011,0b1_00110010,0b1_00110011,0b1_00110100,
        0b1_11011,0b1_10010,0b1_010111,0b1_0110111,0b1_00110110,0b1_00110111,0b1_01100100,0b1_01100101,
        0b1_01101000,0b1_01100111,0b1_011001100,0b1_011001101,0b1_011010010,0b1_011010011,0b1_011010100,0b1_011010101,
        0b1_011010110,0b1_011010111,0b1_011011000,0b1_011011001,0b1_011011010,0b1_011011011,0b1_010011000,0b1_010011001,
        0b1_010011010,0b1_011000,0b1_010011011,0b1_00000001000,0b1_00000001100,0b1_00000001101,0b1_000000010010,0b1_000000010011,
        0b1_000000010100,0b1_000000010101,0b1_000000010110,0b1_000000010111,0b1_000000011100,0b1_000000011101,0b1_000000011110,0b1_000000011111,
    ],
    [
        0b1_0000110111,0b1_010,0b1_11,0b1_10,0b1_011,0b1_0011,0b1_0010,0b1_00011,
        0b1_000101,0b1_000100,0b1_0000100,0b1_0000101,0b1_0000111,0b1_00000100,0b1_00000111,0b1_000011000,
        0b1_0000010111,0b1_0000011000,0b1_0000001000,0b1_00001100111,0b1_00001101000,0b1_00001101100,0b1_00000110111,0b1_00000101000,
        0b1_00000010111,0b1_00000011000,0b1_000011001010,0b1_000011001011,0b1_000011001100,0b1_000011001101,0b1_000001101000,0b1_000001101001,
        0b1_000001101010,0b1_000001101011,0b1_000011010010,0b1_000011010011,0b1_000011010100,0b1_000011010101,0b1_000011010110,0b1_000011010111,
        0b1_000001101100,0b1_000001101101,0b1_000011011010,0b1_000011011011,0b1_000001010100,0b1_000001010101,0b1_000001010110,0b1_000001010111,
        0b1_000001100100,0b1_000001100101,0b1_000001010010,0b1_000001010011,0b1_000000100100,0b1_000000110111,0b1_000000111000,0b1_000000100111,
        0b1_000000101000,0b1_000001011000,0b1_000001011001,0b1_000000101011,0b1_000000101100,0b1_000001011010,0b1_000001100110,0b1_000001100111,
        0b1_0000001111,0b1_000011001000,0b1_000011001001,0b1_000001011011,0b1_000000110011,0b1_000000110100,0b1_000000110101,0b1_0000001101100,
        0b1_0000001101101,0b1_0000001001010,0b1_0000001001011,0b1_0000001001100,0b1_0000001001101,0b1_0000001110010,0b1_0000001110011,0b1_0000001110100,
        0b1_0000001110101,0b1_0000001110110,0b1_0000001110111,0b1_0000001010010,0b1_0000001010011,0b1_0000001010100,0b1_0000001010101,0b1_0000001011010,
        0b1_0000001011011,0b1_0000001100100,0b1_0000001100101,0b1_00000001000,0b1_00000001100,0b1_00000001101,0b1_000000010010,0b1_000000010011,
        0b1_000000010100,0b1_000000010101,0b1_000000010110,0b1_000000010111,0b1_000000011100,0b1_000000011101,0b1_000000011110,0b1_000000011111,
    ],
];

static LENGTHS:[[u16;16384];2] = {
    let mut result = [[0;16384];2];
    let mut i = 0;
    while i<104 {
        let length = if i<64 { i } else { (i-63)*64 };
        result[0][CODES[0][i] as usize] = length as u16+1;
        result[1][CODES[1][i] as usize] = length as u16+1;
        i += 1;
    }
    result
};

fn send(dst:&mut Packed,black:bool,mut run:usize) {
    let mut write = |index:usize| {
        let code = CODES[usize::from(black)][index];
        dst.put(code.into(),15-code.leading_zeros() as usize);
    };
    while run>=64 {
        let units = (run/64).min(40);
        write(63+units);
        run -= units*64;
    }
    write(run);
}

fn receive(src:&mut Bits,black:bool,mut at:usize,width:usize) -> R<usize> {
    loop {
        let mut code = 1;
        let n = loop {
            if code>=8192 { return Err(bad("unknown CCITT run code")); }
            code = code*2+src.take(1)? as usize;
            let n = LENGTHS[usize::from(black)][code];
            if n!=0 { break usize::from(n)-1; }
        };
        at += n;
        if at>width { return Err(bad("CCITT run crosses the end of a row")); }
        if n<64 { return Ok(at); }
    }
}

fn pixel(row:&[u8],x:usize) -> bool { row[x/8]&(128>>(x%8))!=0 }

fn change(row:&[u8],mut x:usize,black:bool,width:usize) -> usize {
    while x<width && pixel(row,x)==black { x+=1; }
    x
}

// Reference changes alternate starting with white to black. Keep the
// search cursor at the first change strictly after a0. At the start of
// the line a0 is imaginary, immediately before position zero.
#[derive(Default)]
struct Reference {
    changes:Vec<u32>,
    cursor:usize,
}

impl Reference {
    fn reset(&mut self,row:&[u8],width:usize) {
        self.changes.clear();
        self.cursor = 0;
        let mut black = false;
        for x in 0..width {
            if pixel(row,x)!=black {
                self.changes.push(x as u32);
                black = !black;
            }
        }
    }

    fn pair(&mut self,x:usize,first:bool,black:bool,width:usize) -> (usize,usize) {
        while !first && self.changes.get(self.cursor).is_some_and(|&p| p as usize<=x) { self.cursor+=1; }
        let i = self.cursor+usize::from(self.cursor%2!=usize::from(black));
        let pos = |n:usize| self.changes.get(n).map_or(width,|&p| p as usize);
        (pos(i),pos(i+1))
    }
}

const VERTICAL:[(u32,usize);7] = [(2,7),(2,6),(2,3),(1,1),(3,3),(3,6),(3,7)];

fn encode_line(dst:&mut Packed,row:&[u8],width:usize,reference:&mut Reference) {
    let (mut x,mut black,mut first) = (0,false,true);
    let mut next = change(row,0,false,width);
    while x<width {
        let (b1,b2) = reference.pair(x,first,black,width);
        first = false;
        if b2<next {
            dst.put(1,4);
            x = b2;
            continue;
        }
        if b1.abs_diff(next)<=3 {
            let (code,n) = VERTICAL[next+3-b1];
            dst.put(code,n);
            x = next;
            black = !black;
        } else {
            dst.put(1,3);
            let end = change(row,next,!black,width);
            send(dst,black,next-x);
            send(dst,!black,end-next);
            x = end;
        }
        next = change(row,x,black,width);
    }
}

pub(super) fn encode(data:&[u8],width:usize,codec:usize) -> Vec<u8> {
    let mut dst = Packed::default();
    let mut reference = Reference::default();
    for row in data.chunks_exact(width.div_ceil(8)) {
        if codec==4 {
            encode_line(&mut dst,row,width,&mut reference);
            reference.reset(row,width);
        } else {
            if codec==3 { dst.put(1,12); }
            let (mut x,mut black) = (0,false);
            while x<width {
                let end = change(row,x,black,width);
                send(&mut dst,black,end-x);
                x = end;
                black = !black;
            }
            if codec==2 { dst.align(); }
        }
    }
    if codec==4 { dst.put(0x001001,24); }
    if codec==3 { dst.put(1,12); }
    dst.data
}

fn paint(row:&mut [u8],start:usize,end:usize,black:bool) {
    if black {
        for i in start..end { row[i/8] |= 128>>(i%8); }
    }
}

fn decode_line(src:&mut Bits,row:&mut [u8],width:usize,reference:&mut Reference) -> R<()> {
    let (mut x,mut black,mut first) = (0,false,true);
    while x<width {
        let (b1,b2) = reference.pair(x,first,black,width);
        let mut zeros = 0;
        while src.take(1)?==0 {
            zeros+=1;
            if zeros>6 { return Err(bad("incomplete CCITT 2D line")); }
        }
        let start = x;
        match zeros {
            2=>{
                let middle = receive(src,black,x,width)?;
                x = receive(src,!black,middle,width)?;
                paint(row,start,middle,black);
                paint(row,middle,x,!black);
                if x==start { return Err(bad("empty horizontal CCITT pair")); }
            }
            3=>{
                x = b2;
                paint(row,start,x,black);
            }
            6=>return Err(limit("CCITT extension mode")),
            _=>{
                let delta = match zeros {0=>0,1=>1,4=>2,_=>3};
                x = if delta==0 || src.take(1)?==1 { b1+delta }
                    else { b1.checked_sub(delta).ok_or_else(|| bad("CCITT change before row"))? };
                if x>width || x<start || (!first && x==start) { return Err(bad("invalid CCITT vertical offset")); }
                paint(row,start,x,black);
                black = !black;
            }
        }
        first = false;
    }
    Ok(())
}

pub(super) fn decode(data:&[u8],width:usize,height:usize,codec:usize,options:usize) -> R<Vec<u8>> {
    if (codec==3 && options&!5!=0) || (codec==4 && options!=0) {
        return Err(limit("unsupported TIFF fax options"));
    }
    let mut src = Bits::new(data);
    let mut reference = Reference::default();
    let mut output = Vec::new();
    let stride = width.div_ceil(8);
    for y in 0..height {
        let mut two = codec==4;
        if codec==3 {
            let mut zeros = 0usize;
            while src.take(1)?==0 { zeros = (zeros+1).min(11); }
            if zeros!=11 { return Err(bad("missing T.4 end-of-line code")); }
            two = options&1!=0 && src.take(1)?==0;
            if y==0 && two { return Err(bad("initial T.4 line is two dimensional")); }
        }
        output.resize((y+1)*stride,0);
        let row = &mut output[y*stride..];
        if two {
            decode_line(&mut src,row,width,&mut reference)?;
        } else {
            let (mut x,mut black) = (0,false);
            while x<width {
                let end = receive(&mut src,black,x,width)?;
                if end==x && (black || x!=0) { return Err(bad("empty interior CCITT run")); }
                paint(row,x,end,black);
                black = !black;
                x = end;
            }
        }
        if codec==2 { src.align(); }
        if codec==4 || options&1!=0 { reference.reset(row,width); }
    }
    Ok(output)
}
