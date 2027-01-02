//! FFV1 parameters and container configuration records (RFC 9043 §§4.1–4.3).
use super::{bad, invalid, range::{Reader, Writer, DEFAULT}, Format};
use crate::{unsupported, R};

#[derive(Clone)]
pub(super) struct Params {
    pub(super) version: u8,
    pub(super) micro: u32,
    pub(super) coder: u8,
    pub(super) table: [u8; 256],
    pub(super) rgb: bool,
    pub(super) depth: u8,
    pub(super) chroma: bool,
    pub(super) hsub: u8,
    pub(super) vsub: u8,
    pub(super) alpha: bool,
    pub(super) cols: usize,
    pub(super) rows: usize,
    pub(super) quant: Vec<[[i32; 256]; 5]>,
    pub(super) initial: Vec<Vec<[u8; 32]>>,
    pub(super) ec: bool,
    pub(super) intra: bool,
}

// Section 4.9.3 uses the IEEE polynomial in MSB order with a zero initial
// remainder and no complement. Process one byte per lookup.
const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut n = 0;
    while n < 256 {
        let mut x = (n as u32) << 24;
        let mut k = 0;
        while k < 8 {
            x = (x << 1) ^ if x >> 31 == 0 { 0 } else { 0x04c11db7 };
            k += 1;
        }
        table[n] = x;
        n += 1;
    }
    table
};

pub(super) fn crc(data: &[u8]) -> u32 {
    let mut x = 0_u32;
    for &v in data {
        x = (x << 8) ^ CRC[((x >> 24) as u8 ^ v) as usize];
    }
    x
}

fn quantization(bits: &mut Reader<'_>, tables: &mut [[i32;256];5]) -> R<usize> {
    let mut scale = 1;
    for table in tables {
        let mut state = [128;32];
        let mut count = 0;
        let mut k = 0;
        while k < 128 {
            let len = bits.symbol(&mut state, false)? as usize + 1;
            if len > 128-k { return Err(bad("quantization run exceeds half table")); }
            table[k..k+len].fill(scale * count);
            count += 1;
            k += len;
        }
        for k in 1..128 { table[256-k] = -table[k]; }
        table[128] = -table[127];
        // The product is odd. Checking each factor bounds the next
        // multiplication as well as the number of initial states.
        scale *= 2*count-1;
        if scale > 65535 { return Err(bad("quantization set exceeds 32768 contexts")); }
    }
    Ok((scale as usize).div_ceil(2))
}

pub(super) fn parse(bits: &mut Reader<'_>, configuration: bool) -> R<Params> {
    let mut state = [128;32];
    let version = bits.symbol(&mut state, false)?;
    if !matches!(version, 0|1|3) {
        return Err(unsupported("unsupported_profile", &format!("FFV1 version {version}")));
    }
    if configuration != (version == 3) {
        return Err(bad("parameter location does not match FFV1 version"));
    }
    let micro = if configuration {
        let v = bits.symbol(&mut state, false)?;
        if v < 4 { return Err(unsupported("unsupported_profile", "FFV1 experimental version 3")); }
        // Future micro-versions remain compatible with the stable syntax.
        v as u32
    } else { 0 };
    let coder = bits.symbol(&mut state, false)?;
    if coder > 2 { return Err(unsupported("unsupported_element", "FFV1 reserved entropy coder")); }
    let mut table = DEFAULT;
    if coder == 2 {
        for item in &mut table[1..] {
            let delta = bits.symbol(&mut state, true)?;
            *item = u8::try_from(i64::from(*item) + i64::from(delta))
                .map_err(|_| bad("custom range transition outside 0..255"))?;
        }
    }
    let rgb = match bits.symbol(&mut state, false)? {
        0 => false, 1 => true,
        _ => return Err(unsupported("unsupported_element", "FFV1 reserved colour space")),
    };
    let depth = if version == 0 { 8 } else { bits.symbol(&mut state, false)? };
    let depth = match depth {
        0 => 8, // §4.2.7 recommends this interpretation for older encoders.
        1..=16 => depth as u8,
        _ => return Err(unsupported("unsupported_bit_depth", "FFV1 depth exceeds 16")),
    };
    let chroma = bits.bit(&mut state[0])?;
    let hsub = bits.symbol(&mut state, false)?;
    let vsub = bits.symbol(&mut state, false)?;
    let alpha = bits.bit(&mut state[0])?;
    if hsub > 4 || vsub > 4 || rgb && (!chroma || hsub != 0 || vsub != 0) {
        return Err(unsupported("unsupported_chroma_format", "FFV1 colour space or sampling factors"));
    }
    let (cols, rows, sets) = if configuration {
        (bits.symbol(&mut state, false)? as usize + 1,
         bits.symbol(&mut state, false)? as usize + 1,
         bits.symbol(&mut state, false)? as usize)
    } else { (1,1,1) };
    if !(1..=8).contains(&sets) { return Err(bad("quantization table set count outside 1..8")); }
    let mut quant = Vec::with_capacity(sets);
    let mut counts = Vec::with_capacity(sets);
    for _ in 0..sets {
        let mut tables = [[0;256];5];
        counts.push(quantization(bits, &mut tables)?);
        quant.push(tables);
    }
    let mut initial = Vec::with_capacity(sets);
    let mut deltas = [[128;32];32];
    for n in counts {
        let coded = configuration && bits.bit(&mut state[0])?;
        let mut previous = [128_u8;32];
        let mut states = Vec::with_capacity(n);
        for _ in 0..n {
            if coded {
                for (v, ctx) in previous.iter_mut().zip(&mut deltas) {
                    *v = v.wrapping_add(bits.symbol(ctx, true)? as u8);
                }
            }
            states.push(previous);
        }
        initial.push(states);
    }
    let (ec,intra) = if configuration {
        let ec = bits.symbol(&mut state, false)?;
        let intra = bits.symbol(&mut state, false)?;
        if ec > 1 || intra > 1 { return Err(bad("reserved ec or intra value")); }
        (ec != 0, intra != 0)
    } else { (false,false) };
    Ok(Params { version: version as u8, micro, coder: coder as u8, table, rgb, depth, chroma,
                hsub: hsub as u8, vsub: vsub as u8, alpha, cols, rows, quant, initial, ec, intra })
}

pub(super) fn configuration(data: &[u8]) -> R<Params> {
    if data.len() <= 4 { return Err(bad("short configuration record")); }
    if crc(data) != 0 { return Err(bad("configuration record CRC mismatch")); }
    // Closed termination excludes the parity bytes. Reserved trailing
    // symbols belong to future versions and must be ignored (§4.3.1).
    let mut bits = Reader::new(&data[..data.len()-4])?;
    parse(&mut bits, true)
}

pub(super) fn create(format: &Format, cols: usize, rows: usize, coder: u8) -> R<(Params, Vec<u8>)> {
    format.check()?;
    if cols == 0 || rows == 0 || cols > format.width || rows > format.height || coder > 1
        || coder == 0 && format.depth != 8
    {
        return Err(invalid("encoding slice raster, depth or coder"));
    }
    let mut bits = Writer::new();
    let mut state = [128;32];
    for n in [3,4,i32::from(coder),i32::from(format.rgb),i32::from(format.depth)] {
        bits.symbol(&mut state, false, n);
    }
    bits.bit(&mut state[0], format.chroma);
    bits.symbol(&mut state, false, i32::from(format.hsub));
    bits.symbol(&mut state, false, i32::from(format.vsub));
    bits.bit(&mut state[0], format.alpha);
    for n in [cols-1,rows-1,1] { bits.symbol(&mut state, false, n as i32); }

    // Nine signed classes for each of the first three differences and
    // no dependence on the last two give ceil(9^3 / 2) = 365 contexts.
    for i in 0..5 {
        let runs: &[i32] = if i < 3 { &[1,1,2,5,119] } else { &[128] };
        let mut local = [128;32];
        for &run in runs { bits.symbol(&mut local, false, run-1); }
    }
    bits.bit(&mut state[0], false);
    bits.symbol(&mut state, false, 1);
    bits.symbol(&mut state, false, 1);
    let mut data = bits.finish(false);
    data.extend_from_slice(&crc(&data).to_be_bytes());
    Ok((configuration(&data)?, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format() -> Format {
        Format { width: 17, height: 9, depth: 8, rgb: false, chroma: true,
                 hsub: 1, vsub: 1, alpha: true }
    }

    #[test]
    fn future_micro_version_is_reported_exactly() {
        let mut bits = Writer::new();
        let mut state = [128;32];
        // Version 3, range coding, one monochrome slice and one table set.
        for n in [3,300,1,0,8] { bits.symbol(&mut state,false,n); }
        bits.bit(&mut state[0],false);
        for _ in 0..2 { bits.symbol(&mut state,false,0); }
        bits.bit(&mut state[0],false);
        for n in [0,0,1] { bits.symbol(&mut state,false,n); }
        for _ in 0..5 { bits.symbol(&mut [128;32],false,127); }
        bits.bit(&mut state[0],false);
        for _ in 0..2 { bits.symbol(&mut state,false,1); }
        let mut data = bits.finish(false);
        data.extend_from_slice(&crc(&data).to_be_bytes());
        let decoder = crate::ffv1::Decoder::new(1,1,&data).unwrap();
        assert_eq!(decoder.version().unwrap().1,300);
    }

    #[test]
    fn configuration_crc_and_quantization() {
        let (_,record) = create(&Format { vsub: 0, ..format() },1,1,1).unwrap();
        let parsed = configuration(&record).unwrap();
        assert_eq!((parsed.hsub,parsed.vsub),(1,0));
        assert_eq!(crc(b"123456789"), 0x89a1897f);
        for coder in [0,1] {
            let (p,mut bytes) = create(&format(), 3, 2, coder).unwrap();
            assert_eq!((p.version,p.micro,p.coder,p.depth,p.cols,p.rows), (3,4,coder,8,3,2));
            assert!(p.chroma && p.alpha && p.ec && p.intra && !p.rgb);
            assert_eq!(p.initial, vec![vec![[128;32];365]]);
            let q = &p.quant[0];
            assert_eq!(q[0][..10], [0,1,2,2,3,3,3,3,3,4]);
            assert_eq!((q[1][128],q[1][127],q[2][255],q[3][1]), (-36,36,-81,0));
            assert_eq!(crc(&bytes), 0);
            *bytes.last_mut().unwrap() ^= 4;
            assert!(configuration(&bytes).is_err());
        }
        assert!(create(&format(), 0, 2, 1).is_err());
        assert!(create(&Format {depth:10,..format()}, 3, 2, 0).is_err());
    }

    #[test]
    fn inline_versions_and_custom_table() {
        for version in [0,1] {
            let mut bits = Writer::new();
            let mut state = [128;32];
            bits.symbol(&mut state, false, version);
            bits.symbol(&mut state, false, 2);
            for i in 1..256 { bits.symbol(&mut state, true, -i32::from(i == 128)); }
            bits.symbol(&mut state, false, 1);
            if version == 1 { bits.symbol(&mut state, false, 0); }
            bits.bit(&mut state[0], true);
            bits.symbol(&mut state, false, 0);
            bits.symbol(&mut state, false, 0);
            bits.bit(&mut state[0], false);
            for _ in 0..5 { bits.symbol(&mut [128;32], false, 127); }
            let data = bits.finish(false);
            let error = parse(&mut Reader::new(&data).unwrap(), true).err().unwrap();
            assert!(error.message.contains("location"));
            let p = parse(&mut Reader::new(&data).unwrap(), false).unwrap();
            assert_eq!((p.version,p.coder,p.depth), (version as u8,2,8));
            assert!(p.rgb && p.chroma && !p.alpha && !p.intra && !p.ec);
            assert_eq!(p.table[128], DEFAULT[128]-1);
            assert_eq!(p.initial, vec![vec![[128;32]]]);
        }
    }

    #[test]
    fn delta_prediction_wraps_and_resets_between_sets() {
        let mut bits = Writer::new();
        let mut state = [128;32];
        for n in [3,4,1,0,8] { bits.symbol(&mut state, false, n); }
        bits.bit(&mut state[0], false);
        bits.symbol(&mut state, false, 0);
        bits.symbol(&mut state, false, 0);
        bits.bit(&mut state[0], false);
        for n in [0,0,2] { bits.symbol(&mut state, false, n); }
        for _ in 0..2 {
            let mut local = [128;32];
            bits.symbol(&mut local, false, 0);
            bits.symbol(&mut local, false, 126);
            for _ in 1..5 { bits.symbol(&mut [128;32], false, 127); }
        }
        let mut deltas = [[128;32];32];
        for _ in 0..2 {
            bits.bit(&mut state[0], true);
            for delta in [121,9] {
                for (k,ctx) in deltas.iter_mut().enumerate() {
                    bits.symbol(ctx, true, if k == 4 { -delta } else { delta });
                }
            }
        }
        bits.symbol(&mut state, false, 0);
        bits.symbol(&mut state, false, 1);
        let data = bits.finish(false);
        let p = parse(&mut Reader::new(&data).unwrap(), true).unwrap();
        assert_eq!(p.initial[0], p.initial[1]);
        assert_eq!(p.initial[0][0][0], 249);
        assert_eq!(p.initial[0][1][0], 2);
        assert_eq!(p.initial[0][1][4], 254);
        assert!(p.intra && !p.ec);
    }

    #[test]
    fn reject_oversize_quantization_runs_and_contexts() {
        for oversize_run in [true,false] {
            let mut bits = Writer::new();
            if oversize_run {
                bits.symbol(&mut [128;32], false, 128);
            } else {
                for _ in 0..5 {
                    let mut local = [128;32];
                    for _ in 0..8 { bits.symbol(&mut local, false, 15); }
                }
            }
            let data = bits.finish(false);
            let mut reader = Reader::new(&data).unwrap();
            let err = quantization(&mut reader, &mut [[0;256];5]).unwrap_err();
            assert!(err.message.contains(if oversize_run { "run" } else { "32768" }));
        }
    }
}
