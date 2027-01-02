//! Intra prediction (§8.5.1). The corner has index zero. Positive
//! indices run right along the top, negative indices down the left.
use super::tile::{Pixel,Plane};

fn diagonal(edge: &[i32;97], mode: usize, x: i32, y: i32, n: i32) -> i32 {
    let at = |i:i32| edge[(32+i.clamp(-n,2*n)) as usize];
    let quarter = |i| (at(i-1)+2*at(i)+at(i+1)+2) >> 2;
    let half = |i| (at(i)+at(i+1)+1) >> 1;
    match mode {
        3 => if x+y+2 == 2*n { at(2*n) } else { quarter(x+y+2) },
        4 => quarter(x-y),
        5 => match 2*x-y {
            d if d < 0 => quarter(d+1),
            d if d&1 == 0 => half(d/2),
            d => quarter(d/2+1),
        },
        6 => match 2*y-x {
            d if d < 0 => quarter(-d-1),
            d if d&1 == 0 => half(-d/2-1),
            d => quarter(-d/2-1),
        },
        7 => if x&1 == 0 { half(-y-x/2-2) } else { quarter(-y-x/2-2) },
        _ => if y&1 == 0 { half(x+y/2+1) } else { quarter(x+y/2+2) },
    }
}

impl<T: Pixel> Plane<T> {
    pub(super) fn predict(&mut self, (x,y): (usize,usize), n: usize, mode: usize, left: bool, right: bool) {
        let mid = 1 << (self.depth-1);
        let mut edge = [mid-1;97];
        let mut sum = 0;
        for i in 0..n {
            edge[31-i] = if left { self.data[(y+i).min(self.height-1)*self.stride+x-1].get() } else { mid+1 };
            if left { sum += edge[31-i]; }
        }
        if y != 0 {
            let row = &self.data[(y-1)*self.stride..];
            edge[32] = if left { row[x-1].get() } else { mid+1 };
            for i in 0..2*n {
                let k = if n == 4 && right { i } else { i.min(n-1) };
                edge[33+i] = row[(x+k).min(self.width-1)].get();
                if i < n { sum += edge[33+i]; }
            }
        }
        let count = (left as i32+(y != 0) as i32)*n as i32;
        let dc = if count == 0 { mid } else { (sum+count/2)/count };
        for i in 0..n {
            let start = (y+i)*self.stride+x;
            if mode == 0 || mode == 2 {
                let v = if mode == 0 { dc } else { edge[31-i] };
                self.data[start..start+n].fill(T::put(v));
                continue;
            }
            for j in 0..n {
                self.data[start+j] = T::put(match mode {
                    1 => edge[33+j],
                    9 => (edge[33+j]+edge[31-i]-edge[32]).clamp(0,2*mid-1),
                    _ => diagonal(&edge,mode,j as i32,i as i32,n as i32),
                });
            }
        }
    }
}

#[test]
fn edges_and_directions() {
    let mut p = Plane::new(16,16,8);
    p.data.resize(p.stride*16,0);
    p.predict((0,0),4,0,false,false);
    assert_eq!(p.data[..4],[128;4]);
    for i in 0..=8 { p.data[3*p.stride+3+i] = 80+i as u16*4; }
    for i in 1..=4 { p.data[(3+i)*p.stride+3] = 80-i as u16*4; }
    for (mode,expected) in [
        [80;4],[84,88,92,96],[76;4],[88,92,96,100],[80,84,88,92],
        [82,86,90,94],[78,80,84,88],[74,72,70,68],[86,90,94,98],[80,84,88,92],
    ].into_iter().enumerate() {
        p.predict((4,4),4,mode,true,true);
        let k = 4*p.stride+4;
        assert_eq!(p.data[k..k+4],expected,"mode {mode}");
        if mode == 3 { assert_eq!(p.data[k+3*p.stride+3],112); }
        if mode == 5 { assert_eq!(p.data[k+3*p.stride],72); }
    }
}
