# Task: FLAC Decoder

Build a decoder for FLAC in `src/flac.rs`. FLAC is lossless, so there is exactly one right result, and every file carries a checksum of it. The maintainer connects the decoder to the programs afterwards.

## Source

RFC 9639, "Free Lossless Audio Codec (FLAC)": https://www.rfc-editor.org/rfc/rfc9639. This is the only source. If you cannot reach it, stop and say so; don't write the decoder from memory. The files of its examples are at https://github.com/ietf-wg-cellar/flac-specification (`example_1.flac` to `example_3.flac`). Don't open the source code of a decoder or an encoder.

## Files

- `src/flac.rs` (new), with its unit tests, and one line `pub mod flac;` in `src/lib.rs`
- `examples/flac_decode.rs` (new)
- `tests/flac/run_tests.py` (new)
- The state of this task in `docs/tasks/README.md`

Read first: `src/bits.rs` (the bit reader, which you can use), `src/mp3.rs` (how a decoder looks here), `src/lib.rs` (errors), `tests/decode/run_tests.py` (how an acceptance test looks here).

## Interface

```rust
/// The block STREAMINFO.
pub struct StreamInfo { /* all its fields, public: block sizes, frame sizes, sample rate, channels, bits per sample, number of samples, MD5 */ }

impl StreamInfo {
    /// Read the 34 bytes of the block, without its header.
    pub fn parse(d: &[u8]) -> R<StreamInfo>;
}

pub struct Decoder { /* … */ }

impl Decoder {
    pub fn new(info: StreamInfo) -> Decoder;
    /// Decode the frame that `frame` consists of, no more and no less, and append its
    /// samples to `out`, which has one vector for each channel.
    pub fn decode(&mut self, frame: &[u8], out: &mut [Vec<i32>]) -> R<()>;
}

/// The metadata and the frames of a `.flac` file: `STREAMINFO`, and the place of each frame.
pub fn frames(file: &[u8]) -> R<(StreamInfo, Vec<std::ops::Range<usize>>)>;
```

MP4 and Matroska hand over single frames, and a `.flac` file is a row of them. That is why both exist. In a `.flac` file, the end of a frame is only certain when its CRC-16 is right and a frame header or the end of the file follows.

`examples/flac_decode.rs` is `flac_decode <in.flac> <out.raw>`: it writes the samples of all channels in turn, signed, little-endian, in the smallest whole number of bytes that holds a sample. These are the bytes that the MD5 of the file is about.

## What Has to Work

- All of the format: constant, verbatim, fixed and linear predictors of every order, both kinds of Rice codes with escaped partitions, wasted bits, left/side, side/right and mid/side stereo, 1 to 8 channels, 4 to 32 bits per sample, fixed and variable block sizes, every sample rate that a header can state. With 32 bits per sample, a side channel has 33
- The CRC-8 of a header and the CRC-16 of a frame are checked. A wrong one is `corrupt("invalid_bitstream", …)`
- What the RFC forbids or reserves is an error, never a guess
- A frame that contradicts `STREAMINFO` in its sample rate, channels or bits per sample is an error. If the block states the number of samples, `flac_decode` refuses a file with more or fewer

## It Is Done When

1. `tests/flac/run_tests.py` lets ffmpeg write files with 1, 2, 6 and 8 channels, with 16 and 24 bits, at 8, 44.1, 48, 96 and 192 kHz, with compression levels 0, 5, 8 and 12, of silence, a sine, noise at full scale and a recording-like mixture. For each of them the output of `flac_decode` has the MD5 that the file states (calculate it with Python's `hashlib`), and is byte by byte what was encoded
2. What ffmpeg cannot write (32 bits, variable block sizes, escaped partitions, every order and partition order, wasted bits) is covered by unit tests with frames that the test builds itself, and by the three examples of the RFC, byte by byte
3. If you can download them: the 64 files in `subset` of https://github.com/ietf-wg-cellar/flac-test-files (440 MB in all) give their MD5, those in `uncommon` and `faulty` the right samples or a reasoned error. Its `README.txt` files say what is special about each. List those that did not give their MD5, and why. Don't commit any of them
4. 5,000 damaged files (bytes changed, cut off) end with a result or a `PErr`, without a panic, in less than a second each. A single changed byte within a frame is always noticed
5. `cargo test` and `cargo clippy` are clean, and the other tests still pass
6. The pull request lists the planted mistakes that the tests found, and everything that was not verified
