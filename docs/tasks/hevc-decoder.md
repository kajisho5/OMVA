# Task: HEVC Decoder

Build a decoder for HEVC (H.265) in `src/hevc/`. Phones and cameras record in this format. HEVC defines every sample of every picture exactly, and the standard comes with test streams whose checksums are known, so that each step can be checked.

This is a long task. It consists of stages, and each stage ends with tests that pass and a push. Go on with the next stage without asking, until the last one is done.

## Sources

- The standard: Rec. ITU-T H.265 (01/2026), free of charge: `https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.265-202601-I!!PDF-E&type=items`. If you cannot reach it, stop and say so; don't write the decoder from memory. Don't commit it
- The test streams: `https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/`. `HEVC_v1/` has 147 archives, `RExt/` has those for more colours and bits. Each contains a stream and, as a rule, the MD5 of the decoded pictures or a text that says how to check them. Don't commit them
- Streams also contain the SEI message "decoded picture hash" (Annex D), with a checksum of each picture. It tells in which picture and in which colour plane a defect begins. Use it from the first day
- `ffmpeg` 9.1 with x265, as `check.py` downloads it, makes further streams and can decode them for a comparison. Running it is fine
- Don't open the source code of a decoder or an encoder, the reference software HM included

## Files

- `src/hevc/mod.rs` and further files in `src/hevc/` (new), with unit tests, and one line `pub mod hevc;` in `src/lib.rs`
- `examples/hevc_decode.rs` (new)
- `tests/hevc/run_tests.py` (new)
- `docs/tasks/hevc-progress.md` (new): which stages are done, which streams are right, what comes next. Whoever continues the task begins here. Update it with every push
- The state of this task in `docs/tasks/README.md`

Read first: `src/h264.rs` and the files `src/h264_*.rs` (how a video decoder looks here), `docs/video-decode-backend-spec.md` §8 to §10 (exactness, errors, hostile input), `src/bits.rs`, `src/parallel.rs`. Copy what you need from the H.264 decoder into `src/hevc/`; don't change it.

## Interface

```rust
pub struct Frame {
    /// The number of the access unit that it came from, counted from 0.
    pub source_index: u32,
    /// Whether decoding can begin with its access unit (an IRAP picture).
    pub random_access: bool,
    /// The size after the conformance window has been applied.
    pub width: u32,
    pub height: u32,
    /// Bits per sample of luma and of chroma.
    pub depths: [u32; 2],
    /// `chroma_format_idc`: 0 to 3.
    pub chroma_format: u32,
    /// One plane for 4:0:0, otherwise three, without gaps between the rows.
    pub planes: Vec<Vec<u16>>,
    pub color: crate::h264::ColorInfo,
    /// The width and the height of a sample, if the stream states them.
    pub sample_aspect: Option<(u16, u16)>,
}

pub struct Decoder { /* … */ }

impl Decoder {
    pub fn new() -> Decoder;
    /// Decode an access unit, given as its NAL units without start codes and lengths.
    /// Parameter sets can come in the same way, alone or in front of a picture. Returns
    /// the pictures that can be shown now, in the order in which they are shown.
    pub fn decode(&mut self, units: &[&[u8]]) -> R<Vec<Frame>>;
    /// The pictures that are left at the end of the stream.
    pub fn finish(&mut self) -> R<Vec<Frame>>;
}
```

`examples/hevc_decode.rs` is `hevc_decode <in.bit> <out.yuv>`: it splits a byte stream (Annex B) into access units (§7.4.2.4.4) and writes the pictures one after another, plane by plane, one byte for a sample of 8 bits and two bytes, little-endian, for more. `hevc_decode --check <in.bit>` compares every picture with its hash in the stream and names the first one that differs, with its plane.

## Stages

1. NAL units, VPS, SPS, PPS, slice headers, picture order count, reference picture sets, the picture buffer and the order of output (Annex C.5.2). Every stream of `HEVC_v1` passes this stage with the right number of pictures
2. CABAC, the coding quadtree, intra prediction, all transforms, scaling lists, PCM, transform skip, lossless blocks, differences of the quantiser, sign data hiding
3. Inter prediction: merge and AMVP, motion vectors of earlier pictures, interpolation, weighted prediction, long-term references
4. Deblocking filter and sample adaptive offset, with all their switches and limits at slices and tiles
5. Slices, dependent slices, tiles, wavefronts, and decoding that begins at a CRA or BLA picture (pictures that cannot be decoded are not output)
6. Main 10, and different numbers of bits for luma and chroma. **Now all of `HEVC_v1` is right**
7. Range extensions: 4:0:0, 4:2:2 and 4:4:4, up to 16 bits, and the tools of Annex A.3.5. All of `RExt` is right, or there is a reason for each that is not
8. Hostile input: see below
9. Speed, in a **second pull request** that begins after the first one is merged, or on a branch on top of it: several pictures at a time, wavefronts and tiles on several cores (`std::thread`), loops that the compiler turns into vector instructions. Every result stays the same byte by byte. State the time against `ffmpeg -threads 1` and `ffmpeg` for 1080p and 2160p, 8 and 10 bits, before and after each change. Leave out what gives less than 5 %

Scalable, multiview, 3D and screen content extensions are not part of the task. Streams that need them are `unsupported("…", …)`. Of a stream with several layers, the base layer is decoded.

## It Is Done When

1. All 147 streams of `HEVC_v1` give their checksums, with a table in the pull request: stream, pictures, right or not. If an archive has no checksum or a wrong one, the hash messages in the stream decide, and the table says so
2. `tests/hevc/run_tests.py` lets ffmpeg write streams with x265 (8 and 10 bits, 4:2:0, 4:2:2 and 4:4:4, lossless, several slices, wavefronts, with and without B pictures, intra only, sizes that are no multiple of 8) and compares every picture with what ffmpeg decodes. It runs in less than two minutes, and needs no download but that of ffmpeg
3. Unit tests cover what can be known without a stream: each inverse transform against the matrix of the standard, the CABAC tables, the intra modes on simple edges, the derivation of the picture order count and of the reference sets
4. 20,000 damaged streams (bytes changed, parts missing, repeated or exchanged) end with pictures or a `PErr`: no panic, no endless loop, no more memory than the level of the stream allows, each in less than ten seconds. A number in a header never decides about memory before it has been checked
5. What the standard forbids is `corrupt("invalid_bitstream", …)` with the place, and what is not implemented `unsupported(…)` with a code of `docs/error-taxonomy.md`. Never a picture that was guessed. A missing reference picture is an error, apart from the cases in stage 5
6. `cargo test` and `cargo clippy` are clean, and the other tests still pass
7. The pull request lists at least twenty planted mistakes, spread over all stages, and which test found each, and everything that was not verified

## How to Work

- One branch, `codex/hevc-decoder`, and one draft pull request that is opened after stage 1. Push after every stage, and whenever two hours of work would be lost otherwise
- If streams differ, sort them by the tool that they test (their names and texts say it), and begin with the smallest one. Find the first picture, the first plane and the first block that differ
- After two corrections that did not help, stop correcting. Read the section of the standard again from its beginning and compare it line by line with the code
- Write a table of the standard once, with a script from the text of the PDF if possible, and check it by its sums and symmetries
- Don't report a stage as done while one of its streams is wrong. List it with what is known about it, and go on
