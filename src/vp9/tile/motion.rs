//! Motion vector candidates (§6.5), differences (§6.4.19–20) and
//! sub-block assignment (§6.4.16–18). Components are row, column.
use super::*;

fn precise(mv: Mv) -> bool { mv.iter().all(|v| v.abs() < 64) }

fn append(pair: &mut [Mv;2], count: &mut usize, mv: Mv) {
    if *count == 2 || *count != 0 && pair[0] == mv { return; }
    pair[*count] = mv;
    *count += 1;
}

fn sub_candidates(i: usize, local: [Mv;4], external: [Mv;2]) -> [Mv;2] {
    if i == 0 { return external; }
    let mut pair = [[0;2];2];
    let mut count = 0;
    if i == 3 {
        append(&mut pair,&mut count,local[2]);
        append(&mut pair,&mut count,local[1]);
    }
    append(&mut pair,&mut count,local[0]);
    for v in external { append(&mut pair,&mut count,v); }
    pair
}

impl Model {
    fn precision_bit(&mut self, r: &mut Bool, node: usize, hp: bool) -> R<bool> {
        if hp { return self.bit(r,node); }
        // A constant tree result still counts as a symbol (§9.3).
        self.counts[node][1] += 1;
        Ok(true)
    }
}

#[test]
fn implied_precision_counts_without_reading() {
    let mut model = symbol::Contexts::default().load(&Header::default(),&[0;32]).unwrap();
    let mut r = Bool::new(&[0]).unwrap();
    assert!(model.precision_bit(&mut r,MV_HP,false).unwrap());
    assert_eq!(model.counts[MV_HP],[0,1]);
    assert_eq!(r.position(),8);
}

impl<T: Pixel> Tile<'_,'_,T> {
    fn candidates(&self, (x,y): (usize,usize), size: usize, target: u8, sub: Option<usize>) -> ([Mv;2],usize) {
        let mut count = 0;
        let mut pair = [[0;2];2];
        let mut context = 0;
        let mut others = [([0u8;2],[[0;2];2]);9];
        let mut used = 0;
        let pic = &self.pic;
        for (k,[dy,dx]) in MV_REF_BLOCKS[size].into_iter().enumerate() {
            let (cx,cy) = (x as i32+dx,y as i32+dy);
            if cx < self.start as i32 || cx >= self.end as i32 || cy < 0 || cy >= pic.rows as i32 { continue; }
            let b = &pic.info[cy as usize*pic.stride+cx as usize];
            let mut idx = 3;
            if k < 2 {
                context += MODE_2_COUNTER[b.sub[3] as usize];
                if let Some(i) = sub { idx = IDX_N_COLUMN_TO_SUBBLOCK[i][(dx == 0) as usize]; }
            }
            if let Some(j) = b.refs.iter().position(|&v| v == target) {
                append(&mut pair,&mut count,b.vector(j,idx));
            }
            if count == 2 { break; }
            if b.refs[0] != 0 {
                others[used] = (b.refs,[b.vector(0,3),b.vector(1,3)]);
                used += 1;
            }
        }
        if count < 2 && self.h.previous_mvs {
            if let Some(field) = &self.saved.field {
                let (refs,mvs) = field[y*self.h.width.div_ceil(64) as usize*8+x+pic.origin];
                if let Some(j) = refs.iter().position(|&v| v == target) {
                    append(&mut pair,&mut count,mvs[j]);
                }
                others[used] = (refs,mvs);
                used += 1;
            }
        }
        for &(refs,mvs) in &others[..used] {
            if count == 2 { break; }
            for j in 0..2 {
                let f = refs[j];
                if f == 0 || f == target || j == 1 && mvs[0] == mvs[1] { continue; }
                let flip = self.h.bias[f as usize] != self.h.bias[target as usize];
                append(&mut pair,&mut count,if flip { mvs[j].map(|v| -v) } else { mvs[j] });
            }
        }
        let bounds = [
            (y,pic.rows,NUM_8X8_BLOCKS_HIGH_LOOKUP[size]),
            (x+pic.origin,self.h.width.div_ceil(8) as usize,NUM_8X8_BLOCKS_WIDE_LOOKUP[size]),
        ];
        for mv in &mut pair {
            for (v,(pos,limit,len)) in mv.iter_mut().zip(bounds) {
                *v = (*v).clamp(-64*pos as i32-128,64*(limit as i32-pos as i32-len as i32)+128);
            }
            // The second clamp has a wider border than the first.
            if sub.is_none() && (!self.h.high_precision || !precise(*mv)) {
                *mv = mv.map(|v| v/2*2);
            }
        }
        (pair,COUNTER_TO_CONTEXT[context])
    }

    fn difference(&mut self, comp: usize, hp: bool) -> R<i32> {
        let m = &mut self.m;
        let r = &mut self.r;
        let sign = m.bit(r,MV_SIGN+comp)?;
        let class = m.tree(r,&MV_CLASS_TREE,MV_CLASS+comp*10)?;
        let (whole,frac,low) = if class == 0 {
            let d = m.bit(r,MV_CLASS0_BIT+comp)? as usize;
            (d,MV_CLASS0_FR+comp*6+d*3,MV_CLASS0_HP+comp)
        } else {
            let mut d = 1 << class;
            for i in 0..class { d |= (m.bit(r,MV_BITS+10*comp+i)? as usize) << i; }
            (d,MV_FR+comp*3,MV_HP+comp)
        };
        let f = m.tree(r,&MV_FR_TREE,frac)?;
        let bit = m.precision_bit(r,low,hp)?;
        let mag = (8*whole+2*f+bit as usize+1) as i32;
        Ok(if sign { -mag } else { mag })
    }

    fn new_mv(&mut self, mut best: Mv) -> R<Mv> {
        let hp = self.h.high_precision && precise(best);
        let joint = self.m.tree(&mut self.r,&MV_JOINT_TREE,MV_JOINT)?;
        for (i,v) in best.iter_mut().enumerate() {
            if joint & (2 >> i) != 0 { *v += self.difference(i,hp)?; }
        }
        Ok(best)
    }

    pub(super) fn inter_modes(&mut self, pos: (usize,usize), b: &mut Info, a: Option<Info>, l: Option<Info>) -> R<()> {
        let seg = self.h.params.features[b.segment];
        let forced = self.h.segments && seg[3].is_some();
        require(!forced || b.size >= 3,"VP9 segment skip on a sub-8 inter block")?;
        b.refs = if let Some(f) = seg[2].filter(|_| self.h.segments) { [f as u8,0] }
            else { refs::Neighbors::new(a,l).read(self.h,&mut self.r,self.m)? };
        let lists = 1+(b.refs[1] != 0) as usize;
        let mut normal = [[[0;2];2];2];
        let mut ctx = 0;
        for (j,pair) in normal.iter_mut().take(lists).enumerate() {
            (*pair,ctx) = self.candidates(pos,b.size,b.refs[j],None);
        }
        let mut mode = 2;
        if b.size >= 3 && !forced { mode = self.m.tree(&mut self.r,&INTER_MODE_TREE,INTER_MODE+ctx*3)?; }
        b.filter = self.h.interpolation;
        if b.filter == 4 {
            let filter = |v:Option<Info>| v.filter(|p| p.refs[0] != 0).map_or(3,|p| p.filter);
            let (u,v) = (filter(a),filter(l));
            let c = if u == v || v == 3 { u } else if u == 3 { v } else { 3 };
            b.filter = self.m.tree(&mut self.r,&INTERP_FILTER_TREE,INTERP_FILTER+c*2)?;
        }
        let w = NUM_4X4_BLOCKS_WIDE_LOOKUP[b.size].min(2);
        let h = NUM_4X4_BLOCKS_HIGH_LOOKUP[b.size].min(2);
        for y in (0..2).step_by(h) {
            for x in (0..2).step_by(w) {
                let i = 2*y+x;
                if b.size < 3 { mode = self.m.tree(&mut self.r,&INTER_MODE_TREE,INTER_MODE+ctx*3)?; }
                b.sub[3] = 10+mode;
                for (j,pair) in normal.iter().take(lists).enumerate() {
                    let mv = match mode {
                        2 => [0,0],
                        3 => self.new_mv(pair[0])?,
                        _ if b.size >= 3 => pair[mode],
                        _ => {
                            let (external,_) = self.candidates(pos,b.size,b.refs[j],Some(i));
                            sub_candidates(i,b.mv[j],external)[mode]
                        }
                    };
                    require(mv.iter().all(|v| (-16383..16383).contains(v)),"VP9 motion vector out of range")?;
                    for k in y..y+h { b.mv[j][2*k+x..2*k+x+w].fill(mv); }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn sub_block_order_and_precision() {
    let prev = [[1,2],[3,4],[3,4],[0,0]];
    let next = [[3,4],[5,6]];
    assert_eq!(sub_candidates(0,prev,next),next);
    assert_eq!(sub_candidates(1,prev,next),[[1,2],[3,4]]);
    assert_eq!(sub_candidates(3,prev,next),[[3,4],[1,2]]);
    assert!(precise([-63,63]));
    assert!(!precise([0,-64]));
}

// A list of candidates that holds both vectors of a block in which one reference lies
// before the picture and the other behind it.
#[test]
fn equal_vectors_to_both_sides_are_one_candidate() {
    let header = Header { width:64,height:64,previous_mvs:true,high_precision:true,bias:[false,false,false,true],..Header::default() };
    let mut model = symbol::Contexts::default().load(&Header::default(),&[0;32]).unwrap();
    for (mvs,expected) in [([[5,7],[5,7]],[[5,7],[0,0]]),([[5,7],[5,6]],[[5,7],[-5,-6]])] {
        let mut pic = Picture::<u8>::new(&header);
        pic.start_row(&header,0);
        let saved = Saved { field:Some(Arc::new(vec![([2,3],mvs);64])),..Saved::default() };
        let tile = Tile { values:[0;1024],h:&header,m:&mut model,pic:&mut pic,r:Bool::new(&[0]).unwrap(),start:0,end:8,saved:&saved };
        assert_eq!(tile.candidates((0,0),3,1,None).0,expected);
    }
}
