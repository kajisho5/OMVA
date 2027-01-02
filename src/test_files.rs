//! Small MP4 files for the unit tests. They are built box by box, so that
//! every field in them is known. A font of the same kind. And numbers that look random,
//! but are the same in every run.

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

    #[allow(dead_code)]
    /// An empty one whose name ends with `.` and this, for programs that go by the name.
    pub fn ending_with(ending: &str) -> TestFile {
        let mut file = TestFile::new(&[]);
        let path = file.0.with_extension(ending);
        std::fs::rename(&file.0, &path).unwrap();
        file.0 = path;
        file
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

/// The numbers as the 16 bits of each of them.
pub fn halves(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|&value| (value as u16).to_be_bytes()).collect()
}

/// A glyph that consists of outlines: points with whether they lie on the outline.
pub fn outlines(contours: &[&[(i32, i32, bool)]]) -> Vec<u8> {
    let points: Vec<_> = contours.iter().copied().flatten().collect();
    let least = |of: fn(&(i32, i32, bool)) -> i32| points.iter().map(|point| of(point)).min().unwrap();
    let mut glyph = halves(&[contours.len() as i32, least(|p| p.0), least(|p| p.1), 0, 0]);
    let mut end = -1;
    for contour in contours {
        end += contour.len() as i32;
        glyph.extend(halves(&[end]));
    }
    // One instruction, which does not count.
    glyph.extend([0, 1, 0xff]);
    glyph.extend(points.iter().map(|point| point.2 as u8));
    for of in [|p: &(i32, i32, bool)| p.0, |p: &(i32, i32, bool)| p.1] {
        let mut last = 0;
        for point in &points {
            glyph.extend(halves(&[of(point) - last]));
            last = of(point);
        }
    }
    glyph
}

/// A TrueType font with 1000 units in its size.
#[derive(Clone)]
pub struct TestFont {
    /// Descriptions, how far the next one is away, and where the outline begins.
    pub glyphs: Vec<(Vec<u8>, i32, i32)>,
    /// Characters in their order, with the numbers of their glyphs.
    pub characters: Vec<(char, u16)>,
    pub has_long_places: bool,
    /// Whether all characters can be found, and not only the first 65,536.
    pub has_long_characters: bool,
}

impl TestFont {
    pub fn tables(&self) -> Vec<([u8; 4], Vec<u8>)> {
        let (mut glyf, mut places) = (Vec::new(), vec![0]);
        for (description, ..) in &self.glyphs {
            glyf.extend(description);
            glyf.resize(glyf.len().next_multiple_of(4), 0);
            places.push(glyf.len() as u32);
        }
        let loca = if self.has_long_places { words(&places) } else { places.iter().flat_map(|&at| halves(&[at as i32 / 2])).collect() };
        let mut head = vec![0; 54];
        head[18..20].copy_from_slice(&halves(&[1000]));
        head[51] = self.has_long_places as u8;
        let count = self.glyphs.len() as i32;
        let hhea = [vec![0; 34], halves(&[count])].concat();
        let hmtx = self.glyphs.iter().flat_map(|glyph| halves(&[glyph.1, glyph.2])).collect();
        // Each character has a segment of its own.
        let map = if self.has_long_characters {
            let groups: Vec<u8> = self.characters.iter().flat_map(|&(c, glyph)| words(&[c as u32, c as u32, glyph as u32])).collect();
            [halves(&[12, 0]), words(&[16 + groups.len() as u32, 0, self.characters.len() as u32]), groups].concat()
        } else {
            let codes: Vec<i32> = self.characters.iter().map(|c| c.0 as i32).chain([0xffff]).collect();
            let deltas: Vec<i32> = self.characters.iter().map(|c| c.1 as i32 - c.0 as i32).chain([1]).collect();
            let (size, none) = (codes.len() as i32, vec![0; codes.len()]);
            let start = halves(&[4, 16 + 8 * size, 0, 2 * size, 0, 0, 0]);
            [start, halves(&codes), halves(&[0]), halves(&codes), halves(&deltas), halves(&none)].concat()
        };
        let cmap = [halves(&[0, 1, 3, if self.has_long_characters { 10 } else { 1 }]), words(&[12]), map].concat();
        let text: Vec<i32> = "Test".encode_utf16().map(i32::from).collect();
        let name = [halves(&[0, 1, 18, 3, 1, 0x409, 4, 8, 0]), halves(&text)].concat();
        let maxp = [words(&[NORMAL]), halves(&[count])].concat();
        [(b"cmap", cmap), (b"glyf", glyf), (b"head", head), (b"hhea", hhea), (b"hmtx", hmtx), (b"loca", loca), (b"maxp", maxp), (b"name", name)]
            .map(|(tag, table)| (*tag, table))
            .to_vec()
    }

    pub fn file(&self) -> Vec<u8> {
        font_file(&self.tables(), 0)
    }
}

/// A font with these tables. It lies at `start` in the file.
pub fn font_file(tables: &[([u8; 4], Vec<u8>)], start: usize) -> Vec<u8> {
    let mut at = start + 12 + 16 * tables.len();
    let mut file = [words(&[NORMAL]), halves(&[tables.len() as i32, 0, 0, 0])].concat();
    for (tag, table) in tables {
        file.extend(tag);
        file.extend(words(&[0, at as u32, table.len() as u32]));
        at += table.len();
    }
    tables.iter().for_each(|table| file.extend(&table.1));
    file
}

/// A font with an L, an o, which has a hole and is round, a small l, which is an L of
/// half the size, and squares for some Japanese characters.
pub fn font() -> TestFont {
    let l: Vec<_> = [(100, 0), (100, 700), (250, 700), (250, 150), (600, 150), (600, 0)].map(|(x, y)| (x, y, true)).to_vec();
    let square = |from: i32, to: i32| [(from, 0, true), (from, to - from, true), (to, to - from, true), (to, 0, true)];
    let outer = [(100, 250, true), (100, 500, false), (350, 500, true), (600, 500, false), (600, 250, true), (600, 0, false), (350, 0, true), (100, 0, false)];
    let inner = [(200, 250, true), (200, 100, false), (350, 100, true), (500, 100, false), (500, 250, true), (500, 400, false), (350, 400, true), (200, 400, false)];
    let small = [halves(&[-1, 50, 0, 0, 0]), halves(&[0x000b, 2, 0, 0, 0x2000])].concat();
    let glyphs = vec![
        (outlines(&[&square(0, 900)]), 1000, 0),
        (Vec::new(), 400, 0),
        (outlines(&[&l]), 700, 100),
        (outlines(&[&outer, &inner]), 700, 100),
        (small, 350, 50),
        (outlines(&[&square(100, 900)]), 1000, 100),
    ];
    let japanese = "、。々「」うかがっんゞバパ字幕（）".chars().map(|c| (c, 5));
    let characters = [(' ', 1), ('A', 1), ('L', 2), ('l', 4), ('o', 3)].into_iter().chain(japanese).collect();
    TestFont { glyphs, characters, has_long_places: false, has_long_characters: false }
}

/// Outlines in the table `CFF `.
#[derive(Clone, Default)]
pub struct TestCff {
    pub glyphs: Vec<Vec<u8>>,
    /// The subroutines that all parts can call, and those of each part.
    pub shared: Vec<Vec<u8>>,
    pub parts: Vec<Vec<Vec<u8>>>,
    /// To which part each glyph belongs, as the file states it. If this is empty, the font
    /// is one that does not consist of parts.
    pub selection: Vec<u8>,
    /// More entries of the dictionaries of the font and of its parts.
    pub entries: Vec<u8>,
    pub part_entries: Vec<u8>,
}

/// A description of a glyph: numbers and the names of operators. `0x` begins a byte.
pub fn cff_program(text: &str) -> Vec<u8> {
    const NAMES: [(&str, u8); 23] = [
        ("hstem", 1), ("vstem", 3), ("vmoveto", 4), ("rlineto", 5), ("hlineto", 6), ("vlineto", 7), ("rrcurveto", 8), ("callsubr", 10), ("return", 11),
        ("endchar", 14), ("hstemhm", 18), ("hintmask", 19), ("cntrmask", 20), ("rmoveto", 21), ("hmoveto", 22), ("vstemhm", 23), ("rcurveline", 24),
        ("rlinecurve", 25), ("vvcurveto", 26), ("hhcurveto", 27), ("callgsubr", 29), ("vhcurveto", 30), ("hvcurveto", 31),
    ];
    const SECOND: [(&str, u8); 5] = [("dotsection", 0), ("hflex", 34), ("flex", 35), ("hflex1", 36), ("flex1", 37)];
    let mut program = Vec::new();
    for word in text.split_whitespace() {
        let find = |names: &[(&str, u8)]| names.iter().find(|name| name.0 == word).map(|name| name.1);
        if let Some(byte) = word.strip_prefix("0x") {
            program.push(u8::from_str_radix(byte, 16).unwrap());
        } else if let Some(code) = find(&NAMES) {
            program.push(code);
        } else if let Some(code) = find(&SECOND) {
            program.extend([12, code]);
        } else {
            let number: f64 = word.parse().unwrap();
            match number as i32 {
                _ if number.fract() != 0.0 => program.extend([&[255][..], &((number * 65536.0) as i32).to_be_bytes()].concat()),
                small @ -107..=107 => program.push((small + 139) as u8),
                n @ 108..=1131 => program.extend([(247 + (n - 108) / 256) as u8, ((n - 108) % 256) as u8]),
                n @ -1131..=-108 => program.extend([(251 + (-n - 108) / 256) as u8, ((-n - 108) % 256) as u8]),
                n => program.extend([&[28][..], &halves(&[n])].concat()),
            }
        }
    }
    program
}

impl TestCff {
    pub fn table(&self) -> Vec<u8> {
        let list = |objects: &[Vec<u8>]| -> Vec<u8> {
            if objects.is_empty() {
                return halves(&[0]);
            }
            let mut place = 1;
            let mut places = words(&[place]);
            for object in objects {
                place += object.len() as u32;
                places.extend(words(&[place]));
            }
            [halves(&[objects.len() as i32]), vec![4], places, objects.concat()].concat()
        };
        // Places in dictionaries always take five bytes, so that the first ones do not move.
        let entry = |numbers: &[usize], operator: &[u8]| -> Vec<u8> {
            let numbers = numbers.iter().flat_map(|&number| [vec![29], words(&[number as u32])].concat());
            numbers.chain(operator.iter().copied()).collect()
        };
        let has_parts = !self.selection.is_empty();
        let start = |places: [usize; 5]| {
            let [glyphs, size, private, selection, parts] = places;
            let mut font = if has_parts { entry(&[0, 0, 0], &[12, 30]) } else { Vec::new() };
            font.extend(&self.entries);
            font.extend(entry(&[glyphs], &[17]));
            if has_parts {
                font.extend([entry(&[parts], &[12, 36]), entry(&[selection], &[12, 37])].concat());
            } else {
                font.extend(entry(&[size, private], &[18]));
            }
            [vec![1, 0, 4, 4], list(&[b"Test".to_vec()]), list(&[font]), list(&[]), list(&self.shared)].concat()
        };
        let mut rest = list(&self.glyphs);
        let first = start([0; 5]).len();
        let mut private = Vec::new();
        for own in &self.parts {
            // The subroutines follow the dictionary that leads to them.
            let dictionary = entry(&[6], &[19]);
            private.push([dictionary.len(), first + rest.len()]);
            rest.extend([dictionary, list(own)].concat());
        }
        let selection = first + rest.len();
        rest.extend(&self.selection);
        let parts = first + rest.len();
        let dictionaries: Vec<_> = private.iter().map(|place| [self.part_entries.clone(), entry(place, &[18])].concat()).collect();
        rest.extend(list(&dictionaries));
        [start([first, private[0][0], private[0][1], selection, parts]), rest].concat()
    }
}

/// The tables of the font of [`font`] with its outlines in `CFF `.
pub fn cff_font() -> Vec<([u8; 4], Vec<u8>)> {
    let square = |from: i32| format!("{from} 0 rmoveto {0} vlineto {0} hlineto -{0} vlineto endchar", 900 - from);
    let l = "100 0 rmoveto 700 vlineto 150 hlineto -550 vlineto 350 hlineto -150 vlineto endchar";
    // Nearly circles.
    let o = "100 250 rmoveto 138 112 112 138 138 112 -112 -138 -138 -112 -112 -138 -138 -112 112 138 vhcurveto \
             100 hmoveto -83 67 -67 83 83 67 67 83 83 -67 67 -83 -83 -67 -67 -83 vhcurveto endchar";
    let small = "50 0 rmoveto 350 vlineto 75 hlineto -275 vlineto 175 hlineto -75 vlineto endchar";
    let glyphs = [&square(0), "endchar", l, o, small, &square(100)].map(cff_program).to_vec();
    let outlines = TestCff { glyphs, parts: vec![Vec::new()], ..TestCff::default() }.table();
    let others = font().tables().into_iter().filter(|table| !matches!(&table.0, b"glyf" | b"loca"));
    others.chain([(*b"CFF ", outlines)]).collect()
}
