//! Small MP4 files for the unit tests. They are built box by box, so that
//! every field in them is known. And numbers that look random, but are the same
//! in every run.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Random(pub u64);

impl Random {
    /// From 0 to the number below `limit`, which has at most 31 bits.
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % limit
    }

    /// From -1 to 1.
    pub fn value(&mut self) -> f64 {
        self.below(1 << 31) as f64 / (1u64 << 30) as f64 - 1.0
    }

    pub fn one_of<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len() as u64) as usize]
    }
}

pub fn boxed(typ: &[u8; 4], content: &[u8]) -> Vec<u8> {
    [&(content.len() as u32 + 8).to_be_bytes(), &typ[..], content].concat()
}

/// A box with version and flags in front of its content.
pub fn full(typ: &[u8; 4], version: u8, flags: u32, content: &[u8]) -> Vec<u8> {
    boxed(typ, &[&words(&[(version as u32) << 24 | flags]), content].concat())
}

pub fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// The position behind the type of the only box `typ`.
pub fn inside(content: &[u8], typ: &[u8; 4]) -> usize {
    let mut found = (4..content.len()).filter(|&i| content[i..].starts_with(typ));
    let at = found.next().unwrap() + 4;
    assert_eq!(found.next(), None);
    at
}

pub fn put(content: &mut [u8], at: usize, value: u32) {
    content[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

/// Put more boxes at the end of a box. `path` names the boxes around it and
/// itself. No sample may lie at a stated position behind it.
pub fn insert(file: &mut Vec<u8>, path: &[&[u8; 4]], more: &[u8]) {
    let mut end = 0;
    for typ in path {
        let start = inside(file, typ) - 8;
        let size = u32::from_be_bytes(file[start..start + 4].try_into().unwrap());
        put(file, start, size + more.len() as u32);
        end = start + size as usize;
    }
    file.splice(end..end, more.iter().copied());
}

/// A file that is deleted at the end of the test.
pub struct TestFile(PathBuf);

impl TestFile {
    pub fn new(content: &[u8]) -> TestFile {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("omva-test-{}-{number}.mp4", std::process::id()));
        std::fs::write(&path, content).unwrap();
        TestFile(path)
    }

    pub fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    pub fn read(&self) -> Vec<u8> {
        std::fs::read(&self.0).unwrap()
    }
}

impl AsRef<Path> for TestFile {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A sample as a table states it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stated {
    pub size: u32,
    pub duration: u32,
    pub shift: i32,
    pub sync: bool,
}

/// `count` pictures of 512 units in groups of four: one that can be decoded
/// alone, and three that are shown in another order than they are decoded.
/// The media presents the first picture at 1024.
pub fn pictures(count: usize) -> Vec<Stated> {
    let shift = [1024, 1536, 512, 1024];
    let picture = |i: usize| Stated { size: 40 + i as u32, duration: 512, shift: shift[i % 4], sync: i % 4 == 0 };
    (0..count).map(picture).collect()
}

/// `count` frames of sound with 1024 units each.
pub fn frames(count: usize) -> Vec<Stated> {
    (0..count).map(|i| Stated { size: 20 + i as u32 % 5, duration: 1024, shift: 0, sync: true }).collect()
}

#[derive(Clone)]
pub struct TestTrack {
    pub handler: &'static [u8; 4],
    pub entries: Vec<Vec<u8>>,
    /// The sample from which on the second entry applies.
    pub second_from: usize,
    pub timescale: u32,
    pub samples: Vec<Stated>,
    /// Length in units of the movie timescale, media time, and rate.
    pub edits: Vec<(u32, i32, u32)>,
    /// Further boxes in `stbl`.
    pub more: Vec<u8>,
    /// The bytes of the samples, if they have a meaning.
    pub units: Vec<Vec<u8>>,
    /// What tells the bytes of the samples from those of other tracks.
    pub mark: u8,
}

pub const NORMAL: u32 = 0x1_0000;

/// The sample groups which state for `count` samples that a decoder needs
/// `distance` samples in front of them.
pub fn roll(count: u32, distance: i16) -> Vec<u8> {
    let description = [&b"roll"[..], &words(&[2, 1]), &(-distance).to_be_bytes()].concat();
    let assignment = [&b"roll"[..], &words(&[1, count, 1])].concat();
    [full(b"sgpd", 1, 0, &description), full(b"sbgp", 0, 0, &assignment)].concat()
}

/// An item of iTunes with its own name.
pub fn item(name: &str, text: &str) -> Vec<u8> {
    let data = [&[0; 4], text.as_bytes()].concat();
    let name = [full(b"mean", 0, 0, b"com.apple.iTunes"), full(b"name", 0, 0, name.as_bytes())].concat();
    boxed(b"----", &[name, full(b"data", 0, 1, &data)].concat())
}

/// `iTunSMPB`: the units in front of the recording, behind it, and those of
/// the recording itself.
pub fn smpb(priming: u64, padding: u64, length: u64) -> Vec<u8> {
    let text = format!(" 00000000 {priming:08X} {padding:08X} {length:016X}{}", " 00000000".repeat(8));
    item("iTunSMPB", &text)
}

/// The box `udta` with these items of iTunes.
pub fn metadata(items: &[Vec<u8>]) -> Vec<u8> {
    let hdlr = full(b"hdlr", 0, 0, b"\0\0\0\0mdirappl\0\0\0\0\0\0\0\0\0");
    boxed(b"udta", &full(b"meta", 0, 0, &[hdlr, boxed(b"ilst", &items.concat())].concat()))
}

/// A sample entry for H.264 with one SPS and one PPS.
pub fn avc1(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let units = |unit: &[u8]| [&[0, unit.len() as u8], unit].concat();
    let config = [&[1, 66, 0, 30, 0xFF, 0xE1][..], &units(sps), &[1], &units(pps)].concat();
    let mut fields = vec![0; 78];
    fields[7] = 1;
    fields[24..28].copy_from_slice(&[1, 64, 0, 180]);
    boxed(b"avc1", &[&fields[..], &boxed(b"avcC", &config)].concat())
}

pub const SPS: [u8; 6] = [0x67, 66, 0, 30, 0xA0, 1];
pub const PPS: [u8; 4] = [0x68, 0xC0, 2, 3];

/// A sample entry for AAC with 48 kHz and two channels that states `rate` as
/// greatest and average bit rate.
pub fn mp4a(rate: u32) -> Vec<u8> {
    aac([0x11, 0x90], rate)
}

/// A sample entry for AAC with the AudioSpecificConfig `config`.
pub fn aac(config: [u8; 2], rate: u32) -> Vec<u8> {
    let decoder = [&[4, 17, 0x40, 0x15, 0, 0, 0][..], &words(&[rate, rate]), &[5, 2], &config].concat();
    let esds = [&[3, 25, 0, 1, 0][..], &decoder, &[6, 1, 2]].concat();
    let mut fields = vec![0; 28];
    fields[7] = 1;
    fields[17] = 2;
    fields[19] = 16;
    fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
    boxed(b"mp4a", &[&fields[..], &full(b"esds", 0, 0, &esds)].concat())
}

pub fn video(count: usize) -> TestTrack {
    // How long the movie shows a picture, in units of its own timescale.
    let duration = 512 * 48000 / 15360;
    TestTrack {
        handler: b"vide",
        entries: vec![avc1(&SPS, &PPS)],
        second_from: usize::MAX,
        timescale: 15360,
        samples: pictures(count),
        edits: vec![(count as u32 * duration, 1024, NORMAL)],
        more: Vec::new(),
        units: Vec::new(),
        mark: 1,
    }
}

pub fn sound(count: usize) -> TestTrack {
    TestTrack {
        handler: b"soun",
        entries: vec![mp4a(128000)],
        second_from: usize::MAX,
        timescale: 48000,
        samples: frames(count),
        edits: Vec::new(),
        more: Vec::new(),
        units: Vec::new(),
        mark: 2,
    }
}

/// Subtitles that follow each other. `durations` are in thousandths of a
/// second.
#[allow(dead_code)] // Only the tests of the programs use it.
pub fn subtitles(durations: &[u32]) -> TestTrack {
    let line = |&duration: &u32| Stated { size: 12, duration, shift: 0, sync: true };
    TestTrack {
        handler: b"sbtl",
        entries: vec![boxed(b"tx3g", &[0, 0, 0, 0, 0, 0, 0, 1].into_iter().chain([0; 30]).collect::<Vec<u8>>())],
        timescale: 1000,
        samples: durations.iter().map(line).collect(),
        mark: 3,
        ..sound(0)
    }
}

impl TestTrack {
    /// The bytes of the sample `index`. Those of pictures are one NAL unit, those
    /// of subtitles nothing but text.
    pub fn payload(&self, index: usize) -> Vec<u8> {
        if let Some(unit) = self.units.get(index) {
            return unit.clone();
        }
        let Stated { size, sync, .. } = self.samples[index];
        let mut bytes: Vec<u8> = (0..size).map(|i| (i as usize * 7 + index * 31) as u8 ^ self.mark << 6).collect();
        if self.handler == b"sbtl" {
            bytes[..2].copy_from_slice(&(size as u16 - 2).to_be_bytes());
        }
        if self.handler == b"vide" {
            bytes[..4].copy_from_slice(&(size - 4).to_be_bytes());
            bytes[4] = if sync { 0x65 } else { 0x41 };
        }
        bytes
    }

    pub fn data(&self) -> Vec<u8> {
        (0..self.samples.len()).flat_map(|i| self.payload(i)).collect()
    }

    fn trak(&self, id: u32, stbl: &[u8]) -> Vec<u8> {
        // The readers compute it from the samples, which can be longer.
        let length = self.samples.iter().map(|s| s.duration as u64).sum::<u64>() as u32;
        let matrix = words(&[NORMAL, 0, 0, 0, NORMAL, 0, 0, 0, 1 << 30]);
        let place = [&[0; 16][..], &matrix, &words(&[320 << 16, 180 << 16])].concat();
        let mut edts = Vec::new();
        if !self.edits.is_empty() {
            let rows = self.edits.iter().flat_map(|e| words(&[e.0, e.1 as u32, e.2])).collect::<Vec<_>>();
            edts = boxed(b"edts", &full(b"elst", 0, 0, &[&words(&[self.edits.len() as u32]), &rows[..]].concat()));
        }
        let hdlr = full(b"hdlr", 0, 0, &[&[0; 4], &self.handler[..], &[0; 13]].concat());
        let dref = full(b"dref", 0, 0, &[&words(&[1])[..], &full(b"url ", 0, 1, &[])].concat());
        let minf = [&boxed(b"dinf", &dref)[..], &boxed(b"stbl", stbl)].concat();
        let mdhd = full(b"mdhd", 0, 0, &words(&[0, 0, self.timescale, length, 0x55C4_0000]));
        let mdia = [&mdhd[..], &hdlr, &boxed(b"minf", &minf)].concat();
        let tkhd = full(b"tkhd", 0, 3, &[&words(&[0, 0, id, 0, 0])[..], &place].concat());
        boxed(b"trak", &[&tkhd[..], &edts, &boxed(b"mdia", &mdia)].concat())
    }

    fn stsd(&self) -> Vec<u8> {
        full(b"stsd", 0, 0, &[&words(&[self.entries.len() as u32])[..], &self.entries.concat()].concat())
    }

    /// The sample tables, with one chunk per sample from `offset` on.
    fn tables(&self, mut offset: u32) -> Vec<u8> {
        let count = self.samples.len() as u32;
        let table = |typ, rows: Vec<u32>, width| full(typ, 0, 0, &[words(&[rows.len() as u32 / width]), words(&rows)].concat());
        let offsets = self.samples.iter().map(|s| (offset, offset += s.size).0).collect();
        let syncs = (1..=count).filter(|&n| self.samples[n as usize - 1].sync).collect::<Vec<_>>();
        let sizes = self.samples.iter().map(|s| s.size).collect::<Vec<_>>();
        let mut stbl = self.stsd();
        stbl.extend(table(b"stts", self.samples.iter().flat_map(|s| [1, s.duration]).collect(), 2));
        stbl.extend(table(b"ctts", self.samples.iter().flat_map(|s| [1, s.shift as u32]).collect(), 2));
        if syncs.len() < count as usize {
            stbl.extend(table(b"stss", syncs, 1));
        }
        let mut chunks = vec![1, 1, 1];
        if self.second_from < count as usize {
            chunks.extend([self.second_from as u32 + 1, 1, 2]);
        }
        stbl.extend(table(b"stsc", chunks, 3));
        stbl.extend(full(b"stsz", 0, 0, &[words(&[0, count]), words(&sizes)].concat()));
        stbl.extend(table(b"stco", offsets, 1));
        [stbl, self.more.clone()].concat()
    }
}

/// The boxes in `moov` in front of the tracks. The movie timescale is 48000.
pub fn mvhd() -> Vec<u8> {
    let matrix = [NORMAL, 0, 0, 0, NORMAL, 0, 0, 0, 1 << 30];
    let rest = [&[NORMAL, 0x100_0000, 0, 0][..], &matrix, &[0; 6], &[9]].concat();
    full(b"mvhd", 0, 0, &words(&[&[0, 0, 48000, 0][..], &rest].concat()))
}

pub fn ftyp() -> Vec<u8> {
    boxed(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41")
}

/// A file with sample tables: `ftyp`, `mdat`, `moov`.
pub fn progressive(tracks: &[TestTrack]) -> Vec<u8> {
    let data: Vec<u8> = tracks.iter().flat_map(TestTrack::data).collect();
    let (mut file, mut moov) = (ftyp(), mvhd());
    let mut at = file.len() as u32 + 8;
    for (i, track) in tracks.iter().enumerate() {
        moov.extend(track.trak(i as u32 + 1, &track.tables(at)));
        at += track.data().len() as u32;
    }
    file.extend(boxed(b"mdat", &data));
    file.extend(boxed(b"moov", &moov));
    file
}

/// `ftyp` and a `moov` that describes no samples. `trex` holds the defaults
/// of each track: sample entry, duration, size and flags.
pub fn initialization(tracks: &[TestTrack], trex: &[[u32; 4]]) -> Vec<u8> {
    let mut moov = mvhd();
    for (i, track) in tracks.iter().enumerate() {
        let empty = |typ| full(typ, 0, 0, &[0; 4]);
        let tables = [empty(b"stts"), empty(b"stsc"), full(b"stsz", 0, 0, &[0; 8]), empty(b"stco")].concat();
        moov.extend(track.trak(i as u32 + 1, &[track.stsd(), tables, track.more.clone()].concat()));
    }
    let row = |(i, d): (usize, &[u32; 4])| full(b"trex", 0, 0, &words(&[&[i as u32 + 1], &d[..]].concat()));
    moov.extend(boxed(b"mvex", &trex.iter().enumerate().flat_map(row).collect::<Vec<_>>()));
    [ftyp(), boxed(b"moov", &moov)].concat()
}

/// A `moof` box whose content depends on its own size.
pub fn moof(trafs: impl Fn(u32) -> Vec<Vec<u8>>) -> Vec<u8> {
    let build = |size| boxed(b"moof", &[full(b"mfhd", 0, 0, &words(&[1])), trafs(size).concat()].concat());
    build(build(0).len() as u32)
}
