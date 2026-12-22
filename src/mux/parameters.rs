//! The parameter sets of H.264 and HEVC. A decoder takes them from the sample
//! entry, and keeps those that arrive with the pictures until others with the
//! same number replace them. It does not notice where an input ends.

use crate::movie::Movie;
use crate::sample_entry::entry_boxes;
use std::collections::BTreeMap;

/// Parameter sets by the type of their NAL unit and their number.
type Sets = BTreeMap<(u8, u32), Vec<u8>>;

/// Follows which parameter sets a decoder has while it decodes the samples of
/// several inputs with the same sample entry.
pub(super) struct ParameterSets {
    hevc: bool,
    /// How many bytes state the size of a NAL unit in front of it.
    width: usize,
    /// The sets in the sample entry.
    stated: Sets,
    active: Sets,
    /// What the inputs so far have replaced. The first sample of the next
    /// input has to bring it again.
    replaced: Vec<(u8, u32)>,
    mixed: bool,
}

impl ParameterSets {
    /// `None` if the track has neither H.264 nor HEVC, or several sample
    /// entries: a decoder starts anew where the entry changes.
    pub fn of(movie: &Movie, track: usize) -> Option<ParameterSets> {
        let track = &movie.tracks[track];
        let [(_, at)] = &track.entries[..] else { return None };
        let entry = &movie.moov[at.clone()];
        let boxes = entry_boxes(entry, track.stsd_version, track.kind == "audio");
        let (typ, from, to) = *boxes.iter().find(|b| matches!(&b.0, b"avcC" | b"hvcC"))?;
        let (hevc, d) = (&typ == b"hvcC", &entry[from..to]);
        let (width, stated) = if hevc { (d.get(21)?, read_hevc(d)?) } else { (d.get(4)?, read_h264(d)?) };
        let (width, active) = ((width & 3) as usize + 1, stated.clone());
        Some(ParameterSets { hevc, width, stated, active, replaced: Vec::new(), mixed: false })
    }

    /// The samples of another input follow.
    pub fn begin_input(&mut self) {
        let changed = |key: &&(u8, u32)| self.active.get(key) != self.stated.get(key);
        self.replaced = self.stated.keys().filter(changed).copied().collect();
    }

    /// `sample` is the next sample, or at least the start of it: parameter
    /// sets are in front of the picture.
    pub fn read(&mut self, mut sample: &[u8]) {
        while let Some((size, rest)) = sample.split_at_checked(self.width) {
            let size = size.iter().fold(0, |size, &byte| size << 8 | byte as usize);
            let Some((unit, rest)) = rest.split_at_checked(size) else { break };
            if let Some(key) = key(self.hevc, unit) {
                self.replaced.retain(|&other| other != key);
                self.active.insert(key, unit.to_vec());
            }
            sample = rest;
        }
        self.mixed |= !self.replaced.is_empty();
        self.replaced.clear();
    }

    /// Whether an input begins with a picture that would be decoded with
    /// parameter sets of an earlier input.
    pub fn is_mixed(&self) -> bool {
        self.mixed
    }
}

/// The type and the number of a parameter set. `None` for other NAL units.
fn key(hevc: bool, unit: &[u8]) -> Option<(u8, u32)> {
    let first = *unit.first()?;
    let typ = if hevc { first >> 1 & 63 } else { first & 31 };
    if !(if hevc { 32..=34 } else { 7..=8 }).contains(&typ) {
        return None;
    }
    // The number stands near the start. A 3 behind two zero bytes is not part
    // of the content.
    let kept = |&(i, &byte): &(usize, &u8)| byte != 3 || i < 2 || unit[i - 2..i] != [0, 0];
    let content: Vec<u8> = unit.iter().enumerate().take(200).filter(kept).map(|(_, &byte)| byte).collect();
    let mut at = match (hevc, typ) {
        (false, 7) => 32,
        (false, _) => 8,
        (true, 32) => return Some((typ, (content.get(2)? >> 4) as u32)),
        (true, 33) => {
            // Profile, tier and level of the stream and of its sub-layers are
            // in front.
            let layers = (content.get(2)? >> 1 & 7) as usize;
            let flags = |i: usize| content.get(15 + i / 4).map(|b| (b >> (6 - 2 * (i % 4))) as usize & 3);
            let sizes = (0..layers).map(|i| flags(i).map(|f| (f >> 1) * 88 + (f & 1) * 8)).sum::<Option<usize>>()?;
            24 + 96 + if layers > 0 { 16 + sizes } else { 0 }
        }
        (true, _) => 16,
    };
    // Exp-Golomb code.
    let mut bit = || {
        let bit = content.get(at / 8)? >> (7 - at % 8) & 1;
        at += 1;
        Some(bit as u32)
    };
    let mut zeros = 0;
    while bit()? == 0 {
        zeros += 1;
        if zeros > 16 {
            return None;
        }
    }
    let mut value = 1;
    for _ in 0..zeros {
        value = value << 1 | bit()?;
    }
    Some((typ, value - 1))
}

/// Read `count` parameter sets, each with its size in front.
fn read_units(d: &[u8], at: &mut usize, count: usize, hevc: bool, sets: &mut Sets) -> Option<()> {
    for _ in 0..count {
        let size = u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]) as usize;
        let unit = d.get(*at + 2..*at + 2 + size)?;
        *at += 2 + size;
        if let Some(key) = key(hevc, unit) {
            sets.insert(key, unit.to_vec());
        }
    }
    Some(())
}

/// The parameter sets in `avcC`.
fn read_h264(d: &[u8]) -> Option<Sets> {
    let (mut sets, mut at) = (Sets::new(), 6);
    read_units(d, &mut at, (d.get(5)? & 31) as usize, false, &mut sets)?;
    let count = *d.get(at)? as usize;
    at += 1;
    read_units(d, &mut at, count, false, &mut sets)?;
    Some(sets)
}

/// The parameter sets in `hvcC`.
fn read_hevc(d: &[u8]) -> Option<Sets> {
    let (mut sets, mut at) = (Sets::new(), 23);
    for _ in 0..*d.get(22)? {
        let count = u16::from_be_bytes([*d.get(at + 1)?, *d.get(at + 2)?]) as usize;
        at += 3;
        read_units(d, &mut at, count, true, &mut sets)?;
    }
    Some(sets)
}
