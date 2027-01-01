# Task: AV1 Decoder

Build a decoder for AV1 in `src/av1/`. Large video platforms deliver this format. AV1 defines every sample of every picture exactly, and there are test streams whose checksums are known, so that each step can be checked.

This is a long task. It consists of stages, and each stage ends with tests that pass and a push. Go on with the next stage without asking, until the last one is done.

## Sources

- The standard: "AV1 Bitstream & Decoding Process Specification", as text at https://github.com/AOMediaCodec/av1-spec. The files `06` to `10` describe the syntax, its meaning, the decoding, the parsing and the tables. If you cannot reach it, stop and say so; don't write the decoder from memory. Don't commit it
- The test streams: `https://storage.googleapis.com/aom-test-data/<name>`, each with a file `<name>.md5` that has a checksum for the stream or for each picture. `https://storage.googleapis.com/aom-test-data?prefix=av1-1-b&max-keys=1000` lists them. Don't commit them
- `ffmpeg` 9.1 with SVT-AV1, libaom and dav1d, as `check.py` downloads it, makes further streams and can decode them for a comparison. Running it is fine
- Don't open the source code of a decoder or an encoder, libaom and dav1d included. The pseudo code of the standard is not meant by this: it is the standard

## Files

- `src/av1/mod.rs` and further files in `src/av1/` (new), with unit tests, and one line `pub mod av1;` in `src/lib.rs`
- `examples/av1_decode.rs` (new)
- `tests/av1/run_tests.py` (new)
- `docs/tasks/av1-progress.md` (new): which stages are done, which streams are right, what comes next. Whoever continues the task begins here. Update it with every push
- The state of this task in `docs/tasks/README.md`

Read first: `src/h264.rs` and the files `src/h264_*.rs` (how a video decoder looks here), `docs/video-decode-backend-spec.md` §8 to §10 (exactness, errors, hostile input), `src/parallel.rs`, `src/matroska.rs` (two of the test streams are MKV files).

## Interface

```rust
pub struct Frame {
    /// The number of the temporal unit that it came from, counted from 0.
    pub source_index: u32,
    /// Whether it is a key frame that is shown where it stands.
    pub random_access: bool,
    /// The size of the picture (`UpscaledWidth` and `FrameHeight`), and the one in which it
    /// is meant to be shown (`RenderWidth` and `RenderHeight`).
    pub width: u32,
    pub height: u32,
    pub render_size: (u32, u32),
    pub depth: u32,
    /// How many samples of luma belong to one of chroma, across and down, as a shift.
    pub subsampling: (u32, u32),
    /// One plane if there is no colour, otherwise three, without gaps between the rows.
    pub planes: Vec<Vec<u16>>,
    pub color: crate::h264::ColorInfo,
}

pub struct Decoder { /* … */ }

impl Decoder {
    /// `has_grain` is false for a decoder that leaves out the film grain (§7.18.3).
    pub fn new(has_grain: bool) -> Decoder;
    /// Decode a temporal unit in the low-overhead format (§5.2), as MP4, Matroska and IVF
    /// contain it. A sequence header can also come alone. Returns the pictures that are
    /// shown, in their order.
    pub fn decode(&mut self, unit: &[u8]) -> R<Vec<Frame>>;
}
```

`examples/av1_decode.rs` is `av1_decode <in.ivf> <out.yuv>`: it reads the temporal units of an IVF file and writes the pictures one after another, plane by plane, one byte for a sample of 8 bits and two bytes, little-endian, for more. `av1_decode --md5 <in.ivf>` prints what the files `.md5` contain: find out from the small ones (`av1-1-b8-01-size-16x16`) which bytes are summed up, and say it in the code.

## Stages

1. OBUs, sequence header, frame header, tile groups, references and their states, the order of output. Every stream passes this stage with the right number of pictures of the right size
2. The symbol decoder, all tables, and how they adapt. Take the tables from the text of the standard with a script; nobody can copy 700 kB by hand without a mistake. Check their sizes, and that each distribution rises
3. Blocks, partitions, segmentation, intra prediction with all its modes (filters, palette, chroma from luma, intra block copy), all transforms in all sizes, quantiser matrices, lossless blocks
4. Inter prediction: motion vector prediction, interpolation, scaled references, global and local warps, overlapped blocks, all compound modes and masks
5. Deblocking filter, CDEF, super-resolution, loop restoration
6. Film grain. 10 bits. Pictures without colour. **Now all streams `av1-1-b8-*` and `av1-1-b10-*` are right**
7. Profiles 1 and 2: 4:4:4, 4:2:2, 12 bits. Scalable streams: the operating point 0 (§7.18), as the test streams `22-svc` expect it. Without test streams, compare with what ffmpeg decodes through both dav1d and libaom
8. Hostile input: see below
9. Speed, in a **second pull request** that begins after the first one is merged, or on a branch on top of it: several pictures and several tiles at a time (`std::thread`), loops that the compiler turns into vector instructions. Every result stays the same byte by byte. State the time against `ffmpeg -threads 1` and `ffmpeg` for 1080p and 2160p, 8 and 10 bits, before and after each change. Leave out what gives less than 5 %

Large scale tile decoding (§7.3 and Annex D) is not part of the task. Such streams are `unsupported("…", …)`.

## It Is Done When

1. All streams `av1-1-b8-*` and `av1-1-b10-*` of the list, about 240, give their checksums, with a table in the pull request: stream, pictures, right or not. Those that end with `.orig` don't count
2. `tests/av1/run_tests.py` lets ffmpeg write streams with SVT-AV1 and libaom (8 and 10 bits, several tiles, film grain, screen content, lossless, sizes that are no multiple of 8) and compares every picture with what ffmpeg decodes through dav1d. It runs in less than two minutes, and needs no download but that of ffmpeg
3. Unit tests cover what can be known without a stream: each inverse transform against its definition with real numbers, the symbol decoder, the intra modes on simple edges, the tables
4. 20,000 damaged streams (bytes changed, parts missing, repeated or exchanged) end with pictures or a `PErr`: no panic, no endless loop, no more memory than the level of the stream allows, each in less than ten seconds. A number in a header never decides about memory before it has been checked
5. What the standard forbids is `corrupt("invalid_bitstream", …)` with the place, and what is not implemented `unsupported(…)` with a code of `docs/error-taxonomy.md`. Never a picture that was guessed. A reference to a picture that is not there is an error
6. `cargo test` and `cargo clippy` are clean, and the other tests still pass
7. The pull request lists at least twenty planted mistakes, spread over all stages, and which test found each, and everything that was not verified

## How to Work

- One branch, `codex/av1-decoder`, and one draft pull request that is opened after stage 1. Push after every stage, and whenever two hours of work would be lost otherwise
- If streams differ, begin with the smallest one. Find the first picture, the first plane and the first block that differ. Write the picture out after each step of the decoding (prediction, deblocking, CDEF, restoration, grain), so that it is clear which one is wrong
- After two corrections that did not help, stop correcting. Read the section of the standard again from its beginning and compare it line by line with the code
- Don't report a stage as done while one of its streams is wrong. List it with what is known about it, and go on
