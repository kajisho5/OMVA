# ffv1 progress

## Stage 1 — RFC 9043

Implemented range symbols and state transitions, Rice runs and adaptation, context quantization, prediction, reversible colour conversion, inline parameters, configuration records, slicing, error detection and frame history. The reader handles versions 0, 1 and 3, including custom transitions. Version 3.4 encoding offers Rice at 8 bits and range coding at up to 16 bits. Use ffv1_encode RAW OUTDIR WIDTH HEIGHT FORMAT DEPTH range|rice and ffv1_decode WIDTH HEIGHT CONFIG RAW PACKET [PACKET ...]. Planes are Y, optional Cb and Cr, or R,G,B with alpha last. Depths above 8 use little-endian words.

No official corpus identified in the RFC. Initial testing with pinned ffmpeg 9.1 found an RGB Rice discrepancy on BGR0 and BGRA. The interleaved RGB traversal in section 4.7 needs one shared run index, unlike the separate YCbCr plane traversals. Added a regression test. All 19 standalone tests passed. All 42 four-frame streams then matched exactly, including 36 Rust streams decoded by both implementations using generated AVI test wrappers. A separate sweep of 120 streams, including odd sizes and context models 0 and 1, also matched.

## Next

Verify independent slice scheduling, robustness, sizes, timing and repository tests.
