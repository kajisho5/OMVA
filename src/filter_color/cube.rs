//! Adobe Cube LUT specification, sections 5 through 8.
use super::{bad,limit,R};

#[derive(Debug,Clone)]
pub struct Cube {
    n: usize,
    spatial: bool,
    low: [f64;3],
    high: [f64;3],
    entries: Vec<[f64;3]>,
}

fn row(line:&str) -> R<[f64;3]> {
    let mut values = line.split_ascii_whitespace();
    let mut out = [0.0;3];
    for v in &mut out {
        *v = values.next().and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && v.abs()<=1e37)
            .ok_or_else(|| bad("cube requires three finite numbers per row"))?;
    }
    if values.next().is_some() { return Err(bad("cube row has extra fields")); }
    Ok(out)
}

impl Cube {
    pub fn parse(text:&str) -> R<Self> {
        let mut size = None;
        let (mut low,mut high) = (None,None);
        let mut title = false;
        let mut entries = Vec::new();
        for raw in text.split(['\r','\n']) {
            if raw.len()>250 { return Err(bad("cube line exceeds 250 bytes")); }
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') { continue; }
            let (key,tail) = line.split_once(char::is_whitespace).unwrap_or((line,""));
            let tail = tail.trim();
            if entries.is_empty() {
                match key {
                    "TITLE" if !title => {
                        if tail.len()<2 || !tail.starts_with('"') || !tail.ends_with('"') || tail[1..tail.len()-1].contains('"') {
                            return Err(bad("invalid cube title"));
                        }
                        title = true;
                        continue;
                    }
                    "DOMAIN_MIN" if low.is_none() => { low = Some(row(tail)?); continue; }
                    "DOMAIN_MAX" if high.is_none() => { high = Some(row(tail)?); continue; }
                    "LUT_1D_SIZE" | "LUT_3D_SIZE" if size.is_none() => {
                        let spatial = key=="LUT_3D_SIZE";
                        let n = tail.parse::<usize>().map_err(|_| bad("invalid cube dimension"))?;
                        if !(2..=if spatial { 256 } else { 65536 }).contains(&n) {
                            return Err(bad("cube size out of range"));
                        }
                        size = Some((n,spatial));
                        continue;
                    }
                    _ if key.starts_with("LUT_") || key.starts_with("DOMAIN_") || key=="TITLE" =>
                        return Err(limit("duplicate or unsupported cube directive")),
                    _ => (),
                }
            }
            let (n,three) = size.ok_or_else(|| bad("missing cube size before table"))?;
            if entries.len() >= if three { n*n*n } else { n } { return Err(bad("extra cube data")); }
            entries.push(row(line)?);
        }
        let (n,spatial) = size.ok_or_else(|| bad("missing cube size"))?;
        if entries.len()!=if spatial { n*n*n } else { n } { return Err(bad("short cube table")); }
        let low = low.unwrap_or([0.0;3]);
        let high = high.unwrap_or([1.0;3]);
        if (0..3).any(|i| low[i]>=high[i]) { return Err(bad("empty cube input interval")); }
        Ok(Self { n,spatial,low,high,entries })
    }

    pub(super) fn sample(&self, rgb:[f64;3]) -> [f64;3] {
        let p:[f64;3] = std::array::from_fn(|i|
            ((rgb[i]-self.low[i])/(self.high[i]-self.low[i])).clamp(0.0,1.0)*(self.n-1) as f64);
        let cell = p.map(|x| (x as usize).min(self.n-2));
        let t:[f64;3] = std::array::from_fn(|i| p[i]-cell[i] as f64);
        if !self.spatial {
            return std::array::from_fn(|i| {
                let a = self.entries[cell[i]][i];
                (1.0-t[i])*a+t[i]*self.entries[cell[i]+1][i]
            });
        }
        let stride = [1,self.n,self.n*self.n];
        let mut index = cell[0]+cell[1]*stride[1]+cell[2]*stride[2];
        let mut order = [0,1,2];
        order.sort_by(|&a,&b| t[b].total_cmp(&t[a]));
        // Weight vertices directly. Subtracting a large neighbour can erase
        // the selected sample even when its weight is exactly one.
        let [a,b,c] = order.map(|axis| t[axis]);
        let mut value = self.entries[index].map(|x| (1.0-a)*x);
        for (axis,weight) in order.into_iter().zip([a-b,b-c,c]) {
            index += stride[axis];
            for (v,x) in value.iter_mut().zip(self.entries[index]) {
                *v += weight*x;
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cube_limits() {
        let table = "LUT_1D_SIZE 2\n-1e37 0 0\n1e37 1 1";
        assert!(Cube::parse(&format!("#{}\n{table}", "a".repeat(249))).is_ok());
        assert!(Cube::parse(&format!("#{}\n{table}", "a".repeat(250))).is_err());
        assert!(Cube::parse(&table.replace("1e37","1.01e37")).is_err());
    }

    #[test]
    fn exact_samples_ignore_large_neighbours() {
        let one = Cube::parse("LUT_1D_SIZE 2\n1e30 0 0\n1 1 1").unwrap();
        assert_eq!(one.sample([1.0;3]),[1.0;3]);
        let three = Cube::parse(&format!("LUT_3D_SIZE 2\n{}1 1 1","1e30 0 0\n".repeat(7))).unwrap();
        assert_eq!(three.sample([1.0;3]),[1.0;3]);
    }

    #[test]
    fn domain_and_tetrahedron() {
        let one = Cube::parse("LUT_1D_SIZE 2\rDOMAIN_MAX 2 1 1\r0 1 0\r1 0 1").unwrap();
        assert_eq!(one.sample([1.0,0.25,0.5]),[0.5,0.75,0.5]);
        let lut = Cube::parse("LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 0\n1 0 0\n0 1 0\n1 1 1").unwrap();
        assert_eq!(lut.sample([0.75,0.25,0.5]),[0.75,0.25,0.25]);
    }
    #[test]
    fn reject_incomplete_or_unbounded() {
        for s in ["","LUT_3D_SIZE 256","LUT_1D_SIZE 2\nNaN 0 0\n0 0 0",
            "LUT_1D_SIZE 2\nDOMAIN_MAX 0 0 0\n0 0 0\n1 1 1","LUT_3D_SIZE 99999999999"] {
            assert!(Cube::parse(s).is_err());
        }
    }
}
