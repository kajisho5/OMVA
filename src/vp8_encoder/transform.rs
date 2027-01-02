//! Four-point separable transforms in RFC 6386 section 14.
//! Each forward transform includes the extra factor of two used by VP8.
use super::tables::{AC,DC};

pub(super) type Block = [i32;16];
pub(super) type Levels = [[i16;16];25];

fn separable(input:Block, line:impl Fn([i32;4])->[i32;4]) -> Block {
    let mut data = input;
    for _ in 0..2 {
        let mut out = [0;16];
        for j in 0..4 {
            let v = line([data[j],data[j+4],data[j+8],data[j+12]]);
            out[j*4..j*4+4].copy_from_slice(&v);
        }
        data = out;
    }
    data
}

fn hadamard(input:Block) -> Block {
    separable(input,|[a,b,c,d]| [a+b+c+d,a+b-c-d,a-b-c+d,a-b+c-d])
}

fn forward(input:Block) -> Block {
    // DCT-II basis with 8 fractional bits per pass, rounded once.
    separable(input,|[a,b,c,d]| [
        (a+b+c+d)*256,
        (a-d)*334+(b-c)*139,
        (a-b-c+d)*256,
        (a-d)*139-(b-c)*334,
    ]).map(|x| (x+65536)>>17)
}

fn inverse(input:Block) -> Block {
    // The two products in each odd-frequency sum round separately.
    let cos = |v:i32| (v*85627)>>16;
    let sin = |v:i32| (v*35468)>>16;
    separable(input,|[a,b,c,d]| {
        let x = cos(b)+sin(d);
        let y = sin(b)-cos(d);
        [a+c+x,a-c+y,a-c-y,a+c-x]
    }).map(|v| (v+4)>>3)
}

pub(super) const SCAN:[usize;16] = [0,1,4,8,5,2,3,6,9,12,13,10,7,11,14,15];

fn quant(data:&mut Block,out:&mut [i16;16],dc:i32,ac:i32,inter:bool) {
    let mut tail = true;
    for (k,&idx) in SCAN.iter().enumerate().rev() {
        let step = if idx==0 { dc } else { ac };
        let v = data[idx];
        // A final small AC costs an entire zero run and a sign.
        let bias = if idx==0 { 50 } else if tail && k>2 { if inter { 15 } else { 26 } }
                   else if inter { 34 } else { 44 };
        let level = v.signum()*((v.abs()+step*bias/100)/step);
        tail &= level==0;
        data[idx] = step*level;
        out[k] = level as i16;
    }
}

/// Convert the 24 spatial residual blocks to scanned tokens and back.
/// Slot 0 precedes the sixteen luma and eight chroma blocks in the stream.
pub(super) fn code(residual:&mut [Block;24],index:usize,split:bool,inter:bool) -> Levels {
    let (dc,ac) = (DC[index],AC[index]);
    let mut levels = [[0;16];25];
    let mut second = [0;16];
    for (i,b) in residual.iter_mut().enumerate() {
        *b = forward(*b);
        if i<16 && !split {
            second[i] = b[0];
            b[0] = 0;
        }
        quant(b,&mut levels[i+1],if i<16 { dc } else { dc.min(132) },ac,inter);
    }
    if !split {
        let mut high = hadamard(second).map(|v| (v+1)>>1);
        quant(&mut high,&mut levels[0],dc*2,(ac*155/100).max(8),inter);
        for (b,x) in residual.iter_mut().zip(hadamard(high)) { b[0] = (x+3)>>3; }
    }
    for b in residual { *b = inverse(*b); }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_frequencies() {
        assert_eq!(forward([17;16])[0],136);
        assert_eq!(inverse(forward([-51;16])),[-51;16]);
        let wave = std::array::from_fn(|i| [30,-30,-30,30][i%4]);
        let spectrum = forward(wave);
        assert_eq!(spectrum[2],240);
        assert_eq!(inverse(spectrum),wave);
        let v = std::array::from_fn(|i| i as i32-8);
        assert_eq!(hadamard(hadamard(v)),v.map(|a| a*16));
    }
}
