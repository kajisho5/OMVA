//! P. Heckbert, Color Image Quantization for Frame Buffer Display,
//! https://www.cs.cmu.edu/~ph/ciq.ps.gz, pp. 4–6. Split by variance,
//! then move representatives to centroids of nearest-colour regions.
use std::collections::BTreeMap;
use std::ops::Range;

type Rgb=[u8;3];

#[derive(Clone,Copy)]
struct Point {
    rgb:Rgb,
    count:u64,
}

#[derive(Default,Clone,Copy)]
struct Total {
    count:u64,
    sum:[u64;3],
    squares:[u64;3],
}

impl Total {
    fn add(&mut self,p:Point) {
        self.count+=p.count;
        for (k,v) in p.rgb.map(u64::from).into_iter().enumerate() {
            self.sum[k]+=v*p.count;
            self.squares[k]+=v*v*p.count;
        }
    }

    fn mean(self) -> Rgb {
        self.sum.map(|v|((v+self.count/2)/self.count) as u8)
    }

    fn error(self) -> [u64;3] {
        let color=self.mean();
        std::array::from_fn(|k| {
            let v=u64::from(color[k]);
            self.squares[k]+self.count*v*v-2*v*self.sum[k]
        })
    }

    fn without(self,part:Total) -> Total {
        Total { count:self.count-part.count,
            sum:std::array::from_fn(|k|self.sum[k]-part.sum[k]),
            squares:std::array::from_fn(|k|self.squares[k]-part.squares[k]) }
    }
}

// Use full precision on small palettes and gradients. If there are
// many different colours, bound storage by a 5:5:5 histogram whose
// occupied cells keep the actual mean, not the geometric centre.
fn histogram(data:&[u8]) -> (Vec<Point>,bool) {
    let mut counts=BTreeMap::new();
    for &[r,g,b,a] in data.as_chunks::<4>().0 {
        if a==0 { continue; }
        *counts.entry([r,g,b]).or_insert(0u64)+=1;
        if counts.len()>16384 {
            let mut bins=vec![Total::default();32768];
            for &[r,g,b,a] in data.as_chunks::<4>().0 {
                if a==0 { continue; }
                let index=(usize::from(r>>3)<<10)|(usize::from(g>>3)<<5)|usize::from(b>>3);
                bins[index].add(Point { rgb:[r,g,b],count:1 });
            }
            return (bins.into_iter().filter(|t|t.count!=0)
                .map(|t|Point {rgb:t.mean(),count:t.count}).collect(),false);
        }
    }
    (counts.into_iter().map(|(rgb,count)|Point {rgb,count}).collect(),true)
}

struct Cluster {
    range:Range<usize>,
    total:Total,
    loss:u64,
    axis:usize,
}

impl Cluster {
    fn new(range:Range<usize>,total:Total) -> Self {
        let error=total.error();
        let axis=if error[0]>=error[1] && error[0]>=error[2] {0}
            else if error[1]>=error[2] {1} else {2};
        Self { range,total,loss:error.iter().sum(),axis }
    }

    fn split(self,points:&mut [Point]) -> [Self;2] {
        let part=&mut points[self.range.clone()];
        let k=self.axis;
        part.sort_unstable_by_key(|p|(p.rgb[k],p.rgb));
        let mut left=Total::default();
        let (mut best,mut cut,mut prefix)=(u64::MAX,0,Total::default());
        for (i,pair) in part.windows(2).enumerate() {
            left.add(pair[0]);
            if pair[0].rgb[k]==pair[1].rgb[k] { continue; }
            let right=self.total.without(left);
            let loss=left.error().iter().sum::<u64>()+right.error().iter().sum::<u64>();
            if loss<best { (best,cut,prefix)=(loss,self.range.start+i+1,left); }
        }
        // A positive-variance axis has at least two distinct values.
        [Self::new(self.range.start..cut,prefix),Self::new(cut..self.range.end,self.total.without(prefix))]
    }
}

// A balanced spatial search keeps exact nearest-colour decisions
// practical even for the error-adjusted values introduced by dithering.
#[derive(Clone,Copy)]
struct Node {
    color:Rgb,
    axis:usize,
}

fn build(nodes:&mut [Node],axis:usize) {
    if nodes.is_empty() { return; }
    let middle=nodes.len()/2;
    let (a,p,b)=nodes.select_nth_unstable_by_key(middle,|n|(n.color[axis],n.color));
    p.axis=axis;
    build(a,(axis+1)%3);
    build(b,(axis+1)%3);
}

fn nearest(nodes:&[Node],rgb:Rgb,base:usize,best:&mut (u32,usize)) {
    if nodes.is_empty() { return; }
    let i=nodes.len()/2;
    let p=nodes[i];
    let mut d=0;
    for (a,b) in rgb.into_iter().zip(p.color) {
        let v=u32::from(a.abs_diff(b));
        d+=v*v;
    }
    if d<best.0 { *best=(d,base+i); }
    if best.0==0 { return; }
    let k=p.axis;
    let v=u32::from(rgb[k].abs_diff(p.color[k]));
    let left=(&nodes[..i],base);
    let right=(&nodes[i+1..],base+i+1);
    let (first,last)=if rgb[k]<p.color[k] {(left,right)} else {(right,left)};
    nearest(first.0,rgb,first.1,best);
    if v*v<best.0 { nearest(last.0,rgb,last.1,best); }
}

fn index(table:&[Node],rgb:Rgb) -> usize {
    let mut best=(u32::MAX,0);
    nearest(table,rgb,0,&mut best);
    best.1
}

fn palette(mut points:Vec<Point>,limit:usize) -> Vec<Node> {
    let mut total=Total::default();
    for &p in &points { total.add(p); }
    let mut clusters=vec![Cluster::new(0..points.len(),total)];
    while clusters.len()<limit {
        let Some((i,c))=clusters.iter().enumerate().max_by_key(|(_,c)|c.loss) else { break; };
        if c.loss==0 { break; }
        let pair=clusters.swap_remove(i).split(&mut points);
        clusters.extend(pair);
    }
    let mut table:Vec<_>=clusters.iter().map(|c|Node {color:c.total.mean(),axis:0}).collect();
    build(&mut table,0);
    for _ in 0..4 {
        let mut regions=vec![Total::default();table.len()];
        for &p in &points { regions[index(&table,p.rgb)].add(p); }
        let mut changed=false;
        for (node,region) in table.iter_mut().zip(regions) {
            if region.count!=0 {
                let mean=region.mean();
                changed|=mean!=node.color;
                node.color=mean;
            }
        }
        if !changed { break; }
        build(&mut table,0);
    }
    table
}

// Original Floyd–Steinberg coefficients, Fig. 1 (left) of Ostromoukhov:
// https://perso.liris.cnrs.fr/victor.ostromoukhov/publications/pdf/SIGGRAPH01_varcoeffED.pdf
// Each accumulated error has denominator 16. A skipped pixel neither
// absorbs a colour nor forwards its error through a transparency hole.
fn diffuse(data:&mut [u8],width:usize,table:&[Node]) {
    let mut here=vec![[0i32;3];width+2];
    let mut below=here.clone();
    for row in data.chunks_exact_mut(width*4) {
        for (x,p) in row.chunks_exact_mut(4).enumerate() {
            if p[3]==0 { continue; }
            let at=x+1;
            let rgb=std::array::from_fn(|k| {
                let v=16*i32::from(p[k])+here[at][k];
                ((v+8).div_euclid(16)).clamp(0,255) as u8
            });
            let chosen=table[index(table,rgb)].color;
            for k in 0..3 {
                let d=i32::from(rgb[k])-i32::from(chosen[k]);
                here[at+1][k]+=7*d;
                below[at-1][k]+=3*d;
                below[at][k]+=5*d;
                below[at+1][k]+=d;
            }
            p[..3].copy_from_slice(&chosen);
        }
        std::mem::swap(&mut here,&mut below);
        below.fill([0;3]);
    }
}

pub(super) fn reduce(data:&mut [u8],width:usize,dither:bool) -> bool {
    let transparent=data.chunks_exact(4).any(|p|p[3]==0);
    let limit=256-usize::from(transparent);
    let (points,exact)=histogram(data);
    if exact && points.len()<=limit { return false; }
    let table=palette(points,limit);
    if dither {
        diffuse(data,width,&table);
    } else {
        for p in data.chunks_exact_mut(4) {
            if p[3]!=0 {
                let i=index(&table,[p[0],p[1],p[2]]);
                p[..3].copy_from_slice(&table[i].color);
            }
        }
    }
    true
}

pub(super) fn fits(data:&[u8],limit:usize) -> bool {
    let mut seen=std::collections::BTreeSet::new();
    for &[r,g,b,a] in data.as_chunks::<4>().0 {
        if a!=0 && seen.insert([r,g,b]) && seen.len()>limit { return false; }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_and_white_diffusion() {
        let mut table=[Node { color:[0;3],axis:0 },Node { color:[255;3],axis:0 }];
        build(&mut table,0);
        // The 112 error sends 49 to its right. For the first pixel
        // below, (5*112 - 3*116)/16 raises 116 to 129.
        let mut pixels:Vec<u8>=[112,90,100,116,205,80].into_iter().flat_map(|v|[v,v,v,255]).collect();
        diffuse(&mut pixels,3,&table);
        assert_eq!(pixels.iter().copied().step_by(4).collect::<Vec<_>>(),[0,255,0,255,255,0]);
    }
}
