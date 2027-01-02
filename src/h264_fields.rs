//! Field pictures and macroblock-adaptive frame/field decoding (§§6.4, 7.3.4).
use super::*;

type Lists = [Vec<Option<dpb::RefSlot>>; 2];

pub(super) struct Pairs {
    flags: Vec<bool>,
    view: Option<Picture>,
}

pub(super) fn start(dec: &mut Decoder) {
    dec.mbaff = true;
    dec.aff = Some(Box::new(Pairs {
        flags: vec![false; dec.pic.mbs.len() / 2],
        view: None,
    }));
}

fn raster(pair: usize, w: usize, bottom: bool) -> usize {
    pair + (pair / w + bottom as usize) * w
}

impl Decoder {
    // Work in frame sample coordinates at a change of structure. A field
    // macroblock has a row step of two. The opposite field is one row away.
    fn location(&self, addr: usize, x: i32, y: i32) -> Option<(usize, usize, usize, bool)> {
        let w = self.pic.width_mbs as usize;
        let col = (addr % w) as i32 * 16 + x;
        if col < 0 || col >= self.pic.luma_w as i32 { return None; }
        let line = (addr / w) as i32 * 16 + y;
        let line = if self.field_mb && self.mbaff { 2 * line + self.bottom_field as i32 } else { line };
        let line = usize::try_from(line).ok()?;
        let col = col as usize;
        let Some(aff) = &self.aff else {
            if line >= self.pic.luma_h { return None; }
            return Some((line / 16 * w + col / 16, col % 16, line % 16, self.field_mb));
        };
        let pair = line / 32 * w + col / 16;
        let field = *aff.flags.get(pair)?;
        let (bottom, local) = if field { (line % 2, line % 32 / 2) } else { (line / 16 % 2, line % 16) };
        Some((raster(pair, w, bottom != 0), col % 16, local, field))
    }

    pub(super) fn neighbour_info(&self, addr: usize, x: i32, y: i32) -> Option<(&MbInfo, usize, usize, bool)> {
        let (i, u, v, field) = self.location(addr, x, y)?;
        let pic = if self.mbaff && self.field_mb {
            self.aff.as_ref()?.view.as_ref()?
        } else { &self.pic };
        let m = pic.mbs.get(i)?;
        (m.present && m.slice_id == self.slice_id).then_some((m,u,v,field))
    }
}

// A field macroblock only reads the reconstructed column on the left
// and the row above, including the corner and top right. Use the woven
// frame for those edges and reuse one working picture for both parities.
fn prepare_edges(frame:&Picture,field:&mut Picture,pair:usize,bottom:bool) {
    let w=frame.width_mbs as usize;
    for (full,half,n) in [(&frame.luma,&mut field.luma,16),(&frame.cb,&mut field.cb,8),
                          (&frame.cr,&mut field.cr,8)] {
        if full.is_empty() {continue;}
        let stride=w*n;
        let x=pair%w*n;
        let y=pair/w*n;
        if y!=0 {
            let lo=x.saturating_sub(1);
            let len=(x+2*n).min(stride)-lo;
            let a=(2*y-2+bottom as usize)*stride+lo;
            let b=(y-1)*stride+lo;
            half[b..b+len].copy_from_slice(&full[a..a+len]);
        }
        if x!=0 {
            for r in y..y+n {
                half[r*stride+x-1]=full[(2*r+bottom as usize)*stride+x-1];
            }
        }
    }
}

fn weave(frame: &mut Picture, field: &mut Picture, pair: usize, bottom: bool) {
    let w = frame.width_mbs as usize;
    let index = raster(pair,w,bottom);
    frame.mbs[index] = std::mem::take(&mut field.mbs[pair]);
    for (full,half,n) in [(&mut frame.luma,&field.luma,16),(&mut frame.cb,&field.cb,8),
                          (&mut frame.cr,&field.cr,8)] {
        if full.is_empty() { continue; }
        for r in 0..n {
            let y = pair / w * n + r;
            let x = pair % w * n;
            let a = (2*y + bottom as usize) * w*n + x;
            let b = y * w*n + x;
            full[a..a+n].copy_from_slice(&half[b..b+n]);
        }
    }
}

fn swap_view(dec: &mut Decoder, bottom: bool, lists: &mut Lists, weights: &mut Option<PredWeightTable>) {
    let view = dec.aff.as_mut().unwrap().view.as_mut().unwrap();
    std::mem::swap(&mut dec.pic,view);
    std::mem::swap(&mut dec.ref_lists,lists);
    std::mem::swap(&mut dec.pwt,weights);
    dec.field_mb = !dec.field_mb;
    dec.bottom_field = dec.field_mb && bottom;
    dec.cur_poc = if dec.field_mb {dec.field_pocs[bottom as usize]}
        else {dec.field_pocs[0].min(dec.field_pocs[1])};
    for n in &mut dec.num_ref_idx_active {
        if dec.field_mb { *n *= 2; } else { *n /= 2; }
    }
}

fn field_lists(lists: &Lists) -> R<[Lists;2]> {
    let mut out: [Lists;2] = Default::default();
    for (l,list) in lists.iter().enumerate() {
        for entry in list {
            let top = entry.as_ref().map(|r| r.field(false)).transpose()?;
            let bottom = entry.as_ref().map(|r| r.field(true)).transpose()?;
            out[0][l].extend([top.clone(),bottom.clone()]);
            out[1][l].extend([bottom,top]);
        }
    }
    Ok(out)
}

fn skip_context(dec:&Decoder, pair:usize, bottom:bool, field:bool) -> usize {
    let w=dec.pic.width_mbs as usize;
    let row=pair/w;
    let col=pair%w;
    let flags=&dec.aff.as_ref().unwrap().flags;
    let coded=|i:usize| {
        let m=&dec.pic.mbs[i];
        m.present && m.slice_id==dec.slice_id && !m.skip
    };
    let left=col>0 && coded(raster(pair-1,w,bottom && flags[pair-1]==field));
    let above=if !field && bottom {coded(raster(pair,w,false))}
        else {row>0 && coded(raster(pair-w,w,!field || !flags[pair-w] || bottom))};
    left as usize + above as usize
}

pub(super) fn decode(dec:&mut Decoder,br:&mut BitReader,start:usize,end:usize)->R<()> {
    let mut coeffs=transform::Coefficients::new();
    let w=dec.pic.width_mbs as usize;
    let mut refs=None;
    let mut weights=dec.pwt.clone();
    if let Some(t)=&mut weights {
        for l in 0..2 {
            t.luma[l]=t.luma[l].iter().flat_map(|&v| [v,v]).collect();
            t.chroma[l]=t.chroma[l].iter().flat_map(|&v| [v,v]).collect();
        }
    }
    let mut engine=if dec.pps.entropy_coding_mode_flag {
        br.align_to_byte();
        Some(cabac::CabacEngine::new(br.data,br.pos_bits()/8,dec.slice_qp,dec.slice_kind,dec.cabac_init_idc)?)
    } else {None};
    let mut next_coded=None;
    for pair in start..end {
        let flags=&dec.aff.as_ref().unwrap().flags;
        let left=(pair>start && !pair.is_multiple_of(w)).then(|| flags[pair-1]);
        let above=(pair>=start+w).then(|| flags[pair-w]);
        let inferred=left.or(above).unwrap_or(false);
        let mut field=inferred;
        let mut skips=[false;2];
        let mut both_known=false;
        for side in 0..2 {
            let bottom=side==1;
            let addr=2*pair+side;
            if !both_known && dec.slice_kind!=SliceKind::I {
                if let Some(eng)=&mut engine {
                    let b=dec.slice_kind==SliceKind::B;
                    skips[side]=cabac::decode_skip_pair(eng,b,skip_context(dec,pair,bottom,field));
                    if !bottom && skips[0] {
                        // The first skip cannot be reconstructed until the
                        // second member has supplied the field flag (§7.4.4).
                        skips[1]=cabac::decode_skip_pair(eng,b,skip_context(dec,pair,true,inferred));
                        both_known=true;
                    }
                } else {
                    if next_coded.is_none() {
                        let count=br.ue()? as usize;
                        if count>2*end-addr {return Err(invalid_bitstream("MBAFF skip run exceeds slice"));}
                        next_coded=Some(addr+count);
                    }
                    let target=next_coded.unwrap();
                    skips[side]=addr<target;
                    if !bottom && skips[0] {
                        skips[1]=addr+1<target;
                        both_known=true;
                    }
                }
            }
            if !bottom {
                if !skips[0] || !skips[1] {
                    field=match &mut engine {
                        Some(eng)=>cabac::decode_field_flag(eng,left==Some(true),above==Some(true)),
                        None=>br.bit()?!=0,
                    };
                }
                dec.aff.as_mut().unwrap().flags[pair]=field;
                if field {
                    dec.aff.as_mut().unwrap().view.get_or_insert_with(|| {
                        let pool=Arc::new(dpb::Pool::new((dec.pic.luma_w,dec.pic.luma_h/2), !dec.pic.has_chroma()));
                        Picture::new(&pool)
                    });
                    if refs.is_none() {refs=Some(field_lists(&dec.ref_lists)?);}
                }
            }
            let mb=if field {
                if !skips[side] {
                    prepare_edges(&dec.pic,dec.aff.as_mut().unwrap().view.as_mut().unwrap(),pair,bottom);
                }
                swap_view(dec,bottom,&mut refs.as_mut().unwrap()[side],&mut weights);
                pair
            } else {raster(pair,w,bottom)};
            dec.pic.mbs[mb]=MbInfo::default();
            if skips[side] {decode_skip_mb(dec,mb)?;}
            else {
                next_coded=None;
                if let Some(eng)=&mut engine {cabac::decode_mb_cabac(dec,eng,mb,&mut coeffs)?;}
                else {cavlc::decode_mb_cavlc(dec,br,mb,&mut coeffs)?;}
                pred::reconstruct_mb(dec,mb,&mut coeffs)?;
            }
            dec.pic.mbs[mb].field_mb=field;
            dec.slice_qp=dec.pic.mbs[mb].qp;
            if field {
                swap_view(dec,bottom,&mut refs.as_mut().unwrap()[side],&mut weights);
                let view=dec.aff.as_mut().unwrap().view.as_mut().unwrap();
                weave(&mut dec.pic,view,pair,bottom);
            }
        }
        // Keep one pair row unfiltered for intra prediction. The next
        // horizontal field edge can still change six frame lines above it.
        if pair>=w && (pair+1).is_multiple_of(w) {
            let row=pair/w-1;
            filter_row(dec,row)?;
            if let Some(publisher)=&mut dec.publisher {
                publisher.publish(&dec.pic,(row+1)*32-6);
            }
        }
        if let Some(eng)=&mut engine {
            if eng.decode_terminate()!=(pair+1==end) {return Err(invalid_bitstream(SLICE_END));}
        }
    }
    if engine.is_none() && more_rbsp_data(br) {return Err(invalid_bitstream(SLICE_END));}
    Ok(())
}

fn filter_row(dec:&mut Decoder,row:usize)->R<()> {
    let aff=dec.aff.take().unwrap();
    deblock::deblock_pairs(dec,&aff.flags,row)?;
    dec.aff=Some(aff);
    Ok(())
}

pub(super) fn finish(dec:&mut Decoder)->R<()> {
    filter_row(dec,dec.pic.height_mbs as usize/2-1)
}

/// Where the second field of a picture begins among the NAL units of an access unit, or
/// their number. What stands between the slices of both fields belongs to the second one.
///
/// A slice that begins at macroblock 0 is not enough to tell: one of a redundant picture
/// does so too. What cannot be read here is left to the decoding of the picture, which
/// says what is wrong with it.
pub(super) fn second_field(nals:&[&[u8]],sps_map:&mut HashMap<u32,Sps>,pps_map:&mut HashMap<u32,Pps>)->R<usize> {
    let Some(at)=nals.iter().position(|nal| matches!(nal[0]&31,1|5)) else {return Ok(nals.len());};
    for nal in &nals[..at] {add_inband_params(nal,sps_map,pps_map)?;}
    let pps=peek_pps_id(head(nals[at])).ok().and_then(|id| pps_map.get(&id));
    let Some(sps)=pps.and_then(|pps| sps_map.get(&pps.sps_id)) else {return Ok(nals.len());};
    let Some(first)=parity(nals[at],sps) else {return Ok(nals.len());};
    let mut behind=at+1;
    for (i,nal) in nals.iter().enumerate().skip(at+1) {
        if !matches!(nal[0]&31,1|5) {continue;}
        if parity(nal,sps).is_some_and(|other| other!=first) {return Ok(behind);}
        behind=i+1;
    }
    Ok(nals.len())
}

/// More than enough of a slice for the fields in front of its parity.
fn head(nal:&[u8])->&[u8] {&nal[..nal.len().min(64)]}

/// Whether the slice belongs to a bottom field. None if it belongs to a frame.
fn parity(nal:&[u8],sps:&Sps)->Option<bool> {
    if sps.frame_mbs_only_flag {return None;}
    let data=rbsp_of_nal(head(nal)).ok()?;
    let mut br=BitReader::new(&data);
    for _ in 0..3 {br.ue().ok()?;} // first_mb_in_slice, slice_type, pic_parameter_set_id
    if sps.separate_colour_plane_flag {br.bits(2).ok()?;}
    br.bits(sps.log2_max_frame_num_minus4+4).ok()?;
    let is_field=br.bit().ok()?==1;
    let is_bottom=br.bit().ok()?==1;
    is_field.then_some(is_bottom)
}

impl Task {
    pub(super) fn is_field(&self)->bool {
        !self.sps.frame_mbs_only_flag && self.slices[0].header.field_pic
    }

    pub(super) fn check_field(&self,next:&Self)->R<()> {
        let a=&self.slices[0].header;
        let b=&next.slices[0].header;
        if !b.field_pic || a.bottom_field==b.bottom_field || a.frame_num!=b.frame_num ||
            self.sps.id!=next.sps.id || self.pool.size!=next.pool.size ||
            self.sps.display_size()!=next.sps.display_size() || b.is_idr {
            return Err(invalid_bitstream("expected a complementary field with matching frame number and dimensions"));
        }
        Ok(())
    }

    pub(super) fn run_fields(self,second:Self)->R<Decoded> {
        let bottom=self.slices[0].header.bottom_field;
        let mut a=self.run_picture()?;
        let b=second.run_picture()?;
        let mut planes=[a.samples.planes()?,b.samples.planes()?];
        if bottom {planes.swap(0,1);}
        let w=a.crop.src_w;
        let h=planes[0][0].len()/w;
        let pool=Arc::new(dpb::Pool::new((w,2*h),planes[0][1].is_empty()));
        let mut picture=Picture::new(&pool);
        for (i,dst) in [&mut picture.luma,&mut picture.cb,&mut picture.cr].into_iter().enumerate() {
            let stride=if i==0 {w} else {w/2};
            for (y,row) in dst.chunks_exact_mut(stride).enumerate() {
                let start=y/2*stride;
                row.copy_from_slice(&planes[y%2][i][start..start+stride]);
            }
        }
        a.frame.height*=2;
        a.crop.h*=2;
        a.crop.top*=2;
        a.samples=dpb::Samples::Own(picture);
        Ok(a)
    }
}

fn access_units(data:&[u8])->R<(Config,Vec<AccessUnitIn>)> {
    let first=start_code(data).ok_or_else(||invalid_bitstream("no Annex B start code"))?;
    if data[..first].iter().any(|&b| b!=0) {return Err(invalid_bitstream("nonzero data before first start code"));}
    let mut config=Config {sps:Vec::new(),pps:Vec::new(),nal_length_size:4};
    let mut rest=&data[first+3..];
    let mut units=Vec::new();
    let mut au=Vec::new();
    let mut picture=false;
    loop {
        let end=start_code(rest).unwrap_or(rest.len());
        let mut nal=&rest[..end];
        while nal.last()==Some(&0) {nal=&nal[..nal.len()-1];}
        let kind=nal_type_of(nal)?;
        let vcl=matches!(kind,1|5);
        if matches!(kind,2..=4|19..=21) {
            return Err(crate::unsupported("unsupported_profile",&format!("H.264 NAL type {kind} in Annex B input")));
        }
        if picture && (matches!(kind,6..=9|14..=18) ||
            (vcl && BitReader::new(&rbsp_of_nal(nal)?).ue()?==0)) {
            units.push(AccessUnitIn {data:std::mem::take(&mut au),pts:0,dts:0});
            picture=false;
        }
        if units.is_empty() && !picture {
            if kind==7 {config.sps.push(nal.to_vec());}
            if kind==8 {config.pps.push(nal.to_vec());}
        }
        picture|=vcl;
        let len=u32::try_from(nal.len()).map_err(|_|invalid_bitstream("oversized Annex B NAL unit"))?;
        au.extend(len.to_be_bytes());
        au.extend_from_slice(nal);
        if end==rest.len() {break;}
        rest=&rest[end+3..];
    }
    if picture {units.push(AccessUnitIn {data:au,pts:0,dts:0});}
    if units.is_empty() || config.sps.is_empty() || config.pps.is_empty() {
        return Err(invalid_bitstream("Annex B input needs pictures and initial parameter sets"));
    }
    Ok((config,units))
}

/// Read one Annex B sequence and deliver complete frames in display order.
/// Complementary fields share the source index of the first coded field.
pub fn decode_annex_b(data:&[u8],mut sink:impl FnMut(DecodedFrame)->R<()>)->R<()> {
    let (config,units)=access_units(data)?;
    let mut sequence=Sequence::new("h264",&config,false,1,None)?;
    let mut units=units.into_iter();
    let mut waiting:Vec<(i32,DecodedFrame)>=Vec::new();
    let mut output=|q:&mut Vec<(i32,DecodedFrame)>| {
        let i=q.iter().enumerate().min_by_key(|(_,p)| (p.0,p.1.source_index)).unwrap().0;
        sink(q.swap_remove(i).1)
    };
    let mut last=None;
    while let Some(unit)=units.next() {
        let mut task=sequence.prepare_picture(&split_nals(&unit.data,4)?,0,dpb::WHOLE)?;
        if task.is_field() {
            let unit=units.next().ok_or_else(|| invalid_bitstream("missing complementary field"))?;
            let second=sequence.prepare_picture(&split_nals(&unit.data,4)?,0,dpb::WHOLE)?;
            task.check_field(&second)?;
            task.second=Some(Box::new(second));
        }
        let poc=task.second.as_ref().map_or(task.poc,|other| task.poc.min(other.poc));
        if task.slices[0].header.is_idr {
            while !waiting.is_empty() {output(&mut waiting)?;}
            last=None;
        }
        if last.is_some_and(|prev| poc<prev) {
            return Err(invalid_bitstream("H.264 picture exceeds the reorder window"));
        }
        let mut frame=task.run()?.into_frame()?;
        frame.pts=i64::from(poc);
        waiting.push((poc,frame));
        if waiting.len()>16 {
            last=waiting.iter().map(|p| p.0).min();
            output(&mut waiting)?;
        }
    }
    while !waiting.is_empty() {output(&mut waiting)?;}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_in_raster_order() {
        let addresses:Vec<_>=(0..6).flat_map(|i| [raster(i,3,false),raster(i,3,true)]).collect();
        assert_eq!(addresses,[0,3,1,4,2,5,6,9,7,10,8,11]);
    }

    #[test]
    fn fields_keep_row_parity_in_all_planes() {
        let pool=Arc::new(dpb::Pool::new((32,64),false));
        let mut frame=Picture::new(&pool);
        let mut field=Picture::new(&Arc::new(dpb::Pool::new((32,32),false)));
        for (i,p) in [&mut frame.luma,&mut frame.cb,&mut frame.cr].into_iter().enumerate() {
            for (row,line) in p.chunks_exact_mut(if i==0 {32} else {16}).enumerate() {
                line.fill((i*64+row) as u8);
            }
        }
        for bottom in [true,false] {
            prepare_edges(&frame,&mut field,3,bottom);
            let parity=bottom as u8;
            assert_eq!(field.luma[16*32+15],32+parity);
            assert_eq!(field.cb[7*16+8],78+parity);
            assert_eq!(field.cr[15*16+7],158+parity);
            field.cb[8*16+8]=253+parity;
            weave(&mut frame,&mut field,3,bottom);
        }
        assert_eq!(frame.cb[16*16+8],253);
        assert_eq!(frame.cb[17*16+8],254);
    }

    #[test]
    fn refuse_incomplete_start_codes_and_missing_headers() {
        for data in [&[][..], &[0,0,1], &[0,0,1,0x65], &[0,0,1,0x67,0x4d], &[4,0,0,1,9]] {
            assert!(decode_annex_b(data,|_| panic!("unexpected picture")).is_err());
        }
    }
}
