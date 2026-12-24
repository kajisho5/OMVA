# OMVA Conformance Fixture Ledger

| Item | Content |
|---|---|
| Document name | OMVA Conformance Fixture Ledger |
| Version | 0.1-draft correction (2026-12-24) |
| Status | Draft. With this publication the ledger is maintained in this repository (docs/conformance-fixtures.md); the fixture zip is only a distribution convenience. Response to Fable review finding #7 (conformance fixtures are distributed only as a Google Drive zip, so third parties cannot judge conformance) |
| Target | The complete set of fixed input media used by the test suite of the reference implementation kajisho5/OMVA (16 items included in the zip + 8 items for frame tests = 24 items) |
| Regeneration script | `tests/fixtures-regen.sh` (in this repository; regenerates and verifies SHA-256 in one run) |
| Prerequisite environment | ffmpeg 8.1.2 (libavformat 62.12.102, libx264 core 164 r3108). Fixture byte sequences are fixed as the result of generation in this environment |

## 1. Purpose of this document

- Conformance judgment for each component specification (e.g., probe spec §10 "Fixture Matching") assumes a complete match against the expected output for a fixed input. However, the fixed inputs themselves were distributed only as a Google Drive zip, so a third party without the zip could not reproduce the conformance judgment (Fable review finding #7). With the publication of this document, the statement in probe spec §10, "Fixture storage: ... stored in the Google Drive 'OMVA Test Fixtures.zip'," is replaced by the method of this document (reproduction via generation command + SHA-256)
- This document defines, for each fixture, the "file name," "generation command," "SHA-256," and "what it is used to verify" as canonical. The zip is merely a convenience for distribution; the canonical source is this document
- Normative wording: provisions in this document written as "**must**" are mandatory conditions for using a fixture in conformance judgment

## 2. Assumptions about reproducibility

- All generation commands must be deterministic. On 2026-12-07, it was confirmed by measurement that re-running all commands in this document in the same environment produces matching SHA-256 values (including libx264 encoding)
- The byte sequence of a fixture depends on the generation environment. Because the encoding result can change when the ffmpeg / libx264 version changes, if a comparison fails, first suspect a version difference in the generation environment. The SHA-256 values in this document are for the prerequisite environment (document information table)
- The creation times in mvhd / tkhd / mdhd of the MP4 fixtures are all 0, and they contain no fields that depend on generation time (confirmed by measurement)
- The x264 settings can also be verified from the SEI (`x264 - core 164 ... options:`) within each fixture's bitstream. If the SEI of a regenerated file disagrees with the settings derivable from the commands in this document, that generation differs from the procedure in this document

## 3. Ledger A: fixtures included in the zip (16 items)

Locations are paths relative to `tests/` in the reference implementation repository. Sizes are in bytes.

### 3.1 tests/samples/

| File | Size | Generation command | Purpose (target component and pass criteria) |
|---|---|---|---|
| sample.mp4 | 198,589 | See (A1) below | The primary fixture for probe conformance (probe spec §10 Fixture Matching; the input for the golden output JSON/XML/CSV under tests/samples). AAC decode verification for decode (audio decode spec §12: exact match of sample count, waveform error of at most 64 LSB / RMS of at most 2 LSB). Extraction verification for extract (the output 432 packets must match the input byte-for-byte) |
| sample.mp3 | 160,958 | See (A2) below | probe conformance (MP3 fixture matching). MP3 decode verification for decode (the same criteria as audio decode spec §12) |
| sample.wav | 882,078 | See (A3) below | probe conformance (WAV fixture matching). The reference WAV for decode (the basis for comparison against the ffmpeg decode result) |
| broken.mp4 | 5,000 | See (A4) below | Reproducing a broken input for probe (probe spec §10 "Reproduction": verification of the corrupt_file category, code, and exit code) |

- (A1) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -c:a aac -b:a 96k sample.mp4`
  - SHA-256: `327658b60bd3046cddeedf4567b981b75dcab70e3028739467502a9a825db8c1`
  - The only difference from base.mp4 (§3.2) is the specification of the audio bitrate (`-b:a 96k`). The video packet sequence matches base.mp4 byte-for-byte (confirmed by measurement)
- (A2) `ffmpeg -f lavfi -i sine=frequency=440:duration=10 -c:a libmp3lame -b:a 128k sample.mp3`
  - SHA-256: `5c2a79c7a153484f5a311be3389f69b7dc17e963b656a9b6c256f18f3cae0b93`
- (A3) `ffmpeg -f lavfi -i sine=frequency=440:duration=10 -c:a pcm_s16le sample.wav`
  - SHA-256: `90e0a44cc1a2bad27ab895b716cb56cb85cf00db048ead37f99eec510592b3f4`
- (A4) `head -c 5000 sample.mp4 > broken.mp4` (a cutout of the first 5,000 bytes of sample.mp4 generated in (A1); confirmed by measurement to match the prefix of sample.mp4)
  - SHA-256: `0e2a44bd8ba4f6d8ec049e4b4d627f1218842bb1a394dacbc8437f92161c05a2`

### 3.2 tests/remux/

| File | Size | Generation command | Purpose (target component and pass criteria) |
|---|---|---|---|
| base.mp4 | 164,755 | See (A5) below | The primary fixture for remux (all 16 verification items must be ok; matching every field and matching the size against the ffmpeg `-c copy` output is the pass criterion) |
| dual-audio.mp4 | 252,599 | See (A6) below | Verification of multiple audio tracks (remux / `--track` selection for extract / track selection for decode / preservation of all streams for cut. For extract, the 432 packets of the second audio track must match a `-map 0:a:1` extraction by ffmpeg byte-for-byte) |
| with-subs.mp4 | 165,335 | See (A7) below | Reproduction of an input with a subtitle track (verification that remux / cut / join / extract reject it with `unsupported_format` / `unsupported_track_type`) |

- (A5) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -c:a aac base.mp4`
  - SHA-256: `079d08c1715315e75375ff63ba69efa8a1d3f2be3b18b9eb1690f72876cb97ff`
- (A6) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -f lavfi -i sine=frequency=880:duration=10 -map 0:v -map 1:a -map 2:a -pix_fmt yuv420p -c:v libx264 -c:a aac dual-audio.mp4`
  - SHA-256: `a3b3073e4354bbc908516268a21775219c0d0aeae91417bde1cf4c61a66b8f17`
- (A7) Prepare the subtitle source `subs.srt` (content shown below; identical to the repository's tests/remux/subs.srt, 89 bytes), then run `ffmpeg -i base.mp4 -i subs.srt -c copy -c:s mov_text with-subs.mp4`
  - SHA-256: `214143a54a2acc72c52c96f277002407f16a8b8c9e811de1269e2f6d71baa919`
  - Content of subs.srt (including one trailing newline):
    ```
    1
    00:00:01,000 --> 00:00:04,000
    Hello world

    2
    00:00:05,000 --> 00:00:08,000
    Second line
    ```

### 3.3 tests/cut/

| File | Size | Generation command | Purpose (target component and pass criteria) |
|---|---|---|---|
| cut-src.mp4 | 1,333,530 | See (A8) below | The primary fixture for cut (when a start of 3.2 seconds is specified, the keyframe snap must report `actual_start = 3.000000`; an exact match of 120 frames via framemd5 is the pass criterion). Also the source for generating seg-a / seg-b in join, and an input for extract |
| cut-dual.mp4 | 1,421,374 | See (A9) below | Dual-audio verification for cut (all 3 streams must be preserved; prevents regression of ffmpeg-skill Issue #397) |

- (A8) `ffmpeg -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac cut-src.mp4`
  - SHA-256: `524c5d2092e539e1f56b3d5143ebf03629d5ddfd3f40b99bc8cb1818073af425`
  - Using `-g 30` alone results in `bframes=3` in the SEI, which does not match. The form that includes `bframes=2` (`-g 30 -bf 2`) is correct (determined by measurement)
- (A9) `ffmpeg -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -f lavfi -i sine=frequency=880:duration=10 -map 0:v -map 1:a -map 2:a -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac cut-dual.mp4`
  - SHA-256: `b0b94ae26b45e804be7db3038af13a4e6219fe6efbe34253018f537c4da1d0cf`
  - The video packet sequence and the first audio track match cut-src.mp4 byte-for-byte (confirmed by measurement)

### 3.4 tests/extract/

| File | Size | Generation command | Purpose (target component and pass criteria) |
|---|---|---|---|
| video-only.mp4 | 22,190 | See (A10) below | Reproduction of an input with no audio track (verification that extract / decode reject it with `no_audio_track`) |

- (A10) `ffmpeg -f lavfi -i testsrc=duration=5:size=320x240:rate=15 -pix_fmt yuv420p -c:v libx264 video-only.mp4`
  - SHA-256: `b9554026d3c8d3ccb46cef93aaa09dadedeb4f8f36ae15a43e679dd81045bd67`

### 3.5 tests/join/

| File | Size | Generation command | Purpose (target component and pass criteria) |
|---|---|---|---|
| seg-a.mp4 | 670,418 | See (A11) below | Join-concatenation verification (the output obtained by rejoining with seg-b must pass all 16 verification items as ok; an exact match of 300 frames via framemd5 against the original cut-src.mp4 is the pass criterion) |
| seg-b.mp4 | 664,448 | See (A12) below | Same as above |
| no-audio.mp4 | 387,714 | See (A13) below | Compatibility verification for a video-only input in join (material confirming that the presence or absence of audio does not affect the compatibility judgment) |
| diff-codec.mp4 | 277,507 | **Cannot be regenerated** (§5) | Reproduction of `incompatible_streams` for join (codec mismatch: mpeg4 vs h264) |
| diff-rate.mp4 | 416,799 | **Cannot be regenerated** (§5) | Reproduction of `incompatible_streams` for join (audio sample rate mismatch: 48000 vs 44100) |
| diff-res.mp4 | 88,433 | **Cannot be regenerated** (§5) | Reproduction of `incompatible_streams` for join (resolution mismatch: 320x240 vs 640x480) |

- (A11) Generated with the cut component of the reference implementation: `cut cut-src.mp4 --start 0 --duration 5 --output seg-a.mp4` (cut-src.mp4 must first be generated via (A8). Use a cut component built from the repository with `cargo build --release`, and a probe component is needed in the same directory for verification)
  - SHA-256: `9cb0b12448f6a1a3cfa2573f0bf9228367fa2ce1df669f4b472cd2d5a56472c0`
- (A12) `cut cut-src.mp4 --start 5 --duration 5 --output seg-b.mp4`
  - SHA-256: `7ffb70951eb16714ca2d9b2b6c32eb1733b1a49546b080566a1acc4c06f9dbe4`
  - Concatenating the video packet sequences of seg-a and seg-b produces a byte-for-byte match with the video packet sequence of cut-src.mp4 (confirmed by measurement)
- (A13) `ffmpeg -i cut-src.mp4 -t 3 -map 0:v -c copy no-audio.mp4`
  - SHA-256: `907a1bf5e5cdd0d04304fd15fc3cae9726fff3a67d49963db581821cf76da5c9`
  - The video is a stream copy of the first 92 packets (in decode order) of cut-src.mp4 (confirmed by measurement). The reason specifying 3 seconds yields 92 frames is that B-frame packets are included at decode-time-order boundaries rather than presentation-time boundaries

## 4. Ledger B: fixtures for frame tests (8 items)

These are fixtures generated into a temporary directory at run time by tests/frame/run_tests.py of the reference implementation. The generation steps are canonically defined by the `gen()` function in that script; this document transcribes its expanded form. The common pattern is as follows:

```
ffmpeg -f lavfi -i <lavfi> -frames:v <frame count> -c:v libx264 -profile:v <profile> -pix_fmt yuv420p -bf 0 <additional options> <file>
```

The pass criterion is frame spec §11 (the RGB of the component's output PNG must exactly match "the result of independently applying the color conversion of frame spec §6 to the YUV decoded by ffmpeg").

| File | Size | SHA-256 | lavfi / profile / additional options / frame count | Purpose |
|---|---|---|---|---|
| base_cavlc.mp4 | 42,136 | `f09b72fbf254b6932d9ba8a3a6426678aaba7b2f99f4baa717effba419d21166` | testsrc2=size=320x180:rate=10 / baseline / `-x264opts cabac=0 -g 10 -colorspace smpte170m` / 20 | Pixel match for Baseline / CAVLC. Also used to verify the selection by --time, between, on and behind the pictures (20 pictures, one every 0.1 s, with IDR pictures at the samples 0 and 10) |
| main_cavlc.mp4 | 2,882 | `e527d41fc6fd081c5fea1e8e65c117fa1aabe96fe45d4ae44aea2b3ac35d5941` | smptebars=size=640x360:rate=10 / main / `-x264opts cabac=0 -colorspace smpte170m` / 1 | Pixel match for Main / CAVLC |
| main_cabac.mp4 | 5,498 | `91fd7a067d82270e845191284bb0c34d51f7dfe573d770ac94bb45ce8f3cd6b0` | testsrc2=size=320x240:rate=10 / main / `-colorspace smpte170m` / 1 | Pixel match for Main / CABAC |
| high_854.mp4 | 14,354 | `0c0d8860175749c17e9508e63dddc0374d2de1282cfeae28a888f0d19bf6ec7e` | testsrc2=size=854x480:rate=10 / high / `-colorspace bt709` / 1 | Pixel match for High / CABAC (BT.709 conversion) |
| high_1080.mp4 | 49,608 | `63847cd407597bd6ea4e3af4439a890569eaea0a914ff78738549c6d381ff32f` | testsrc2=size=1920x1080:rate=10 / high / `-colorspace bt709` / 1 | Pixel match for High / CABAC (1920x1080) |
| high_cavlc.mp4 | 11,245 | `7b81cd0706d5a521b265010e76751466f92ca9871d3fe13f137c6282c8cfb03d` | testsrc2=size=640x360:rate=10 / high / `-x264opts cabac=0 -colorspace bt709` / 1 | Pixel match for High / CAVLC |
| full_range.mp4 | 4,016 | `48743b0317be0a1d75d0683108c703310c6a5827e903ccb58935accfa1d8d020` | testsrc2=size=176x144:rate=10 / high / `-color_range pc -colorspace bt709` / 1 | Pixel match of color conversion for full range (PC range) |
| audio.m4a | 9,972 | `f84bcf9b73ca478671aa5b3b8cd6bdab67a571c52d1f78d897f90d68aa5cb7f9` | (not the common video-fixture pattern) `ffmpeg -f lavfi -i sine=frequency=440:duration=1 -c:a aac audio.m4a` | Reproduction of an input with no video track (verification that frame rejects it with `no_video_track`) |

Note: run_tests.py also generates, at run time, crafted.mp4, whose stss names a non-IDR sample, by rewriting that of base_cavlc.mp4 (frame must return the same pictures for both). This is a deterministic transformation from base_cavlc.mp4 (the procedure is described within run_tests.py) and is not included in the ledger of this document. Nor are the movies for the rule of selection (frame spec §4.3). Their pictures appear at times that follow from the commands in run_tests.py, so that the expected result does not depend on their bytes.

## 5. Fixtures that cannot be regenerated (3 items) and an alternative procedure

For the 3 items tests/join/diff-codec.mp4, diff-rate.mp4, and diff-res.mp4, no record of the generation command remains, and the restoration attempt on 2026-12-07 did not succeed in reproducing them byte-for-byte. This document records the properties that could be measured and the parts that could not be restored, and defines an alternative acquisition procedure.

### 5.1 Properties that could be measured

| File | SHA-256 | Measured properties |
|---|---|---|
| diff-codec.mp4 | `aae57695dbb1f0c53c7f44f3f9fe2bc0ff0f9e433d5bfaccbce21a906c4cd7c3` | Video: native mpeg4, 640x480, 30fps, 90 frames (I 8 / P 82), derived from testsrc2 (confirmed by matching decoded frames against testsrc2). Audio: AAC-LC, 44100 Hz mono, sine 440 Hz, 131 packets |
| diff-rate.mp4 | `c68c4ff8e78f90983e625dba85ea3c838d4bd42c22d6f7ab1932b91028c7faef` | Video: a stream copy that matches the first 92 packets (in decode order) of cut-src.mp4 byte-for-byte (the same cutout as §3.5 (A13)). Audio: AAC-LC, 48000 Hz mono, sine 440 Hz, 142 packets |
| diff-res.mp4 | `bfb0ba478489e67b0fb00f52836ce410dc89c785740c85cc8f5221a348fb9913` | Video: H.264 High, 320x240, 30fps, 90 frames. The x264 settings in the SEI correspond to preset veryfast (ref=1, subme=2, trellis=0, rc_lookahead=10, keyint=250). The video content is derived from testsrc2. Audio: the same audio packet sequence as diff-codec.mp4 |

### 5.2 Record of what could not be restored and of the attempts made

- The audio track common to the 3 files matches, at the waveform level, a sine of 440 Hz encoded with ffmpeg's AAC encoder (native), but the packet sequence does not match the generation method used for the other fixtures in this document (encoding the lavfi sine directly). Methods attempted: direct encoding of sine (sample rates 44100 / 48000, changing how the duration is specified, changing the input order, via WAV, via MP3, resampling (swr / soxr), generation via aevalsrc, via NumPy-generated WAV, `-aac_coder fast`. None of these matched the packet sequence. Because no record remains of the processing applied to the audio at generation time (such as whether a filter was involved), it is judged unrecoverable at this time
- For the video of diff-res.mp4, neither direct encoding of testsrc2 at 320x240 nor scaling from 640x480 (attempted with varying filter types and source resolutions) matched the packet sequence
- For the video of diff-codec.mp4, encoding with the default settings of native mpeg4 did not match the packet sequence (the frame-type distribution of I 8 / P 82 matches, but the size sequence differs)

### 5.3 Alternative procedure (normative)

- When using these 3 files for conformance judgment, they must be obtained from the zip ("OMVA Test Fixtures.zip"), and before use the SHA-256 must be confirmed to match the values in §5.1. A file whose hash does not match must not be used as a fixture
- The regeneration script (§6) extracts and verifies these 3 files from the zip when a zip is specified, and reports them as SKIP when no zip is provided

## 6. Regeneration script

- Script name: `fixtures-regen.sh`, placed at `tests/fixtures-regen.sh` in the repository
- Usage: `tests/fixtures-regen.sh [output directory] [fixture zip path]`. If the output directory is omitted, `./omva-fixtures-regen-out` is used; if the zip is omitted, `~/workspace/omva-test-fixtures.zip` is used. The path to the reference implementation used to generate seg-a / seg-b is specified via the environment variable `OMVA_REPO` (default `~/workspace/probe-tool` if omitted)
- The script generates all fixtures from §3 and §4, obtains the 3 items from §5 from the zip, and checks the SHA-256 of all 24 items in total against the values in this document. The result for each item is displayed as `[OK]` / `[NG]` / `[SKIP]`, and the exit code is 1 if even one item fails
- Result of the run on 2026-12-07 (prerequisite environment): all 24 items `[OK]` (21 regenerated + 3 verified from the zip), exit code 0

## 7. Out of scope and open items

- Out of scope: the test suites for decode / loudness / silence / analyze / probe mostly generate their fixtures at run time within each run_tests.py (the procedure is canonically defined by the code itself within the repository). The ledger in this document is limited to "fixtures distributed and stored as fixed files"
- Open items:
  1. Identification of the generation conditions for the 3 items in §5 (the processing applied to the audio and the generation path of the video). Once identified, this document will be revised and they will be moved into Ledger A
  2. The official distribution form of the fixtures. This is now partially resolved: the ledger and script are kept in this repository (docs/conformance-fixtures.md and tests/fixtures-regen.sh). The remaining open part is the official location/operation of the conformance test suite itself, shared with probe spec §13
  3. The procedure for updating the SHA-256 values when the ffmpeg / libx264 version is upgraded (to be revised as a change to the prerequisite environment)

## Change history

| Version | Date | Content |
|---|---|---|
| 0.1-draft | 2026-12-07 | Initial version. Generation commands for 13 of the 16 items included in the zip and for the 8 items used by frame were determined by measurement and compiled into the ledger. For the remaining 3 items (join/diff-*), regeneration is recorded as not possible, along with the measured properties and an alternative procedure. The regeneration script omva-fixtures-regen.sh was also created, and passing verification of all 24 items was confirmed |
| 0.1-draft correction | 2026-12-24 | §4: frame selects the picture on the screen (frame spec 0.3-draft). Purpose of base_cavlc.mp4 and of crafted.mp4. No fixture changes |
