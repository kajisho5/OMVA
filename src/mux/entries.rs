//! The sample entries of the output, and whether the samples of two tracks
//! can use the same ones.

use super::{Part, Plan};
use crate::movie::{find, text, Movie, Samples};
use crate::sample_entry::{bit_rates, entry_boxes};
use std::collections::BTreeMap;
use std::ops::Range;

/// The `stsd` box of the track `track` of a movie.
struct Entries<'a> {
    bytes: &'a [u8],
    version: u8,
    sound: bool,
    /// The types of the entries and their positions in `bytes`.
    list: Vec<([u8; 4], Range<usize>)>,
}

impl<'a> Entries<'a> {
    fn of(movie: &'a Movie, track: usize) -> Entries<'a> {
        let track = &movie.tracks[track];
        // The reader refuses a track without this box.
        let (start, end) = find(&track.stbl, b"stsd").map_or((0, 0), |b| (b.hdr_start, b.end));
        let list = track.entries.iter().map(|(typ, at)| (*typ, at.start - start..at.end - start)).collect();
        let sound = track.kind == "audio";
        Entries { bytes: &movie.moov[start..end], version: track.stsd_version, sound, list }
    }

    /// Where the entries state bit rates.
    fn rates(&self) -> Vec<[Range<usize>; 3]> {
        let rates = |(_, at): &([u8; 4], Range<usize>)| {
            let found = bit_rates(&self.bytes[at.clone()], self.version, self.sound).into_iter();
            found.map(|fields| fields.map(|f| f.start + at.start..f.end + at.start)).collect::<Vec<_>>()
        };
        self.list.iter().flat_map(rates).collect()
    }

    /// The box with everything set to 0 that describes the samples of a track and not
    /// how to decode them: bit rates, and the totals of FLAC.
    fn without_totals(&self) -> Vec<u8> {
        let mut bytes = self.bytes.to_vec();
        self.rates().into_iter().flatten().for_each(|field| bytes[field].fill(0));
        self.forget_recording(&mut bytes);
        bytes
    }

    /// Set to 0 in `bytes`, a copy of the box, what STREAMINFO states about all frames
    /// of a recording: the sizes of the smallest and the largest one, the number of
    /// samples, and their MD5. 0 means that it is not known (RFC 9639, §8.2).
    fn forget_recording(&self, bytes: &mut [u8]) {
        for (_, at) in self.list.iter().filter(|(typ, _)| typ == b"fLaC") {
            for (_, from, to) in entry_boxes(&self.bytes[at.clone()], self.version, self.sound).iter().filter(|b| &b.0 == b"dfLa") {
                // Behind the version, the flags and the header of the block.
                let Some(info) = bytes[at.clone()].get_mut(*from..*to).and_then(|d| d.get_mut(8..42)) else { continue };
                info[4..10].fill(0);
                info[13] &= 0xF0;
                info[14..34].fill(0);
            }
        }
    }

    /// The boxes in all entries by their names, and under the name of the
    /// entry the fields in front of them.
    fn parts(&self) -> BTreeMap<String, Vec<u8>> {
        let bytes = self.without_totals();
        let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (typ, at) in &self.list {
            let entry = &bytes[at.clone()];
            let boxes = entry_boxes(entry, self.version, self.sound);
            let fields = boxes.first().map_or(entry.len(), |b| b.1.saturating_sub(8));
            parts.entry(text(typ)).or_default().extend(&entry[8..fields.max(8)]);
            for (name, from, to) in boxes {
                parts.entry(format!("{}/{}", text(typ), text(&name))).or_default().extend(&entry[from..to]);
            }
        }
        parts
    }
}

/// What differs between the sample entries of two tracks, bit rates and the totals of
/// FLAC aside.
/// Empty if the samples of both tracks can use the same entries.
pub fn differences(a: (&Movie, usize), b: (&Movie, usize)) -> Vec<String> {
    let (a, b) = (Entries::of(a.0, a.1), Entries::of(b.0, b.1));
    if a.without_totals() == b.without_totals() {
        return Vec::new();
    }
    let (x, y) = (a.parts(), b.parts());
    let names = x.keys().chain(y.keys().filter(|name| !x.contains_key(*name)));
    let differ: Vec<String> = names.filter(|&name| x.get(name) != y.get(name)).cloned().collect();
    if differ.is_empty() { vec!["stsd".to_string()] } else { differ }
}

/// The `stsd` box for the samples `samples` of `parts`. It is that of the
/// first part. If the parts state different bit rates, it states the greatest
/// buffer, the greatest rate, and the average of all samples. What FLAC states about
/// a whole recording stays only if the output has exactly its samples.
pub(super) fn merged(plan: &Plan, parts: &[Part], samples: &Samples) -> Vec<u8> {
    let all: Vec<Entries> = parts.iter().map(|p| Entries::of(&plan.inputs[p.input], p.track)).collect();
    let mut merged = all[0].bytes.to_vec();
    let mut next = 0;
    let is_whole = parts.iter().all(|p| {
        let follows = (p.input, p.track, p.samples.start) == (parts[0].input, parts[0].track, next);
        next = p.samples.end;
        follows
    });
    if !is_whole || next != plan.source(&parts[0]).samples.count() {
        all[0].forget_recording(&mut merged);
    }
    if all.iter().all(|other| other.bytes == all[0].bytes) {
        return merged;
    }
    let timescale = plan.source(&parts[0]).timescale as u128;
    let bits = samples.bytes(0..samples.count()) as u128 * 8 * timescale;
    let average = bits.checked_div(samples.length() as u128).unwrap_or(0).min(u32::MAX as u128) as u32;
    // The entries are alike except for the rates and totals, so these are at the
    // same place in all of them.
    for [buffer, greatest, mean] in all[0].rates() {
        for field in [buffer, greatest] {
            let value = all.iter().map(|e| &e.bytes[field.clone()]).max().unwrap_or_default().to_vec();
            merged[field].copy_from_slice(&value);
        }
        if all.iter().any(|e| e.bytes[mean.clone()] != all[0].bytes[mean.clone()]) {
            merged[mean].copy_from_slice(&average.to_be_bytes());
        }
    }
    merged
}

/// Whether `stsd` is the box that `parts` need, whatever bit rates and totals it states.
pub(super) fn fits(plan: &Plan, parts: &[Part], written: (&Movie, usize)) -> bool {
    let written = Entries::of(written.0, written.1).without_totals();
    parts.iter().all(|p| Entries::of(&plan.inputs[p.input], p.track).without_totals() == written)
}

/// The bytes of the `stsd` box of a track.
pub(super) fn stated(movie: &Movie, track: usize) -> &[u8] {
    Entries::of(movie, track).bytes
}
