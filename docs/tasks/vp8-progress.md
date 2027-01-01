# VP8 decoder progress

## Stage 1 — frame headers

Base main 60d1061. Source: [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html), §§1–19 only, excluding the reference decoder attachment. Implemented byte framing, §7.2 boolean intervals, frame header state, segmentation, probability updates and partition bounds. Used §19.2 for the segment mode flag where §9.3 reverses it. Extracted numeric tables from §§11–18. Four isolated Rust unit tests passed.

Fetched all 62 VP8 IVF files and 62 MD5 lists from the [WebM Project test data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp8) and checked file sizes and ETags. Four segmentation vectors (01 through 04) have I420 instead of VP80 in the IVF tag. The IVF reader rejects that label. Used scratch copies with only the four label bytes corrected for those cases, leaving every compressed payload unchanged. Parsed all headers and counted 1,932 displayed frames, equal to the MD5 list total. No sample checks yet.

## Stage 2 — intra reconstruction

Mode contexts, directional prediction, token decoding with per-plane contexts, inverse Walsh and cosine transforms and simple/normal in-loop filtering (§§10–15). Added a VP80 IVF example. Eight isolated unit tests passed. All 61 displayed first pictures matched their published MD5. Comprehensive-018 starts with a hidden key picture, so its first hash requires inter prediction.

§14.1 describes scaling and clamping without giving every number outside the excluded reference attachment. Tested the numerical choices (2× Y2 DC, floor of 1.55× Y2 AC with minimum 8, chroma DC ceiling 132) using temporary §7.2 interval-coded probes. All 128 indices × three coefficient positions × ten magnitudes, 3,840 synthetic 16×16 pictures. Calculated sample values matched ffmpeg 9.1 and both decoders produced identical complete raw output. No external implementation source used.

## Stage 3 — prediction and conformance

Implemented §§16–18, including the adjacent vector census, splits, sign biases, reference replacement, chroma averaging and two-pass filtering. Decode hidden frames into the reference pool. Commit the header state and buffers only on success. Keep coded pixels beyond the display rectangle. Limit padded picture area to 65,536 macroblocks.

The initial run matched 12 complete files. The three-bit small vector tree must follow the §17.1 probability indices in depth-first order. The §16.4 split contexts for a zero left neighbor and a zero above neighbor were reversed. Added tests covering all eight magnitudes and all five contexts. Eleven unit tests passed. All 62 official streams now match all 1,932 displayed MD5s, including the four cases handled as described in stage 1. Six generated 10-frame flat and moving clips at versions 0 and 1 also matched ffmpeg 9.1.

## Stage 4 — safety and generated inputs

The new generated comparison ran on 24 libvpx streams (576 pictures), versions 0–3, 1/2/4/8 token partitions, all-key, inter, error-resilient and non-multiple sizes. Every byte matched ffmpeg 9.1 native VP8. Twelve isolated unit tests passed. An all-zero interval test checks odd sizes, hidden reference updates and recovery after a rejected frame. Of 27 faults planted separately in scratch copies, 26 were caught immediately. Added both exceptional vertical-left positions to the direction test and confirmed the last fault now fails.

20,000 deterministic bit flips, deletions, duplications and swaps on six generated IVF streams and four official first frames, optimized with overflow checks. 5,488 successful parses, 14,512 errors, longest case 75.566 ms, peak RSS 8,448 KiB. No panic or timeout.

## Next

Benchmark and repeat conformance checks.
