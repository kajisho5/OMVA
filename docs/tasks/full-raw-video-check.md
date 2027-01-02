# Independent check of #264

Checked ef8ee24 in a separate checkout. This branch targets main and only supplies independent tests. Run in the #264 worktree with CHECK pointing to this branch's tests/check-full-raw-video.

```sh
cargo build --release --lib --example full_raw_video
rustc --edition 2021 --test "$CHECK/grids.rs" --extern omva=target/release/libomva.rlib -o /tmp/grid-check
/tmp/grid-check
cargo test --lib raw_video::
python3 tests/full-raw-video/run_tests.py
```

- Constructed 512 P010 grids independently with differing luma and chroma pitches, leading offsets, a gap, opposite plane directions and sentinel padding. Verified all sample values and all bytes written. Tested the exact last active byte with no trailing padding. Rejected 1024 reserved-bit changes, 512 cuts inside that last row and 512 overlapping layouts.
- 512 odd YUV4MPEG2 sizes. Checked both chroma slices and the number of odd spatial rows on bottom-first input. At the same sizes, generated edge blocks for Hap with raw, Snappy and offset chunk tables. All 1536 block round trips matched and every one-byte truncation was refused.
- Detected 8/8 isolated mutations in P010 alignment, reserved mask, chroma index, row direction, overlap, last-byte bound, field parity and chroma width rounding.
- Both new tests passed against the Cargo release library. 12/12 focused library tests passed. The FFmpeg 9.1 integration suite passed seven padded layouts in both orientations, 63 Y4M inputs and four mixed-mode streams. All 12 reference Hap movie decodes matched, as did 25 OMVA outputs on the comparable channels. HapA alpha was compared with the gray representation. Hap7 and the two HDR examples passed internal checks only.

No independent graphics hardware test, external Hap7 or HDR movie check, cross-platform or full workspace run. Exact compressed block preservation does not imply lossless texture encoding.
