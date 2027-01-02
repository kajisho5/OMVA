//! Annex C verifier for the encoder's single-sequence frame-picture streams.
use super::{bad,R,video::RATES};

#[derive(Clone,Copy,Debug)]
pub struct BufferReport {
    pub capacity_bits:u64,
    pub peak_bits:u64,
    pub minimum_after_removal_bits:u64,
    pub pictures:usize,
    pub constant:bool,
}

fn field(bytes:&[u8],start:usize,n:usize) -> u64 {
    let mut v = 0;
    for i in start..start+n { v = v*2+u64::from(bytes[i/8]>>(7-i%8)&1); }
    v
}

/// Re-read the signalled buffer, peak rate, time base, delays and picture
/// boundaries. This verifies the schedule produced by Stream, including
/// sequence overhead and final stuffing. It is not a general MPEG parser.
pub fn verify_vbv(data:&[u8]) -> R<BufferReport> {
    if data.len()<34 || data[..4]!=[0,0,1,179] || data[12..16]!=[0,0,1,181] ||
        data[22..26]!=[0,0,1,0] || !data.ends_with(&[0,0,1,183]) {
        return Err(bad("H.262 VBV missing sequence or first picture"));
    }
    // H.262 §§5.3, 6.2.2.1, 6.2.2.3 and 6.3.3. Both marker
    // bits are mandatory. A matrix would move the extension beyond
    // offset 12, so its contents cannot be used as timing fields.
    if data[10]&32==0 || data[19]&1==0 {
        return Err(bad("H.262 VBV missing sequence or extension marker bit"));
    }
    if data[11]&7!=0 {
        return Err(bad("H.262 VBV constrained flag or unexpected quantiser matrix"));
    }
    let code = data[7]&15;
    if !(1..=8).contains(&code) || data[16]>>4!=1 || data[21]!=0 {
        return Err(bad("H.262 VBV time base or extension mismatch"));
    }
    let (num,den) = RATES[code as usize-1];
    let rate = (field(data,64,18)+(field(data,147,12)<<18))*400;
    let cap = (field(data,83,10)+(field(data,160,8)<<10))*16384;
    if rate==0 || cap==0 { return Err(bad("H.262 VBV zero rate or capacity")); }
    let delay = field(data,26*8+13,16);
    let constant = delay!=65535;
    let mut out = BufferReport { capacity_bits:cap,peak_bits:0,minimum_after_removal_bits:cap,pictures:0,constant };
    let mut start = 22;
    let mut spacing = None;
    // Use exact fractions of a bit. Each removal occurs one frame period
    // after the preceding one, including B pictures in decoding order.
    let unit = u128::from(num)*90000;
    let total = data.len() as u128*8*unit;
    let mut remaining = total;
    let capacity = u128::from(cap)*unit;
    let mut available = capacity;
    for end in data.windows(4).enumerate().skip(26).filter_map(|(i,b)| (b==[0,0,1,0]).then_some(i))
        .chain(std::iter::once(data.len())) {
        if end-start<8 || field(data,(start+4)*8+13,16)!=delay {
            return Err(bad("H.262 VBV truncated picture or changing delay"));
        }
        let prefix = if start==22 { 22 } else { 0 };
        let bits = (end-start+prefix) as u128*8*unit;
        if constant {
            // Equal delay and picture spacing imply a constant R(n) per C.3.1.
            // The final sequence end code belongs to the last picture.
            let width = end-start-usize::from(end==data.len())*4;
            if spacing.get_or_insert(width)!=&width { return Err(bad("H.262 CBR picture spacing changed")); }
            let scaled_rate = width as u128*8*u128::from(num);
            if scaled_rate>u128::from(rate)*u128::from(den) { return Err(bad("H.262 VBV input exceeds header rate")); }
            // With fractional NTSC rates, work in units of 1/(den*90000) bit.
            let weight = u128::from(den)*90000;
            let before = (prefix+4) as u128*8*weight+scaled_rate*u128::from(delay);
            let need = (end-start+prefix) as u128*8*weight;
            let before = before.min(remaining/unit*weight);
            if before>u128::from(cap)*weight || before<need { return Err(bad("H.262 constant-rate VBV violation")); }
            out.peak_bits = out.peak_bits.max(before.div_ceil(weight) as u64);
            out.minimum_after_removal_bits = out.minimum_after_removal_bits.min(((before-need)/weight) as u64);
        } else {
            // At Rmax the input stops whenever the buffer is full.
            available = available.min(remaining);
            if bits>available { return Err(bad("H.262 variable-rate VBV underflow")); }
            out.peak_bits = out.peak_bits.max(available.div_ceil(unit) as u64);
            available-=bits;
            out.minimum_after_removal_bits = out.minimum_after_removal_bits.min((available/unit) as u64);
            available = capacity.min(available+u128::from(rate)*u128::from(den)*90000);
        }
        remaining-=bits;
        out.pictures+=1;
        start = end;
    }
    Ok(out)
}
