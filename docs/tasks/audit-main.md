# User-level audit of main e7df6cc

Tests only. Two separate malformed image cases made **both probe and analyze report success with verified=true**. No confirmed wrong successful video output after accounting for the timeline rules below. This is a sample, not an exhaustive proof.

## Reproduce the four red subtests

Run cargo build --release --bins and put FFmpeg 9.1 and ffprobe on PATH. Then run python3 tests/audit-main/regressions.py. It generates controls and damaged copies, tries both commands on both pairs and expects failure with an error object on each damaged copy.

- PNG. A 4 × 2 RGB image has four pixels per row. Flip byte 19 from 4 to 5, leaving IHDR CRC and compressed data alone. Both programs report width 5. See docs/image-spec.md §4 and W3C PNG Third Edition §5.5. Separate correction in #261.
- JPEG. Encode a 33 × 21 test pattern, then change Nf at SOF0 + 9 from three to four without changing Lf or the three component records. Both programs still accept the frame. T.81 B.2.2 requires Lf = 8 + 3 Nf. Separate correction in #259.

Both controls succeeded. All four subtests fail on unmodified main and the corresponding two pass on each correction branch.

## Randomized exercise

Linux x86-64, pinned FFmpeg n9.1, Python with NumPy, cargo release with overflow checks, LTO off and 16 codegen units. Use an empty scratch folder. Index i uses seed 20270102 + i.

```sh
d=$(mktemp -d)
python3 tests/audit-main/generate.py "$d" 2048
python3 tests/audit-main/survey.py "$d" 2048 > "$d/survey.jsonl"
python3 tests/audit-main/audio.py "$d" 2048 > "$d/audio.txt"
python3 tests/audit-main/tracks.py "$d" 2048 > "$d/tracks.txt"
```

The survey records exit status and observations for review. The separate regression test above asserts the two confirmed defects. All 2048 videos ran through all 14 commands, using WAV for the two WAV readers. Cases included 691 MKV, 649 MP4, 522 MOV and 186 AVI. Video was H.264, HEVC, MPEG-4 Part 2, MPEG-2, VP8, VP9, FFV1 or MJPEG. Audio was AAC, MP3, FLAC or PCM. The set included 428 odd dimensions, 591 variable-rate inputs, 581 rotations, 1171 files with edit lists, 1042 requested audio delays, 487 second audio tracks and 378 subtitle tracks.

| Programs | Successes per program | Evidence |
| --- | ---: | --- |
| probe, analyze | 2048 | Stream counts, dimensions, display dimensions, key times where source packet times matched the recipe |
| black, frame | 1589 | Known two-frame black interval and selected displayed gray samples against FFmpeg, tolerance two levels. 273 unsupported profiles and 186 unsupported codecs |
| faults | 2048 | Report totals and generated leading silence on examined lossless tracks |
| decode, loudness, silence, share | 2048 | PCM, sample count, sample peak, threshold runs, planned section audio and duration. No integrated loudness conformance claim |
| extract, remux, cut, join | 2048 | Video where applicable, presented audio, gap and edit timing. Explicit second-track checks on all 487 and subtitle timing and text on all 378 after removing the default font wrapper |
| convert | 1434 | QP 12 gray reconstruction and PTS. 273 unsupported profiles, 186 unsupported codecs and 155 invalid requests |

Rechecked 199 reader warnings using the demux time base for the FFmpeg raw output. No residual picture warnings. The 2048 additional truncations were refused by probe. A temporary harness changed eight successful report values (two dimensions, fault and black counts, frame time, decoded and measured lengths and share duration). All eight triggered the intended observations.

## Differences that need context

- 407 AAC joins showed a change immediately after the second copy starts. All involved delayed AAC with zero priming hidden. Lengths and offsets matched. All differences were within the first 1024 samples described by docs/cut-extract-join-spec.md §6.2. For case 32, join the file to itself, decode both the original and the join, then compare the second copy at sample 21120. There are 933 differing samples at offsets 0–984. This is a documented limitation.
- FFmpeg's default MP4 reader returned a different length for 47 FLAC and 77 MP3 sources after each of extract and remux. OMVA re-decoded every one exactly. With -ignore_editlist 1 on the output, the original PCM occurs at byte zero for FLAC and byte 2210 for MP3 (1105 samples of priming). For case 0, FFmpeg removes 1920 samples from the end. This is an interoperability observation. The media bytes are present. The audit does not establish how other players interpret these edits.

No random exercise of every CLI option, remote processing, long files, subtitles beyond simple cues or other operating systems. Encoded video comparison checks gray levels, not all colour planes.
