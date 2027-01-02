//! Unicode 17 extended graphemes and restricted single-line layout.
mod data;
use crate::{corrupt,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

fn prop(t:&[(u32,u32,&'static str)],c:char) -> &'static str {
    let x = c as u32;
    let i = t.partition_point(|&(_,end,_)| end<x);
    t.get(i).filter(|r| r.0<=x).map_or("",|r| r.2)
}

/// Extended grapheme boundaries, including zero and the exclusive end.
pub fn graphemes(s:&str) -> R<Vec<usize>> {
    if s.len()>4*1024*1024 { return Err(no("grapheme input exceeds 4 MiB")); }
    let mut out = vec![0];
    let mut prev = "";
    let mut odd = false;
    let (mut emoji,mut join) = (false,false);
    let mut indic = 0;
    for (i,c) in s.char_indices() {
        let g = prop(data::G,c);
        let ic = prop(data::I,c);
        let ep = !prop(data::E,c).is_empty();
        let keep = match (prev,g) {
            ("CR","LF") => true,
            ("Control"|"CR"|"LF",_) | (_,"Control"|"CR"|"LF") => false,
            ("L","L"|"V"|"LV"|"LVT") | ("LV"|"V","V"|"T") | ("LVT"|"T","T") => true,
            (_,"Extend"|"ZWJ"|"SpacingMark") | ("Prepend",_) => true,
            _ => (indic==2 && ic=="Consonant") || (join && ep) || (odd && g=="Regional_Indicator"),
        };
        if i!=0 && !keep { out.push(i); }
        odd = g=="Regional_Indicator" && !odd;
        join = emoji && g=="ZWJ";
        emoji = ep || (emoji && g=="Extend");
        indic = match ic {
            "Consonant" => 1, "Linker" if indic!=0 => 2,"Extend" => indic,_ => 0,
        };
        prev = g;
    }
    if !s.is_empty() { out.push(s.len()); }
    Ok(out)
}

/// Candidate byte offsets for Japanese prose. This tailored policy keeps
/// Latin words intact and excludes opening punctuation at the end of a line.
pub fn japanese_breaks(s:&str) -> R<Vec<usize>> {
    let boundaries = graphemes(s)?;
    let class = |i:usize| s[i..].chars().next().map_or("",|c| prop(data::L,c));
    let mut out = Vec::new();
    let mut after_open = false;
    for pair in boundaries.windows(2) {
        let (a,b) = (class(pair[0]),class(pair[1]));
        // UAX #14 LB14, OP SP* ×. Mandatory breaks still take priority.
        if a!="SP" { after_open = a=="OP"; }
        let mandatory = matches!(a,"BK"|"CR"|"LF"|"NL");
        let prohibited = matches!(b,"BK"|"CR"|"LF"|"NL"|"SP"|"CL"|"CP"|"CJ"|"NS"|"EX"|"IS"|"BA"|"HY"|"IN"|"WJ"|"GL"|"QU")
            || after_open || matches!(a,"WJ"|"GL"|"QU");
        let candidate = matches!(a,"ID"|"CJ"|"NS"|"CL"|"CP"|"EX"|"IS"|"SP"|"BA"|"HY"|"ZW")
            || matches!(b,"ID"|"OP");
        if pair[1]==s.len() || mandatory || (!prohibited && candidate) { out.push(pair[1]); }
    }
    Ok(out)
}

/// UAX #9 W2, W3, W7, N1–N2, I1–I2 and L2 for a single line of strong
/// letters, decimal digits and whitespace. Return visual byte indices.
pub fn visual_order(s:&str,rtl:bool) -> R<Vec<usize>> {
    if s.len()>1024*1024 { return Err(no("bidi line exceeds 1 MiB")); }
    let base = if rtl { "R" } else { "L" };
    let mut strong = base;
    let mut types = Vec::new();
    let mut indices = Vec::new();
    for (i,c) in s.char_indices() {
        let t = match prop(data::B,c) {
            "L" => { strong = "L"; "L" }
            "R" => { strong = "R"; "R" }
            "AL" => { strong = "AL"; "R" }
            "EN" if strong=="L" => "L",
            "AN"|"EN" => "N",
            "WS" => "WS",
            _ => return Err(no(&format!("unsupported bidi class at byte {i}"))),
        };
        types.push(t);
        indices.push(i);
    }
    let direction = |t| if t=="L" { "L" } else { "R" };
    let mut i = 0;
    while i<types.len() {
        if types[i]!="WS" { i+=1; continue; }
        let start = i;
        while i<types.len() && types[i]=="WS" { i+=1; }
        let left = if start==0 { base } else { direction(types[start-1]) };
        let right = if i==types.len() { base } else { direction(types[i]) };
        types[start..i].fill(if left==right { left } else { base });
    }
    let levels:Vec<_> = types.iter().map(|&t| match t {
        "R" => 1, "L" if !rtl => 0, _ => 2,
    }).collect();
    for level in [2,1] {
        let mut i = 0;
        while i<levels.len() {
            if levels[i]<level { i+=1; continue; }
            let start = i;
            while i<levels.len() && levels[i]>=level { i+=1; }
            indices[start..i].reverse();
        }
    }
    Ok(indices)
}

// Resolve offsets against their immediate parent, never the whole font.
fn bytes(d:&[u8],pos:usize,n:usize) -> R<&[u8]> {
    d.get(pos..).and_then(|s| s.get(..n)).ok_or_else(|| bad("truncated OpenType subtable"))
}

fn word(d:&[u8],i:usize) -> R<u16> {
    let s = bytes(d,i,2)?;
    Ok(u16::from_be_bytes([s[0],s[1]]))
}

fn long(d:&[u8],i:usize) -> R<u32> {
    let s = bytes(d,i,4)?;
    Ok(u32::from_be_bytes([s[0],s[1],s[2],s[3]]))
}

fn offset(d:&[u8],i:usize,min:usize) -> R<&[u8]> {
    let pos = word(d,i)? as usize;
    if pos<min { return Err(bad("OpenType offset points into header")); }
    d.get(pos..).ok_or_else(|| bad("OpenType offset exceeds subtable"))
}

fn coverage(d:&[u8],header:usize,n:usize,g:u16) -> R<Option<usize>> {
    let table = offset(d,2,header)?;
    if word(table,0)?!=1 { return Err(no("only coverage format 1 is supported")); }
    if word(table,2)? as usize!=n { return Err(bad("coverage count differs from records")); }
    let mut found = None;
    let mut last = None;
    for i in 0..n {
        let id = word(table,4+2*i)?;
        if last.is_some_and(|x| x>=id) { return Err(bad("unsorted glyph coverage")); }
        if id==g { found = Some(i); }
        last = Some(id);
    }
    Ok(found)
}

/// GSUB type 1 format 2, including caller-selected vert or vrt2 subtables.
pub fn single(d:&[u8],glyph:u16) -> R<u16> {
    if word(d,0)?!=2 { return Err(no("single substitution requires format 2")); }
    let n = word(d,4)? as usize;
    match coverage(d,6+2*n,n,glyph)? {
        Some(i) => word(d,6+2*i), None => Ok(glyph),
    }
}

/// GSUB type 4 format 1. Return replacement and consumed glyph count.
pub fn ligature(d:&[u8],glyphs:&[u16]) -> R<Option<(u16,usize)>> {
    if word(d,0)?!=1 { return Err(no("ligature substitution requires format 1")); }
    let first = *glyphs.first().ok_or_else(|| bad("empty ligature input"))?;
    let n = word(d,4)? as usize;
    let Some(i) = coverage(d,6+2*n,n,first)? else { return Ok(None) };
    let set = offset(d,6+2*i,6+2*n)?;
    let count = word(set,0)? as usize;
    let mut budget = 1_000_000usize;
    let mut preferred = None;
    for k in 0..count {
        let record = offset(set,2+2*k,2+2*count)?;
        let size = word(record,2)? as usize;
        if size<2 { return Err(bad("ligature has fewer than two glyphs")); }
        budget = budget.checked_sub(size).ok_or_else(|| no("ligature comparison limit exceeded"))?;
        let rest = bytes(record,4,2*(size-1))?;
        if preferred.is_none() && size<=glyphs.len() && rest.chunks_exact(2).zip(&glyphs[1..size])
            .all(|(b,&g)| b==g.to_be_bytes()) {
            // Preference is in table order. Validate the remaining records
            // of this selected set even after finding the first match.
            preferred = Some((word(record,0)?,size));
        }
    }
    Ok(preferred)
}

/// GPOS PairPos format 1 with a single signed advance on the first glyph.
pub fn kern(d:&[u8],left:u16,right:u16,vertical:bool) -> R<i16> {
    let format = if vertical { 8 } else { 4 };
    if word(d,0)?!=1 || word(d,4)?!=format || word(d,6)?!=0 {
        return Err(no("unsupported pair positioning or advance format"));
    }
    let n = word(d,8)? as usize;
    let Some(i) = coverage(d,10+2*n,n,left)? else { return Ok(0) };
    let set = offset(d,10+2*i,10+2*n)?;
    let mut value = 0;
    let mut last = None;
    for j in 0..word(set,0)? as usize {
        let id = word(set,2+4*j)?;
        if last.is_some_and(|x| x>=id) { return Err(bad("unsorted glyph pairs")); }
        let advance = word(set,4+4*j)? as i16;
        if id==right { value = advance; }
        last = Some(id);
    }
    Ok(value)
}

/// Read one fvar axis and normalize a design coordinate before avar.
pub fn axis(d:&[u8],tag:[u8;4],value:f64) -> R<f64> {
    if !value.is_finite() { return Err(bad("nonfinite design coordinate")); }
    if long(d,0)?!=0x10000 || word(d,10)?!=20 { return Err(no("requires fvar 1.0 axes")); }
    let axes = offset(d,4,16)?;
    let records = bytes(axes,0,20*word(d,8)? as usize)?;
    for row in records.chunks_exact(20) {
        if row[..4]!=tag { continue; }
        let fixed = |i| long(row,i).map(|x| x as i32 as f64/65536.);
        let (min,default,max) = (fixed(4)?,fixed(8)?,fixed(12)?);
        if min>default || default>max { return Err(bad("invalid fvar axis bounds")); }
        let x = value.clamp(min,max);
        return Ok(if x==default { 0. } else if x<default { (x-default)/(default-min) }
                  else { (x-default)/(max-default) });
    }
    Err(no("requested variation axis is absent"))
}

/// COLR version 0 bottom-to-top glyph and palette indices. 65535 selects foreground.
pub fn layers(d:&[u8],glyph:u16) -> R<Vec<(u16,u16)>> {
    if word(d,0)?!=0 { return Err(no("only COLR version 0 is supported")); }
    let base = long(d,4)? as usize;
    let layer = long(d,8)? as usize;
    if base<14 || layer<14 { return Err(bad("COLR record offset overlaps header")); }
    let records = bytes(d,base,6*word(d,2)? as usize)?;
    let list = bytes(d,layer,4*word(d,12)? as usize)?;
    let mut out = Vec::new();
    let mut last = None;
    for r in records.chunks_exact(6) {
        let id = word(r,0)?;
        if last.is_some_and(|x| x>=id) { return Err(bad("unsorted COLR base glyphs")); }
        last = Some(id);
        let subset = bytes(list,4*word(r,2)? as usize,4*word(r,4)? as usize)?;
        if id==glyph {
            for pair in subset.chunks_exact(4) { out.push((word(pair,0)?,word(pair,2)?)); }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_punctuation_holds_across_spaces() {
        assert_eq!(japanese_breaks("「  あい").unwrap(),[8,11]);
        assert_eq!(japanese_breaks("「  \nあ").unwrap(),[6,9]);
        assert_eq!(japanese_breaks("日 本").unwrap(),[4,7]);
        assert_eq!(japanese_breaks("「  ").unwrap(),[5]);
    }

    #[test]
    fn preferred_ligature_does_not_hide_truncated_alternatives() {
        let single_data:Vec<_> = [2u16,8,1,42,1,1,5].into_iter().flat_map(u16::to_be_bytes).collect();
        assert_eq!(single(&single_data,5).unwrap(),42);
        let data:Vec<_> = [1u16,8,1,14,1,1,5,2,6,12,17,2,6,18,2,6]
            .into_iter().flat_map(u16::to_be_bytes).collect();
        assert_eq!(ligature(&data,&[5,6]).unwrap(),Some((17,2)));
        assert_eq!(ligature(&data,&[5,7]).unwrap(),None);
        for i in 0..data.len() {
            assert!(ligature(&data[..i],&[5,6]).is_err(),"length {i}");
        }
        for (pos,v) in [(3,4),(11,4),(17,2),(19,0),(19,1),(23,1),(29,1)] {
            let mut changed = data.clone();
            changed[pos] = v;
            assert!(ligature(&changed,&[5,6]).is_err());
        }
    }
}

mod layout;
pub use layout::{Face, Positioned, Bitmap};
