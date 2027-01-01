# AV1 decoder progress

Branch `codex/av1-decoder`, based on main at 5c0f79d. Source: AV1 Bitstream & Decoding Process Specification, AOMediaCodec/av1-spec revision 5e04f3f. The text, streams and scratch tools stay outside the repository.

## Stage 1 — header and display schedule

- Low-overhead OBUs, operating point 0, sequence and frame headers, tile layout and groups, reference slots and their inherited parameters. Display uses the highest spatial layer present for scalable inputs.
- The AOM bucket listing had 242 IVF and two MKV streams, excluding .orig. Verified all 488 downloaded files against the listing's ETags. For the two MKVs CI ffmpeg 9.1 copied the packets into IVF without re-encoding. A scratch Rust driver called the header parser and collected the upscaled width and height of each scheduled output. A Python script compared each list in order against the dimensions in the corresponding .md5 file. All 244 schedules match, covering 627 pictures.
- Two files have inconsistent level declarations. av1-1-b8-22-svc-L2T1.ivf and av1-1-b8-22-svc-L2T2.ivf signal level index 1 for operating point 0 (278,784 samples) but show 1280×720 (921,600 samples) eight times each. The parser can inspect their headers. The level check rejects these pictures before allocation. The corresponding -2 versions signal index 5 and pass. Only the level bits differ and the lists of picture hashes are identical. Keep this distinction when checking pixels.
- Seven AV1 unit tests and cargo clippy --lib passed on Linux. Five temporary faults in leb128, tile ranges, order hints, reuse of a hidden key frame and level limits were detected.
- No pixel comparisons yet. The public decoder reports unsupported tile reconstruction for pictures.

## Next

Stage 2. Generate the tables from the standard, check every distribution and implement symbol decoding and adaptation.
