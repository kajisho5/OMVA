//! H.265 §§7.3.8.11, 9.3.3.11 and 9.3.4.2.3–7. Intra, diagonal
//! scan, shared or position-dependent significance, no hidden signs.
use super::{Cabac,State};

#[derive(Clone)]
pub(super) struct Contexts {
    pub skip: [State;3], pub pred: State,
    pub bypass: State, pub part: State, pub mode: State, pub chroma: State,
    pub cbf: [State;2],
    last: [[State;18];2], group: [State;4], significant: [State;2],
    position: Option<[State;42]>,
    greater_one: [State;24], greater_two: [State;6],
}

impl Contexts {
    pub fn new(inter: bool) -> Self {
        Self::init(usize::from(inter),26,false)
    }

    pub fn init(kind: usize, qp: i32, quantized: bool) -> Self {
        use super::quant_tables::*;
        let s=|v| State::new(v,qp);
        Self {
            skip:[197,185,201].map(s),pred:s([149,149,134][kind]),bypass:s(154),
            part:s([184,154,154][kind]),mode:s([184,154,183][kind]),chroma:s([63,152,152][kind]),
            cbf:[[141,94],[111,149],[111,149]][kind].map(s),
            last:[LAST[kind].map(s);2],group:GROUP[kind].map(s),
            significant:if kind==0 { [141,111].map(s) } else { [140,140].map(s) },
            position:quantized.then(|| SIG[kind].map(s)),
            greater_one:ONE[kind].map(s),greater_two:TWO[kind].map(s),
        }
    }
}

const fn scan<const N: usize>(side: usize) -> [usize;N] {
    let mut order = [0;N];
    let mut i = 0;
    let mut d: usize = 0;
    while d < 2*side-1 {
        let mut x = d.saturating_sub(side-1);
        while x <= d && x < side {
            order[i] = (d-x)*side+x;
            i += 1;
            x += 1;
        }
        d += 1;
    }
    order
}

const LOCAL: [usize;16] = scan(4);
const SMALL: [usize;16] = scan(4);
const LARGE: [usize;64] = scan(8);

// H.265 (9-42) through (9-55), diagonal scan, transform sizes 8 to 32.
fn significance(size: usize, chroma: bool, g: usize, j: usize, right: bool, below: bool) -> usize {
    let base=if chroma {27} else {0};
    if g==0 && j==0 { return base; }
    let (x,y)=(j%4,j/4);
    let local=match (right,below) {
        (false,false) => if x+y==0 {2} else {usize::from(x+y<3)},
        (true,false) => 2usize.saturating_sub(y),
        (false,true) => 2usize.saturating_sub(x),
        (true,true) => 2,
    };
    let offset=if size==8 {9} else if chroma {12} else {21};
    base+offset+local+3*usize::from(!chroma && g!=0)
}

fn prefix(c: &mut Cabac, ctx: &mut [State;18], n: u32, log: u32, chroma: bool) -> u32 {
    let bits = if n < 4 { 0 } else { n.ilog2()-1 };
    let v = 2*bits+(n>>bits);
    let (start,shift) = if chroma { (15,log-2) } else { (3*(log-2)+((log-1)>>2),(log+1)>>2) };
    for j in 0..(v+1).min(2*log-1) {
        c.decision(&mut ctx[(start+(j>>shift)) as usize],j < v);
    }
    bits
}

fn remainder(c: &mut Cabac, v: u32, rice: u32) {
    let q = v>>rice;
    for _ in 0..q.min(4) { c.bypass(true); }
    if q < 4 {
        c.bypass(false);
        c.fixed(rice,v);
    } else {
        let mut suffix = v-(4<<rice);
        let mut k = rice+1;
        while suffix >= 1<<k {
            c.bypass(true);
            suffix -= 1<<k;
            k += 1;
        }
        c.bypass(false);
        c.fixed(k,suffix);
    }
}

impl Contexts {
    fn levels(&mut self, c: &mut Cabac, values: &[i32], set: usize, chroma: usize) -> bool {
        let mut ctx = 1;
        let mut first = None;
        for (j,v) in values.iter().take(8).enumerate() {
            let large = v.unsigned_abs() > 1;
            c.decision(&mut self.greater_one[chroma*16+set*4+ctx],large);
            if large { first.get_or_insert(j); ctx = 0; }
            else if ctx > 0 { ctx = (ctx+1).min(3); }
        }
        if let Some(j) = first { c.decision(&mut self.greater_two[chroma*4+set],values[j].unsigned_abs() > 2); }
        for &v in values { c.bypass(v < 0); }
        let mut rice = 0;
        for (i,v) in values.iter().enumerate() {
            let a = v.unsigned_abs();
            let base = if i >= 8 { 1 } else if Some(i) == first { 3 } else { 2 };
            if a >= base {
                remainder(c,a-base,rice);
                if rice < 4 && a > 3<<rice { rice += 1; }
            }
        }
        first.is_some()
    }

    pub fn block(&mut self, c: &mut Cabac, data: &[i32], size: usize, chroma: bool) {
        let groups = match size { 32 => &LARGE[..], 16 => &SMALL[..], 8 => &scan::<4>(2)[..], _ => unreachable!() };
        let width = size/4;
        let k = chroma as usize;
        let mut flags = [false;64];
        let mut started = false;
        let mut previous = false;
        for (i,&g) in groups.iter().enumerate().rev() {
            let (x,y) = (g%width*4,g/width*4);
            let offset = y*size+x;
            let at = |j:usize| data[offset+j/4*size+j%4];
            let last = LOCAL.iter().rposition(|&j| at(j) != 0);
            let inner = started && i != 0;
            if inner {
                let neighbour = g%width+1 < width && flags[g+1] || g/width+1 < width && flags[g+width];
                c.decision(&mut self.group[k*2+neighbour as usize],last.is_some());
            }
            if last.is_none() && (!started || inner) { continue; }
            flags[g] = true;
            let mut values = [0;16];
            let mut len = 0;
            let end = if !started {
                started = true;
                let n = last.unwrap();
                let j = LOCAL[n];
                let (u,v) = ((x+j%4) as u32,(y+j/4) as u32);
                let a = prefix(c,&mut self.last[0],u,size.ilog2(),chroma);
                let b = prefix(c,&mut self.last[1],v,size.ilog2(),chroma);
                c.fixed(a,u);
                c.fixed(b,v);
                values[0] = at(j);
                len = 1;
                n
            } else { 16 };
            for &j in LOCAL[..end].iter().rev() {
                let v = at(j);
                if j != 0 || !inner || len > 0 {
                    let state=if let Some(states)=&mut self.position {
                        let right=g%width+1<width && flags[g+1];
                        let below=g/width+1<width && flags[g+width];
                        &mut states[significance(size,chroma,g,j,right,below)]
                    } else { &mut self.significant[k] };
                    c.decision(state,v!=0);
                }
                if v != 0 { values[len] = v; len += 1; }
            }
            if len > 0 {
                let set = 2*(i > 0 && !chroma) as usize+previous as usize;
                previous = self.levels(c,&values[..len],set,k);
            }
        }
    }
}

#[test]
fn intra_contexts_and_diagonal_order() {
    assert_eq!(LOCAL,[0,4,1,8,5,2,12,9,6,3,13,10,7,14,11,15]);
    assert_eq!(LARGE[63],63);
    let mut sorted = LARGE;
    sorted.sort_unstable();
    assert_eq!(sorted,std::array::from_fn(|i| i));
    let ctx = Contexts::new(false);
    // Table 9-4 places the two intra bypass contexts at 126 and 127.
    assert_eq!(ctx.significant,[State::new(141,26),State::new(111,26)]);
}
