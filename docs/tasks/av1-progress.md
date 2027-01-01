# AV1 decoder progress

Branch `codex/av1-decoder`, based on main at 5c0f79d. Source: AV1 Bitstream & Decoding Process Specification, AOMediaCodec/av1-spec revision 5e04f3f. The text, streams and scratch tools stay outside the repository.

## Stage 1 — header and display schedule

- Low-overhead OBUs, operating point 0, sequence and frame headers, tile layout and groups, reference slots and their inherited parameters. Display uses the highest spatial layer present for scalable inputs.
- The AOM bucket listing had 242 IVF and two MKV streams, excluding .orig. Verified all 488 downloaded files against the listing's ETags. For the two MKVs CI ffmpeg 9.1 copied the packets into IVF without re-encoding. A scratch Rust driver called the header parser and collected the upscaled width and height of each scheduled output. A Python script compared each list in order against the dimensions in the corresponding .md5 file. All 244 schedules match, covering 627 pictures.
- Two files have inconsistent level declarations. av1-1-b8-22-svc-L2T1.ivf and av1-1-b8-22-svc-L2T2.ivf signal level index 1 for operating point 0 (278,784 samples) but show 1280×720 (921,600 samples) eight times each. The parser can inspect their headers. The level check rejects these pictures before allocation. The corresponding -2 versions signal index 5 and pass. Only the level bits differ and the lists of picture hashes are identical. Keep this distinction when checking pixels.
- Seven AV1 unit tests and cargo clippy --lib passed on Linux. Five temporary faults in leb128, tile ranges, order hints, reuse of a hidden key frame and level limits were detected.
- No pixel comparisons yet. The public decoder reports unsupported tile reconstruction for pictures.

## Stage 2 — symbol decoder and tables

- Extracted all 159 numerical tables of §9 with a Python script using the dimensions in §§3 and 6. Split_Tx_Size has a missing comma between TX_32X32 and TX_4X8 in the Markdown. Treating the newline as a separator gives the specified 19 entries. All 32 scan permutations and 4,011 distributions in the 96 default CDF tables passed the generator checks.
- Implemented §8.2 normalization, padding and termination, adaptive counts, quantizer-dependent initialization and reload. Tested each of 1,501 active distributions across the quantizer boundaries. The symbol and table modules are built for tests until stage 3 connects the tile reader.
- Thirteen AV1 tests passed. A scratch copy with each of five changes failed as expected (interval boundary, adaptation threshold, repeated scan position, equal adjacent probabilities and ignored stop bit).
- cargo clippy passed. The additional cargo clippy --lib --tests failed on disallowed methods in existing test code outside the task.

## Next

Stage 3. Connect tile symbols to partition and block syntax, intra prediction, coefficients, inverse transforms and reconstruction. The header-only results above are not picture checksums.
