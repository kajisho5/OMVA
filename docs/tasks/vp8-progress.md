# VP8 decoder progress

## Stage 1 — frame headers

Base main 60d1061. Source: [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html), §§1–19 only, excluding the reference decoder attachment. Implemented byte framing, §7.2 boolean intervals, frame header state, segmentation, probability updates and partition bounds. Used §19.2 for the segment mode flag where §9.3 reverses it. Extracted numeric tables from §§11–18. Four isolated Rust unit tests passed.

Fetched all 62 VP8 IVF files and 62 MD5 lists from the [WebM Project test data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp8) and checked file sizes and ETags. Four segmentation vectors (01 through 04) have I420 instead of VP80 in the IVF tag. The IVF reader rejects that label. Used scratch copies with only the four label bytes corrected for those cases, leaving every compressed payload unchanged. Parsed all headers and counted 1,932 displayed frames, equal to the MD5 list total. No sample checks yet.

## Stage 2 — intra reconstruction

Mode contexts, directional prediction, token decoding with per-plane contexts, inverse Walsh and cosine transforms and simple/normal in-loop filtering (§§10–15). Added a VP80 IVF example. Eight isolated unit tests passed. All 61 displayed first pictures matched their published MD5. Comprehensive-018 starts with a hidden key picture, so its first hash requires inter prediction.

§14.1 describes scaling and clamping without giving every number outside the excluded reference attachment. Tested the numerical choices (2× Y2 DC, floor of 1.55× Y2 AC with minimum 8, chroma DC ceiling 132) using temporary §7.2 interval-coded probes. All 128 indices × three coefficient positions × ten magnitudes, 3,840 synthetic 16×16 pictures. Calculated sample values matched ffmpeg 9.1 and both decoders produced identical complete raw output. No external implementation source used.

## Next

Decode motion and reference buffers and compare every displayed picture.
