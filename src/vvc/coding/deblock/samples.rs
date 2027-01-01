//! Edge decisions and sample filtering (§8.8.3.6).

// Table 43
const BETA: [i32;64] = [
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,6,
    7,8,9,10,11,12,13,14,15,16,17,18,20,22,24,26,28,
    30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,
    64,66,68,70,72,74,76,78,80,82,84,86,88,
];
const TC: [i32;66] = [
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    0,3,4,4,4,4,5,5,5,5,7,7,8,9,10,10,11,
    13,14,15,17,19,21,24,25,29,33,36,41,45,51,57,64,71,
    80,89,100,112,125,141,157,177,198,222,250,280,314,352,395,
];

type Side = [i32;8];

pub(super) struct Filter {
    pub lengths: [usize;2], pub qp: i32, pub strength: i32, pub offset: [i32;2],
    pub depth: u32, pub palette: [bool;2], pub chroma: bool,
}

fn curve(p: Side) -> i32 { (p[2]-2*p[1]+p[0]).abs() }

fn strong(lines: &[[Side;2];2], lengths: [usize;2], beta: i32, tc: i32) -> bool {
    let long = lengths.iter().any(|&n| n > 3);
    let s1 = if long { 3*beta>>5 } else { beta>>3 };
    let s2 = if long { beta>>4 } else { beta>>2 };
    lines.iter().all(|pair| {
        let mut flat = 0;
        let mut d = 0;
        for (&p,n) in pair.iter().zip(lengths) {
            let mut s = (p[3]-p[0]).abs();
            let mut c = curve(p);
            if n > 3 {
                c = (c+(p[5]-2*p[4]+p[3]).abs()+1)>>1;
                if n == 7 { s += (p[7]-p[6]-p[5]+p[4]).abs(); }
                s = (s+(p[3]-p[n]).abs()+1)>>1;
            }
            flat += s;
            d += c;
        }
        2*d < s2 && flat < s1 && (pair[0][0]-pair[1][0]).abs() < (5*tc+1)>>1
    })
}

fn middle([p,q]: [Side;2], lengths: [usize;2]) -> i32 {
    let sum = |n:usize| p[..n].iter().sum::<i32>()+q[..n].iter().sum::<i32>();
    let uneven = |a:Side,b:Side| 2*(a[2]+a[1]+a[0]+b[0])+a[0]+a[1]+b[1..7].iter().sum::<i32>();
    let v = match lengths {
        [5,5] => sum(5)+sum(3),
        [7,7] => sum(7)+sum(1),
        [7,5] | [5,7] => sum(6)+sum(2),
        [7,3] => uneven(q,p),
        [3,7] => uneven(p,q),
        _ => 2*sum(4),
    };
    (v+8)>>4
}

fn long(p: Side, n: usize, mid: i32, tc: i32) -> Side {
    let end = (p[n]+p[n-1]+1)>>1;
    let weight: &[i32] = match n {
        7 => &[59,50,41,32,23,14,5], 5 => &[58,45,32,19,6], _ => &[53,32,11],
    };
    let mut result = p;
    for (i,&f) in weight.iter().enumerate() {
        let t = if n == 3 { [6,4,2][i] } else { [6,5,4,3,2,1,1][i] };
        let limit = tc*t>>1;
        result[i] = ((mid*f+end*(64-f)+32)>>6).clamp(p[i]-limit,p[i]+limit);
    }
    result
}

fn short(p: Side, q: Side, chroma: bool, tc: i32) -> Side {
    let v = if chroma {
        [p[3]+p[2]+p[1]+2*p[0]+q[0]+q[1]+q[2],
         2*p[3]+p[2]+2*p[1]+p[0]+q[0]+q[1],3*p[3]+2*p[2]+p[1]+p[0]+q[0]]
    } else {
        [p[2]+2*p[1]+2*p[0]+2*q[0]+q[1],
         2*(p[2]+p[1]+p[0]+q[0]),2*p[3]+3*p[2]+p[1]+p[0]+q[0]]
    };
    let mut result = p;
    for i in 0..3 {
        let limit = if chroma { tc } else { tc*(3-i as i32) };
        result[i] = ((v[i]+4)>>3).clamp(p[i]-limit,p[i]+limit);
    }
    result
}

fn weak(p: Side, delta: i32, tc: i32) -> Side {
    let mut v = p;
    v[0] += delta;
    v[1] += ((((p[2]+p[0]+1)>>1)-p[1]+delta)>>1).clamp(-(tc>>1),tc>>1);
    v
}

impl Filter {
    pub fn apply(&self, dst: &mut [u16], start: usize, step: usize, along: usize, count: usize, ladf: &[(u32,i32)]) {
        let mut lines = [[[0;8];2];4];
        for (k,line) in lines.iter_mut().enumerate().take(count) {
            let at = start+k*along;
            for i in 0..2 {
                for j in 0..=self.lengths[i].max(if self.chroma { 1 } else { 2 }) {
                    let pos = if i == 0 { at-step*(j+1) } else { at+step*j };
                    line[i][j] = dst[pos] as i32;
                }
            }
            if self.chroma && self.lengths[0] == 1 {
                line[0][2] = line[0][1];
                line[0][3] = line[0][1];
            }
        }
        let corners = [lines[0],lines[count-1]];
        let mut q = self.qp;
        if !self.chroma && !ladf.is_empty() {
            let level = corners.iter().flatten().map(|v| v[0] as u32).sum::<u32>()>>2;
            q += ladf.iter().rev().find(|&&(v,_)| level > v).unwrap_or(&ladf[0]).1;
        }
        let beta = BETA[(q+self.offset[0]).clamp(0,63) as usize]<<(self.depth-8);
        let t = TC[(q+2*(self.strength-1)+self.offset[1]).clamp(0,65) as usize];
        let tc = ((t<<(self.depth-8))+2)>>2;
        if tc == 0 { return; }
        let len = self.lengths;
        let large = len.iter().any(|&n| n > 3) && strong(&corners,len,beta,tc);
        let full = large || len[1] >= 3 && (self.chroma || len[0] >= 3) && strong(&corners,[3,3],beta,tc);
        let n = if large || full && self.chroma { len }
            else if full { [3,3] }
            else if self.chroma { [1,1] }
            else {
                let d = [0,1].map(|i| curve(corners[0][i])+curve(corners[1][i]));
                if d[0]+d[1] >= beta { return; }
                d.map(|v| 1+(!len.contains(&1) && v < (beta+(beta>>1))>>3) as usize)
            };
        for (k,pair) in lines.into_iter().enumerate().take(count) {
            let [p,q] = pair;
            let result = if large {
                let mid = middle(pair,len);
                [long(p,len[0],mid,tc),long(q,len[1],mid,tc)]
            } else if full { [short(p,q,self.chroma,tc),short(q,p,self.chroma,tc)] }
            else {
                let d = if self.chroma { (4*(q[0]-p[0])+p[1]-q[1]+4)>>3 }
                    else { (9*(q[0]-p[0])-3*(q[1]-p[1])+8)>>4 };
                if !self.chroma && d.abs() >= tc*10 { continue; }
                let d = d.clamp(-tc,tc);
                [weak(p,d,tc),weak(q,-d,tc)]
            };
            let at = start+k*along;
            for i in 0..2 {
                if self.palette[i] { continue; }
                for j in 0..n[i] {
                    let pos = if i == 0 { at-step*(j+1) } else { at+step*j };
                    dst[pos] = result[i][j].clamp(0,(1<<self.depth)-1) as u16;
                }
            }
        }
    }
}

#[test]
fn constant_edges_and_unequal_lengths() {
    assert_eq!((BETA[16],BETA[63],TC[18],TC[65]),(6,88,3,395));
    for n in [[7,3],[3,7],[5,3],[3,5],[7,5],[5,7],[5,5],[7,7]] {
        assert_eq!(middle([[777;8];2],n),777);
        let v = middle([[210;8],[310;8]],n);
        assert_eq!(middle([[310;8],[210;8]],[n[1],n[0]]),v);
    }
    let f = Filter { lengths:[3,3],qp:42,strength:2,offset:[0;2],depth:10,palette:[true,false],chroma:false };
    let mut data = [100;32];
    for line in data.chunks_exact_mut(8) { line[4..].fill(108); }
    f.apply(&mut data,4,1,8,4,&[]);
    assert_eq!(&data[..8],&[100,100,100,100,105,106,107,108]);
}
