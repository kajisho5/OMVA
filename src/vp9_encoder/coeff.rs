use super::{tables::*, Writer};

fn pareto(prob: u8, node: usize) -> u8 {
    let x = (prob as usize - 1) / 2;
    let first = PARETO_TABLE[x][node-2];
    if prob & 1 != 0 { first } else {
        ((u16::from(first) + u16::from(PARETO_TABLE[x+1][node-2])) >> 1) as u8
    }
}

fn token(out: &mut Writer, v: i32, depth: usize, p: [u8;3]) -> u8 {
    let mag = v.unsigned_abs();
    let t = EXTRA_BITS.partition_point(|a| u32::from(a[2]) <= mag) - 1;
    let mut node = 0;
    loop {
        // Smallest token in each right subtree, in token_tree node order.
        let one = t >= [1,2,5,3,4,7,6,9,8,10][node];
        let prob = match node { 0 => p[1], 1 => p[2], _ => pareto(p[2],node) };
        out.bit(prob,one);
        let next = TOKEN_TREE[node*2 + one as usize];
        if next <= 0 {
            debug_assert_eq!(t, (-next) as usize);
            break;
        }
        node = next as usize / 2;
    }
    if t != 0 {
        let [cat,bits,start] = EXTRA_BITS[t];
        let extra = mag - u32::from(start);
        if cat == 6 {
            for i in (14..depth+6).rev() { out.bit(255,extra >> i & 1 != 0); }
        }
        for (i,&prob) in CAT_PROBS[cat as usize][..bits as usize].iter().enumerate() {
            out.bit(prob,extra >> (bits as usize-1-i) & 1 != 0);
        }
        out.bit(128,v < 0);
    }
    ENERGY_CLASS[t]
}

pub(super) fn write(out: &mut Writer, q: &[i32;16], p: usize, depth: usize, dc: usize) -> u8 {
    let end = DEFAULT_SCAN_4X4.iter().rposition(|&i| q[i as usize] != 0).map_or(0, |k| k+1);
    let mut energy = [0u8;16];
    let mut check_end = true;
    for (c,&pos) in DEFAULT_SCAN_4X4.iter().enumerate() {
        let i = pos as usize;
        let ctx = if i == 0 { dc }
            else if i < 4 { energy[i-1] as usize }
            else if i % 4 == 0 { energy[i-4] as usize }
            else { (energy[i-4] + energy[i-1]).div_ceil(2) as usize };
        let prob = COEF[p][COEFBAND_4X4[c] as usize][ctx];
        if check_end {
            out.bit(prob[0], c < end);
            if c == end { break; }
        }
        energy[i] = token(out,q[i],depth,prob);
        check_end = q[i] != 0;
    }
    (end != 0) as u8
}

pub(super) fn quantized(out:&mut Writer,q:&[i32],plane:usize,depth:usize,dc:usize,mode:usize,inter:bool)->u8 {
    use super::lossy_tables as lt;
    let (scan,band,n):(&[u8],&[u8],usize)=if q.len()==16 {
        (&DEFAULT_SCAN_4X4,&COEFBAND_4X4,4)
    } else {
        ([&lt::SCAN,&lt::ROW,&lt::COL][mode],&lt::BAND,8)
    };
    let table=&lt::COEF[n/8][plane.min(1)][inter as usize];
    let end=scan.iter().rposition(|&i| q[i as usize]!=0).map_or(0,|i| i+1);
    let mut energy=[0u8;64];
    let mut check_end=true;
    for (c,&pos) in scan.iter().enumerate() {
        let i=pos as usize;
        let ctx=if i==0 {dc}
            else if i<n || (mode==1 && !i.is_multiple_of(n)) {energy[i-1] as usize}
            else if i.is_multiple_of(n) || mode==2 {energy[i-n] as usize}
            else {(energy[i-n]+energy[i-1]).div_ceil(2) as usize};
        let p=table[band[c] as usize][ctx];
        if check_end {
            out.bit(p[0],c<end);
            if c==end {break;}
        }
        energy[i]=token(out,q[i],depth,p);
        check_end=q[i]!=0;
    }
    (end!=0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_probabilities() {
        assert_eq!(pareto(1,2),3);
        assert_eq!(pareto(2,2),6);
        assert_eq!(pareto(3,2),9);
        for band in &COEF {
            for (i,contexts) in band.iter().enumerate() {
                for (j,p) in contexts.iter().enumerate() {
                    if i != 0 || j < 3 { assert!(!p.contains(&0)); }
                }
            }
        }
    }

    #[test]
    fn categories() {
        for (v,e) in [(0,0),(1,1),(2,2),(3,3),(4,3),(5,4),(7,4),(11,5),(19,5),(35,5),(67,5),(16380,5)] {
            assert_eq!(token(&mut Writer::new(), -v, 12, [1,2,3]),e);
        }
    }
}
