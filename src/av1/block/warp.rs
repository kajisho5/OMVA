//! Local least-squares fit, shear reduction and warped prediction (§7.11.3.5–8).
use super::*;
use filters::{DIV_LUT,WARPED_FILTERS};
use predict::Region;

fn rounded(x: i64, shift: u32) -> i64 {
    x.signum()*((x.abs()+((1i64 << shift) >> 1)) >> shift)
}

fn divisor(d: i64) -> (i64,u32) {
    let n = d.unsigned_abs().ilog2();
    let e = d.abs()-(1i64 << n);
    let f = if n > 8 { rounded(e,n-8) } else { e << (8-n) };
    (d.signum()*DIV_LUT[f as usize] as i64,n+14)
}

pub(super) fn local(b: &Block) -> Option<[i32;6]> {
    let (x,y) = ((b.x+b.w()/2-1) as i64,(b.y+b.h()/2-1) as i64);
    let [vy,vx] = b.mv[0].map(i64::from);
    let mut a = [0;3];
    let mut u = [0;2];
    let mut v = [0;2];
    let product = |m: i64,n: i64| ((m*n) >> 2)+m+n;
    for s in &b.samples {
        let [sy,sx,ty,tx] = s.map(i64::from);
        let (dx,dy) = (tx-8*x-vx,ty-8*y-vy);
        let (sx,sy) = (sx-8*x,sy-8*y);
        if (dx-sx).abs() >= 256 || (dy-sy).abs() >= 256 { continue; }
        a[0] += product(sx,sx)+8;
        a[1] += product(sx,sy)+4;
        a[2] += product(sy,sy)+8;
        u[0] += product(sx,dx)+8;
        u[1] += product(sy,dx)+4;
        v[0] += product(sx,dy)+4;
        v[1] += product(sy,dy)+8;
    }
    let det = a[0]*a[2]-a[1]*a[1];
    if det == 0 { return None; }
    let (factor,shift) = divisor(det);
    let solve = |n: i64,offset: i64| {
        let value = (n*factor) << 16u32.saturating_sub(shift);
        rounded(value,shift.saturating_sub(16)).clamp(offset-8191,offset+8191)
    };
    let xx = solve(a[2]*u[0]-a[1]*u[1],65536);
    let xy = solve(a[0]*u[1]-a[1]*u[0],0);
    let yx = solve(a[2]*v[0]-a[1]*v[1],0);
    let yy = solve(a[0]*v[1]-a[1]*v[0],65536);
    let tx = (vx*8192-x*(xx-65536)-y*xy).clamp(-8388608,8388607);
    let ty = (vy*8192-x*yx-y*(yy-65536)).clamp(-8388608,8388607);
    Some([tx,ty,xx,xy,yx,yy].map(|v| v as i32))
}

fn shear(g: [i32;6]) -> Option<[i32;4]> {
    let [_,_,xx,xy,yx,yy] = g.map(i64::from);
    if xx <= 0 { return None; }
    let (factor,shift) = divisor(xx);
    let r = [xx-65536,xy,rounded(yx*65536*factor,shift),yy-rounded(xy*yx*factor,shift)-65536];
    let [a,b,c,d] = r.map(|v| (rounded(v.clamp(-32768,32767),6)*64) as i32);
    if 4*a.abs()+7*b.abs() >= 65536 || 4*(c.abs()+d.abs()) >= 65536 { return None; }
    Some([a,b,c,d])
}

pub(super) fn warp<T: Sample>(pic: &Frame<T>, area: Region, params: [i32;6], pair: bool) -> Option<Vec<i32>> {
    let [a,b,c,d] = shear(params)?;
    let Region { p,x,y,w,h,sx,sy } = area;
    let width = pic.width.div_ceil(1 << sx) as usize;
    let height = pic.height.div_ceil(1 << sy) as usize;
    let src = &pic.planes[p];
    let g = params.map(i64::from);
    let shift = if pic.depth == 12 { 5 } else { 3 };
    let finish = if pair { 7 } else { 14-shift };
    let mut out = vec![0;w*h];
    for row in (0..h).step_by(8) {
        for col in (0..w).step_by(8) {
            let u = ((x+col+4) << sx) as i64;
            let v = ((y+row+4) << sy) as i64;
            let tx = (g[0]+g[2]*u+g[3]*v) >> sx;
            let ty = (g[1]+g[4]*u+g[5]*v) >> sy;
            let (ix,iy) = ((tx >> 16) as i32,(ty >> 16) as i32);
            let mut tmp = [[0;8];15];
            for (i,line) in tmp.iter_mut().enumerate() {
                let dy = i as i32-7;
                let r = (iy+dy).clamp(0,height as i32-1) as usize;
                for (j,value) in line.iter_mut().enumerate() {
                    let dx = j as i32-4;
                    let phase = (tx as i32&65535)+a*dx+b*dy;
                    let taps = &WARPED_FILTERS[(((phase+512) >> 10)+64) as usize];
                    let mut sum = 1 << (shift-1);
                    for (k,&coeff) in taps.iter().enumerate() {
                        let pos = (ix+dx+k as i32-3).clamp(0,width as i32-1) as usize;
                        sum += coeff*src[r*width+pos].word() as i32;
                    }
                    *value = sum >> shift;
                }
            }
            for i in 0..8 {
                for j in 0..8 {
                    let phase = (ty as i32&65535)+c*(j as i32-4)+d*(i as i32-4);
                    let taps = &WARPED_FILTERS[(((phase+512) >> 10)+64) as usize];
                    let mut sum = 1 << (finish-1);
                    for k in 0..8 { sum += taps[k]*tmp[i+k][j]; }
                    out[(row+i)*w+col+j] = sum >> finish;
                }
            }
        }
    }
    Some(out)
}

#[test]
fn shear_limits() {
    assert_eq!(shear([0,0,65536,0,0,65536]),Some([0;4]));
    assert_eq!(shear([0,0,65536,64,-64,65536]),Some([0,64,-64,0]));
    assert_eq!(shear([0,0,65536,16384,0,65536]),None);
    assert_eq!(shear([0,0,65536,0,16384,65536]),None);
}
