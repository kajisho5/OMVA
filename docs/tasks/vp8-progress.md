# VP8 decoder progress

## Stage 1 — frame headers

Base main 60d1061. Source: [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html), §§1–19 only, excluding the reference decoder attachment. Implemented byte framing, §7.2 boolean intervals, frame header state, segmentation, probability updates and partition bounds. Used §19.2 for the segment mode flag where §9.3 reverses it. Extracted numeric tables from §§11–18. Four isolated Rust unit tests passed.

Fetched all 62 VP8 IVF files and 62 MD5 lists from the [WebM Project test data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp8) and checked file sizes and ETags. Four segmentation vectors (01 through 04) have I420 instead of VP80 in the IVF tag. The IVF reader rejects that label. Used scratch copies with only the four label bytes corrected for those cases, leaving every compressed payload unchanged. Parsed all headers and counted 1,932 displayed frames, equal to the MD5 list total. No sample checks yet.

## Next

Decode prediction modes, transform tokens and intra pictures.
