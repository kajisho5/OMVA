//! H.265 §§8.6.1–4. The encoder uses the transpose of the specified
//! inverse basis. Reconstruction uses the two separate clipping stages.
use super::quant_tables::HALF;

const fn basis(n: usize, k: usize, i: usize) -> i32 {
    let row=k*(32/n);
    if i<16 { HALF[row][i] } else { HALF[row][31-i]*if row&1==0 {1} else {-1} }
}

fn qp_index(qp: u32, depth: u32, chroma: bool) -> u32 {
    let q=if !chroma || qp<30 { qp }
        else if qp<=43 { [29,30,31,32,33,33,34,34,35,35,36,36,37,37][qp as usize-30] }
        else { qp-6 };
    q+6*(depth-8)
}

// Store one row per input coefficient so that the inner loop updates
// independent output positions. Both directions use the same basis.
const fn matrix<const N:usize>(forward:bool) -> [[i32;N];N] {
    let mut m=[[0;N];N];
    let mut k=0;
    while k<N {
        let mut j=0;
        while j<N {
            m[k][j]=if forward {basis(N,j,k)} else {basis(N,k,j)};
            j+=1;
        }
        k+=1;
    }
    m
}

fn rows<const N:usize>(input:&[i32],out:&mut [i32],shift:u32,forward:bool) {
    let weights=if forward { &const {matrix::<N>(true)} } else { &const {matrix::<N>(false)} };
    let out=&mut out[..N*N];
    for (i,row) in input[..N*N].chunks_exact(N).enumerate() {
        let mut sums=[1i32<<(shift-1);N];
        for (&v,coefficients) in row.iter().zip(weights) {
            if v==0 { continue; }
            // Inputs are residuals or clipped signed 16-bit values.
            // 32 * 32768 * 90 plus the rounding bias fits in i32.
            for (s,&c) in sums.iter_mut().zip(coefficients) {
                *s=s.wrapping_add(v.wrapping_mul(c));
            }
        }
        for (dst,s) in out.chunks_exact_mut(N).zip(sums) {
            dst[i]=(s>>shift).clamp(-32768,32767);
        }
    }
}

fn pass(input:&[i32],out:&mut [i32],n:usize,shift:u32,forward:bool) {
    match n {
        8=>rows::<8>(input,out,shift,forward),
        16=>rows::<16>(input,out,shift,forward),
        _=>rows::<32>(input,out,shift,forward),
    }
}

pub(super) fn encode(diff: &[i32], n: usize, depth: u32, qp: u32, chroma: bool) -> Vec<i32> {
    let index=qp_index(qp,depth,chroma);
    let scale=[26214,23302,20560,18396,16384,14564][index as usize%6];
    let mut tmp=[0;1024];
    let mut coeff=vec![0;n*n];
    pass(diff,&mut tmp,n,n.ilog2()+depth-9,true);
    pass(&tmp,&mut coeff,n,n.ilog2()+6,true);
    let shift=29-depth-n.ilog2()+index/6;
    for v in &mut coeff {
        let level=(v.abs()*scale+((1<<shift)/3))>>shift;
        *v=v.signum()*level.min(32767);
    }
    coeff
}

pub(super) fn decode(coeff: &[i32], n: usize, depth: u32, qp: u32, chroma: bool) -> Vec<i32> {
    let index=qp_index(qp,depth,chroma);
    let scale=[40i64,45,51,57,64,72][index as usize%6]<<(index/6);
    let shift=depth+n.ilog2()-9;
    let mut data=vec![0;n*n];
    for y in 0..n {
        for x in 0..n {
            let v=(i64::from(coeff[y*n+x])*scale+(1<<(shift-1)))>>shift;
            data[x*n+y]=v.clamp(-32768,32767) as i32;
        }
    }
    let mut tmp=[0;1024];
    pass(&data,&mut tmp,n,7,false);
    pass(&tmp,&mut data,n,20-depth,false);
    for y in 0..n { for x in 0..y { data.swap(y*n+x,x*n+y); } }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions() {
        for n in [8,16,32] {
            let input:Vec<i32>=(0..n*n).map(|i| [32767,-32768,0,0,0,1,-11][i%7]).collect();
            for forward in [false,true] {
                let mut result=vec![0;n*n];
                pass(&input,&mut result,n,10,forward);
                for (i,row) in input.chunks_exact(n).enumerate() {
                    for j in 0..n {
                        let mut sum=512;
                        for (k,&v) in row.iter().enumerate() {
                            sum+=v*if forward {basis(n,j,k)} else {basis(n,k,j)};
                        }
                        assert_eq!(result[j*n+i],(sum>>10).clamp(-32768,32767));
                    }
                }
            }
        }
    }

    #[test]
    fn normalization() {
        for n in [8,16,32] {
            for k in 0..n {
                let row: Vec<_>=(0..n).map(|i| basis(n,k,i)).collect();
                assert_eq!(row.iter().sum::<i32>(),if k==0 {64*n as i32} else {0});
                assert!((row.iter().map(|x| x*x).sum::<i32>()-4096*n as i32).abs()<20*n as i32);
            }
            for depth in [8,10] {
                let flat=vec![64;n*n];
                let levels=encode(&flat,n,depth,22,false);
                assert!(levels[1..].iter().all(|&v| v==0));
                assert_eq!(decode(&levels,n,depth,22,false),flat);
            }
        }
    }

    #[test]
    fn chroma_curve() {
        assert_eq!(qp_index(30,8,true),29);
        assert_eq!(qp_index(43,10,true),49);
        assert_eq!(qp_index(51,10,true),57);
        assert_eq!(qp_index(51,10,false),63);
    }
}
