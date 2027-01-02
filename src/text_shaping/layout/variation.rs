//! Resolve TrueType outlines at a design coordinate before handing them to Font.
use super::*;

fn byte(d:&[u8],p:&mut usize) -> R<u8> {
    let b=*d.get(*p).ok_or_else(|| bad("short variation data"))?;
    *p+=1;
    Ok(b)
}
fn read(d:&[u8],p:&mut usize) -> R<usize> {
    let n=u(d,*p)?;
    *p+=2;
    Ok(n)
}
fn fixed(d:&[u8],p:usize) -> R<f64> { Ok(word(d,p)? as i16 as f64/16384.) }

fn coords(f:&[u8],av:Option<&[u8]>,axes:&[(Tag,f64)]) -> R<Vec<f64>> {
    let n=u(f,8)?;
    if n==0 || n>32 || axes.len()>n { return Err(no("invalid or excessive variation axes")); }
    let mut out=Vec::new();
    let mut found=0;
    let mut p=8;
    for k in 0..n {
        let name=tag(f,u(f,4)?+20*k)?;
        let mut x=0.;
        if let Some((_,v))=axes.iter().find(|(a,_)| *a==name) {
            x=axis(f,name,*v)?;
            found+=1;
        }
        if let Some(d)=av {
            if word(d,0)?!=1 || u(d,6)?!=n { return Err(no("unsupported avar header")); }
            let count=read(d,&mut p)?;
            let mut last=None;
            let mut y=None;
            for _ in 0..count {
                let a=fixed(d,p)?;
                let b=fixed(d,p+2)?;
                p+=4;
                if let Some((r,s))=last {
                    if a<=r { return Err(bad("non-monotonic avar input")); }
                    if x>=r && x<=a { y=Some(s+(b-s)*(x-r)/(a-r)); }
                }
                last=Some((a,b));
            }
            x=y.ok_or_else(|| bad("incomplete avar mapping"))?;
        }
        out.push(x);
    }
    if found!=axes.len() { return Err(no("unknown or repeated design axis")); }
    Ok(out)
}

fn points(d:&[u8],p:&mut usize,n:usize) -> R<Vec<usize>> {
    let mut count=byte(d,p)? as usize;
    if count==0 { return Ok((0..n).collect()); }
    if count>=128 { count=(count-128)*256+byte(d,p)? as usize; }
    if count>n { return Err(bad("too many variation point indices")); }
    let mut out=Vec::new();
    let mut index=0;
    while out.len()<count {
        let flag=byte(d,p)?;
        let run=1+(flag&127) as usize;
        if out.len()+run>count { return Err(bad("oversized point run")); }
        for _ in 0..run {
            let diff=if flag>=128 { read(d,p)? } else { byte(d,p)? as usize };
            if diff==0 && !out.is_empty() { return Err(bad("duplicate variation point")); }
            index+=diff;
            if index>=n { return Err(bad("invalid variation point")); }
            out.push(index);
        }
    }
    Ok(out)
}
fn deltas(d:&[u8],p:&mut usize,ids:&[usize],orig:&[f64],ends:&[usize]) -> R<Vec<f64>> {
    let mut result=vec![0.;orig.len()];
    let mut count=0;
    while count<ids.len() {
        let f=byte(d,p)?;
        let end=count+(f&63) as usize+1;
        if end>ids.len() { return Err(bad("oversized delta run")); }
        for &id in &ids[count..end] {
            result[id]=if f&128!=0 {0.} else if f&64!=0 {read(d,p)? as i16 as f64} else {byte(d,p)? as i8 as f64};
        }
        count=end;
    }
    let mut start=0;
    for &end in ends {
        let refs=&ids[ids.partition_point(|&v| v<start)..ids.partition_point(|&v| v<=end)];
        for (&a,&b) in refs.iter().zip(refs.iter().cycle().skip(1)) {
            let (l,r)=if orig[a]<=orig[b] {(a,b)} else {(b,a)};
            let mut j=a;
            loop {
                j=if j==end {start} else {j+1};
                if j==b { break; }
                result[j]=if orig[l]==orig[r] {
                    if result[l]==result[r] {result[l]} else {0.}
                } else {
                    let t=((orig[j]-orig[l])/(orig[r]-orig[l])).clamp(0.,1.);
                    result[l]+(result[r]-result[l])*t
                };
            }
        }
        start=end+1;
    }
    Ok(result)
}
fn vary(gvar:&[u8],d:&[u8],coords:&[f64],ends:&[usize],xy:&mut [Vec<f64>;2],budget:&mut usize) -> R<()> {
    if d.is_empty() { return Ok(()); }
    let raw=u(d,0)?;
    let n=xy[0].len();
    let count=raw&4095;
    *budget=budget.checked_sub(count*(n+coords.len())).ok_or_else(|| no("variation work limit"))?;
    let original=xy.clone();
    let mut p=4;
    let mut q=u(d,2)?;
    let shared=if raw&32768!=0 { points(d,&mut q,n)? } else { (0..n).collect() };
    let stride=2*coords.len();
    for _ in 0..count {
        let length=read(d,&mut p)?;
        let flags=read(d,&mut p)?;
        let peak=if flags&32768!=0 {
            p+=stride;
            bytes(d,p-stride,stride)?
        } else {
            let idx=flags&4095;
            if idx>=u(gvar,6)? { return Err(bad("invalid shared tuple")); }
            bytes(gvar,long(gvar,8)? as usize+idx*stride,stride)?
        };
        let mut scalar=1.;
        for (k,&x) in coords.iter().enumerate() {
            let v=fixed(peak,2*k)?;
            if v==0. { continue; }
            let (l,r)=if flags&16384!=0 { (fixed(d,p+2*k)?,fixed(d,p+stride+2*k)?) }
                else { (v.min(0.),v.max(0.)) };
            if l>v || r<v { return Err(bad("invalid variation region")); }
            scalar*=if x==v {1.} else if x<=l || x>=r {0.} else if x<v {(x-l)/(v-l)} else {(r-x)/(r-v)};
        }
        if flags&16384!=0 { p+=2*stride; }
        if p>u(d,2)? { return Err(bad("variation header overlaps data")); }
        let packed=bytes(d,q,length)?;
        q+=length;
        let mut off=0;
        let private;
        let ids=if flags&8192!=0 { private=points(packed,&mut off,n)?; &private } else { &shared };
        for dim in 0..2 {
            let delta=deltas(packed,&mut off,ids,&original[dim],ends)?;
            for (dst,v) in xy[dim].iter_mut().zip(delta) { *dst+=v*scalar; }
        }
    }
    Ok(())
}

fn signed(v:f64) -> R<[u8;2]> {
    i16::try_from(v.round() as i32).map(i16::to_be_bytes).map_err(|_| bad("variation coordinate overflow"))
}
fn glyph(src:&[u8],gv:&[u8],variation:&[u8],coords:&[f64],budget:&mut usize) -> R<(Vec<u8>,f64)> {
    if variation.is_empty() { return Ok((src.to_vec(),0.)); }
    let count=if src.is_empty() {0} else {word(src,0)? as i16};
    let mut ends=Vec::new();
    let mut flags=Vec::new();
    let mut components=Vec::new();
    let mut p=10;
    let mut xy=[Vec::new(),Vec::new()];
    if count>0 {
        for _ in 0..count {
            let end=read(src,&mut p)?;
            if ends.last().is_some_and(|&x| x>=end) { return Err(bad("unordered glyph endpoints")); }
            ends.push(end);
        }
        let instructions=read(src,&mut p)?;
        p+=instructions;
        let n=ends[ends.len()-1]+1;
        while flags.len()<n {
            let f=byte(src,&mut p)?;
            let run=if f&8==0 {1} else {1+byte(src,&mut p)? as usize};
            if flags.len()+run>n { return Err(bad("invalid point flag run")); }
            flags.resize(flags.len()+run,f);
        }
        for (j,v) in xy.iter_mut().enumerate() {
            let mut x=0.;
            for f in &flags {
                let same=f&(16<<j)!=0;
                let delta=if f&(2<<j)!=0 {
                    let a=byte(src,&mut p)? as f64;
                    if same {a} else {-a}
                } else if same {0.} else {read(src,&mut p)? as i16 as f64};
                x+=delta;
                v.push(x);
            }
        }
    } else if count<0 {
        loop {
            let f=read(src,&mut p)?;
            let id=read(src,&mut p)?;
            let a=p;
            for v in &mut xy {
                let x=if f&1==1 {read(src,&mut p)? as i16 as f64} else {byte(src,&mut p)? as i8 as f64};
                v.push(x);
            }
            let extra=if f&8!=0 {2} else if f&64!=0 {4} else if f&128!=0 {8} else {0};
            let transform=bytes(src,p,extra)?;
            components.push((f,id,a,transform));
            p+=extra;
            if components.len()>256 { return Err(no("too many components")); }
            if f&32==0 { break; }
        }
    }
    let n=xy[0].len();
    for v in &mut xy { v.extend([0.;4]); }
    vary(gv,variation,coords,&ends,&mut xy,budget)?;
    let mut out=src.to_vec();
    if count>0 {
        out.truncate(10+2*ends.len());
        out.extend([0,0]);
        for (j,v) in xy.iter().enumerate() {
            let (mut lo,mut hi)=(v[0],v[0]);
            for &x in &v[..n] { lo=lo.min(x); hi=hi.max(x); }
            out[2+2*j..4+2*j].copy_from_slice(&signed(lo)?);
            out[6+2*j..8+2*j].copy_from_slice(&signed(hi)?);
        }
        out.extend(flags.iter().map(|x| x&1));
        for v in &xy {
            let mut prev=0.;
            for &x in &v[..n] { out.extend(signed(x.round()-prev)?); prev=x.round(); }
        }
    } else if count<0 {
        out.truncate(10);
        for (j,(f,id,a,t)) in components.into_iter().enumerate() {
            let flags=if f&2!=0 {f|1} else {f};
            out.extend((flags as u16).to_be_bytes());
            out.extend((id as u16).to_be_bytes());
            if f&2!=0 {
                out.extend(signed(xy[0][j])?);
                out.extend(signed(xy[1][j])?);
            } else { out.extend(bytes(src,a,if f&1!=0 {4} else {2})?); }
            out.extend(t);
        }
        out.extend(tail(src,p)?);
    }
    Ok((out,xy[0][n+1]-xy[0][n]))
}

fn sum(d:&[u8]) -> u32 {
    d.chunks(4).fold(0u32,|a,x| {
        let mut b=[0;4];
        b[..x.len()].copy_from_slice(x);
        a.wrapping_add(u32::from_be_bytes(b))
    })
}
pub(super) fn instantiate(data:&[u8],tables:&BTreeMap<Tag,(usize,usize)>,axes:&[(Tag,f64)]) -> R<Vec<u8>> {
    let get=|t:&Tag| {
        let &(p,n)=tables.get(t).ok_or_else(|| no("TrueType variation table missing"))?;
        bytes(data,p,n)
    };
    let c=coords(get(b"fvar")?,get(b"avar").ok(),axes)?;
    let gv=get(b"gvar")?;
    let count=u(gv,12)?;
    if count==0 || count!=u(get(b"maxp")?,4)? || c.len()!=u(gv,4)? { return Err(bad("gvar dimension mismatch")); }
    let mut head=get(b"head")?.to_vec();
    let mut hhea=get(b"hhea")?.to_vec();
    let metrics=get(b"hmtx")?;
    let num=u(&hhea,34)?;
    if num==0 || num>count { return Err(bad("invalid advance count")); }
    let mut hmtx=Vec::new();
    let src=get(b"glyf")?;
    let loc=get(b"loca")?;
    let wide=u(&head,50)?==1;
    let long_offsets=u(gv,14)?&1!=0;
    let runs=tail(gv,long(gv,16)? as usize)?;
    let mut glyf=Vec::new();
    let mut loca=Vec::new();
    let mut budget=32_000_000;
    for i in 0..count {
        let split=|table:&[u8],p:usize,full:bool| -> R<(usize,usize)> {
            let at=|i:usize| if full {long(table,p+4*i).map(|v| v as usize)} else {u(table,p+2*i).map(|v| 2*v)};
            let start=at(i)?;
            let n=at(i+1)?.checked_sub(start).ok_or_else(|| bad("decreasing glyph offset"))?;
            Ok((start,n))
        };
        let (a,n)=split(loc,0,wide)?;
        let (b,m)=split(gv,20,long_offsets)?;
        if n>1<<20 || m>1<<21 { return Err(no("oversized variable glyph")); }
        let (outline,change)=glyph(bytes(src,a,n)?,gv,bytes(runs,b,m)?,&c,&mut budget)?;
        if glyf.len()+outline.len()>64<<20 { return Err(no("oversized instantiated font")); }
        loca.extend((glyf.len() as u32).to_be_bytes());
        glyf.extend(outline);
        if glyf.len()%2!=0 { glyf.push(0); }
        let advance=word(metrics,4*i.min(num-1))? as f64+change;
        if !(0.0..=65535.).contains(&advance) { return Err(bad("invalid varied advance")); }
        hmtx.extend((advance.round() as u16).to_be_bytes());
        hmtx.extend(bytes(metrics,if i<num {4*i+2} else {4*num+2*(i-num)},2)?);
    }
    loca.extend((glyf.len() as u32).to_be_bytes());
    head[8..12].fill(0);
    head[50..52].copy_from_slice(&[0,1]);
    hhea[34..36].copy_from_slice(&(count as u16).to_be_bytes());
    let mut blocks=BTreeMap::new();
    for t in tables.keys() {
        if matches!(t,b"gvar"|b"fvar"|b"avar"|b"HVAR"|b"VVAR"|b"MVAR"|b"cvar"|b"STAT"|b"DSIG") { continue; }
        blocks.insert(*t,get(t)?);
    }
    for (t,b) in [(b"glyf",&glyf),(b"loca",&loca),(b"head",&head),(b"hhea",&hhea),(b"hmtx",&hmtx)] {
        blocks.insert(*t,b);
    }
    let n=blocks.len();
    let shift=n.ilog2();
    let search=16<<shift;
    let mut file=vec![0,1,0,0];
    for x in [n,search,shift as usize,16*n-search] { file.extend((x as u16).to_be_bytes()); }
    file.resize(12+16*n,0);
    let mut hp=0;
    for (j,(t,b)) in blocks.into_iter().enumerate() {
        let p=12+16*j;
        let off=file.len();
        if t==*b"head" { hp=off; }
        file[p..p+4].copy_from_slice(&t);
        for (k,x) in [sum(b),off as u32,b.len() as u32].into_iter().enumerate() {
            file[p+4+k*4..p+8+k*4].copy_from_slice(&x.to_be_bytes());
        }
        file.extend(b);
        file.resize(file.len().next_multiple_of(4),0);
    }
    let checksum=0xb1b0afbAu32.wrapping_sub(sum(&file));
    file[hp+8..hp+12].copy_from_slice(&checksum.to_be_bytes());
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_tuple_interpolates_untouched_points() {
        let mut p=0;
        let x=deltas(&[1,10,30],&mut p,&[0,2],&[0.,20.,80.,100.,0.,0.,0.,0.],&[3]).unwrap();
        assert_eq!(x,[10.,15.,30.,30.,0.,0.,0.,0.]);
        let mut xy=[vec![0.;5],vec![0.;5]];
        let tuple=[0,1,0,10,0,3,128,0,64,0,4,40,0,0,0,0,132];
        let mut t=tuple;
        t[5]=7;
        vary(&[],&t,&[0.25],&[0],&mut xy,&mut 128).unwrap();
        assert_eq!(xy[0][0],10.);
        assert!(vary(&[],&tuple,&[0.25],&[0],&mut xy,&mut 128).is_err());
    }
}
