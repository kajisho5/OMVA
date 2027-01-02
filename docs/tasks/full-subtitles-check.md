# Full subtitles review of #220

| ASS override reference (Aegisub tags) | Finding and scope |
| --- | --- |
| move, pos | Treat two zero endpoints as motion over the entire event. Reject repeated or competing positions. |
| org, fad, fade | Reject multiple origins or fades and require the correct argument count for each spelling. |
| clip, iclip, t | Reject conflicting line clips. Keep same-direction animated clips. No general vector interpolation claim. |
| p and an7 | Checked filled rectangles. Arbitrary curves, shaping and font fallback remain unverified here. |

Two regression tests failed before the fix. Nine isolated tests passed after it. All 12 disposable mutations to time, coordinates, override checks and arity were detected.

Python seed 220 generated 512 ASS files with even motion endpoints and random rectangle and frame dimensions (45–120 by 45–96 canvas). At 1 s in a 2 s event all 512 RGBA8 results matched the NumPy integer midpoint and fill calculation, zero wrong or rejected. FFmpeg 9.1 ASS bounds agreed 512/512. Only 94 alpha planes matched byte for byte, 418 differed by at most 5 levels. ASS specifies geometry, not an exact coverage kernel. The original 39 placement cases had 28 exact boxes and 11 within one pixel. Readers compared raw pixels and reference rendering, no encoded writer here.

All 2,048 damaged scripts rejected (additional position, inverse clip conflict, short fade or duplicate origin). No crashes or 10 s timeouts. Combined run 42.60 s, maximum child RSS 44,228 KiB including reference processes. Fixed bit depth. No official ASS conformance corpus identified. No clear allocation regression in this check.
